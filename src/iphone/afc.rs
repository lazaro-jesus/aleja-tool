// afc.rs — archivos y fotos del iPhone por AFC (Apple File
// Conduit, servicio `com.apple.afc`) con el crate `idevice`
// 0.1.68 (jkcoxson, MIT, Rust puro).
//
// DECISIÓN (lote 5, 2026-12-10): cliente AFC en Rust con el
// crate `idevice`, no un port a mano del protocolo ni FFI a la
// librería C. El crate implementa usbmuxd + lockdown + TLS +
// AFC en Rust puro y compila para x86_64-pc-windows-gnu con
// cripto en Rust puro (feature `rustcrypto`: sin ring ni
// aws-lc en el árbol, verificado en la sonda
// /tmp/idevice-probe). Portar a mano usbmuxd + lockdown +
// pairing + TLS + AFC desde pymobiledevice3 no cabe en un
// lote; envolver la DLL C con libloading duplicaría el
// trabajo que el crate ya hace. La raíz AFC es
// `/var/mobile/Media`: fotos en `/DCIM`, música en
// `/iTunes_Control/Music`. Los contenedores de apps van por
// House Arrest (`com.apple.mobile.house_arrest`, Documents
// del bundle), no por AFC genérico.
//
// Requisitos: Apple Mobile Device Support instalado y el
// equipo desbloqueado y confiado («Confiar en este
// ordenador»); sin eso el propio usbmuxd no entrega el
// registro de pairing y la conexión falla con un error
// claro (ver map_idevice_error). No hay CLI AFC estándar
// en Windows: por eso este lote no usa el patrón de
// subproceso de los lotes 1–4.
//
// Límites: solo el área de medios del usuario y los
// Documents de apps; nada de acceso al sistema de
// archivos raíz. Borrar solo lo pide el llamador con
// confirmación explícita (GUI/consola); este módulo no
// confirma nada por su cuenta.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use idevice::services::afc::opcode::AfcFopenMode;
use idevice::services::afc::AfcClient;
use idevice::services::house_arrest::HouseArrestClient;
use idevice::usbmuxd::{UsbmuxdAddr, UsbmuxdConnection, UsbmuxdDevice};
use idevice::{IdeviceError, IdeviceService};

use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;

use super::cli::{apple_mobile_device_status, AppleMobileDeviceStatus, APPLE_MOBILE_DEVICE_HINT};

/// Raíz que ve el usuario: `/var/mobile/Media` en el equipo.
/// Las rutas remotas siempre empiezan por `/` y nunca salen
/// de ahí (ver normalize_remote_path).
pub const AFC_ROOT: &str = "/";

/// Fotos y vídeos del Camera Roll.
pub const PHOTOS_DIR: &str = "/DCIM";

/// Música del equipo (iTunes).
pub const MUSIC_DIR: &str = "/iTunes_Control/Music";

/// Trozo de transferencia (1 MiB): la descarga y la subida
/// van por trozos, con cancelación entre ellos.
pub const AFC_CHUNK: usize = 1 << 20;

/// Tiempo para conectar y listar (operaciones cortas).
pub const AFC_SHORT_TIMEOUT: Duration = Duration::from_secs(30);

/// Tiempo máximo de una transferencia completa (un vídeo
/// grande por USB tarda minutos).
pub const AFC_TRANSFER_TIMEOUT: Duration = Duration::from_secs(1800);

/// Una entrada de un directorio del equipo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AfcEntry {
    /// Nombre tal cual lo devuelve el equipo (sin ruta).
    pub name: String,
    /// Ruta remota normalizada (p. ej. `/DCIM/100APPLE`).
    pub path: String,
    /// True si es un directorio.
    pub is_dir: bool,
    /// Tamaño en bytes (0 en directorios y si no se pudo leer).
    pub size: u64,
    /// Última modificación (`YYYY-MM-DD HH:MM:SS`) o None si
    /// no se pudo leer la información del fichero.
    pub modified: Option<String>,
}

/// Espacio del sistema de archivos de medios del equipo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AfcDeviceInfo {
    /// Capacidad total en bytes.
    pub total_bytes: u64,
    /// Espacio libre en bytes.
    pub free_bytes: u64,
}

/// Destino de una operación AFC: el área de medios o los
/// Documents de una app (House Arrest).
#[derive(Clone, Debug)]
enum AfcTarget<'a> {
    /// `/var/mobile/Media`.
    Media,
    /// Documents del bundle (p. ej. `com.apple.mobilesafari`).
    AppDocuments(&'a str),
}

/// Normaliza una ruta remota: tiene que empezar por `/`,
/// sin `..` (no se sale de la raíz) y sin `//`. La ruta
/// vacía es la raíz. La raíz de House Arrest es Documents,
/// no Media, pero la regla es la misma.
fn normalize_remote_path(path: &str) -> Result<String, ChannelError> {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                return Err(ChannelError::Protocol(format!(
                    "la ruta remota no puede salir de la raíz: {path}"
                )));
            }
            part => out.push(part),
        }
    }
    Ok(if out.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", out.join("/"))
    })
}

/// Une un nombre de entrada a su directorio padre (ya
/// normalizado): `/DCIM` + `100APPLE` → `/DCIM/100APPLE`.
fn join_remote_path(parent: &str, name: &str) -> String {
    if parent == "/" {
        format!("/{name}")
    } else {
        format!("{parent}/{name}")
    }
}

/// Quita `.` y `..` de un listado crudo del equipo (AFC
/// los devuelve) y ordena: directorios primero y luego por
/// nombre sin distinguir mayúsculas.
fn sort_entries(entries: &mut Vec<AfcEntry>) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Convierte un error del crate `idevice` en el error
/// honesto del tool, con el texto que el usuario necesita
/// para arreglarlo (desbloquear, confiar, instalar AMDS).
fn map_idevice_error(error: IdeviceError) -> ChannelError {
    match &error {
        IdeviceError::DeviceNotFound => ChannelError::NotFound(
            "no se encontró el iPhone por usbmuxd: conecta el equipo por USB y comprueba que Apple Mobile Device Service está en marcha".to_string(),
        ),
        IdeviceError::DeviceLocked => ChannelError::WrongMode(
            "el iPhone está bloqueado: desbloquéalo y vuelve a intentarlo".to_string(),
        ),
        IdeviceError::InvalidHostID => ChannelError::Auth(
            "el equipo no confía en este ordenador: desbloquéalo y pulsa «Confiar en este ordenador»".to_string(),
        ),
        IdeviceError::ServiceNotFound => ChannelError::NotFound(
            "el servicio AFC no está disponible en el equipo: tiene que estar desbloqueado y confiado".to_string(),
        ),
        IdeviceError::NotFound => {
            ChannelError::NotFound("no existe esa ruta en el equipo".to_string())
        }
        IdeviceError::Timeout => {
            ChannelError::Protocol("AFC no respondió a tiempo".to_string())
        }
        IdeviceError::Socket(io_error) => ChannelError::Usb(format!(
            "no se pudo hablar con Apple Mobile Device Service (127.0.0.1:27015): {io_error}"
        )),
        IdeviceError::Rustls(_) => ChannelError::Auth(
            "falló el TLS con el equipo (pairing): vuelve a confiar en el ordenador".to_string(),
        ),
        _ => ChannelError::Protocol(error.to_string()),
    }
}

/// Crea el runtime tokio de una operación y ejecuta el
/// futuro con timeout: sin runtime no hay cliente AFC
/// (el crate `idevice` es async). El timeout se aplica a
/// toda la operación, no por trozo.
fn run_async<T, F>(timeout: Duration, future: F) -> Result<T, ChannelError>
where
    F: std::future::Future<Output = Result<T, IdeviceError>>,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            ChannelError::Protocol(format!("no se pudo crear el runtime AFC: {error}"))
        })?;
    match runtime.block_on(tokio::time::timeout(timeout, future)) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(map_idevice_error(error)),
        Err(_) => Err(ChannelError::Protocol(format!(
            "AFC no terminó en {} s",
            timeout.as_secs()
        ))),
    }
}

/// Requisito previo de Apple (ver cli.rs): sin el driver
/// y el servicio, usbmuxd no existe y nada de esto puede
/// funcionar. Se comprueba antes de tocar la red.
fn check_apple_mobile_device() -> Result<(), ChannelError> {
    if apple_mobile_device_status() != AppleMobileDeviceStatus::Available {
        return Err(ChannelError::NotFound(APPLE_MOBILE_DEVICE_HINT.to_string()));
    }
    Ok(())
}

/// Elige el equipo: con UDID, ese; sin él, el único
/// conectado (con varios hay que pasar uno, igual que
/// `device_info` en cli.rs).
async fn pick_device(
    connection: &mut UsbmuxdConnection,
    udid: Option<&str>,
) -> Result<UsbmuxdDevice, IdeviceError> {
    match udid.filter(|udid| !udid.is_empty()) {
        Some(udid) => connection.get_device(udid).await,
        None => {
            let devices = connection.get_devices().await?;
            match devices.len() {
                0 => Err(IdeviceError::DeviceNotFound),
                1 => Ok(devices
                    .into_iter()
                    .next()
                    .expect("un equipo tras comprobar len == 1")),
                _ => Err(IdeviceError::UnexpectedResponse(
                    "hay varios iPhone conectados: pasa el UDID".to_string(),
                )),
            }
        }
    }
}

/// Conecta al servicio AFC (área de medios o Documents de
/// una app): usbmuxd → lockdown → start_service. El
/// registro de pairing lo entrega el propio usbmuxd (el
/// equipo ya confió en el ordenador).
async fn connect_afc(udid: Option<&str>, target: AfcTarget<'_>) -> Result<AfcClient, IdeviceError> {
    let mut connection = UsbmuxdConnection::default().await?;
    let device = pick_device(&mut connection, udid).await?;
    let provider = device.to_provider(UsbmuxdAddr::default(), "ALEJA Tool");
    match target {
        AfcTarget::Media => AfcClient::connect(&provider).await,
        AfcTarget::AppDocuments(bundle_id) => {
            let house_arrest = HouseArrestClient::connect(&provider).await?;
            house_arrest.vend_documents(bundle_id).await
        }
    }
}

/// Lista un directorio del área de medios.
pub fn list_dir(udid: Option<&str>, path: &str) -> Result<Vec<AfcEntry>, ChannelError> {
    check_apple_mobile_device()?;
    let path = normalize_remote_path(path)?;
    run_async(
        AFC_SHORT_TIMEOUT,
        list_dir_inner(udid, AfcTarget::Media, path),
    )
}

/// Lista un directorio de los Documents de una app.
pub fn list_app_documents(
    udid: Option<&str>,
    bundle_id: &str,
    path: &str,
) -> Result<Vec<AfcEntry>, ChannelError> {
    if bundle_id.trim().is_empty() {
        return Err(ChannelError::Protocol(
            "falta el bundle id de la app".to_string(),
        ));
    }
    check_apple_mobile_device()?;
    let path = normalize_remote_path(path)?;
    run_async(
        AFC_SHORT_TIMEOUT,
        list_dir_inner(udid, AfcTarget::AppDocuments(bundle_id), path),
    )
}

async fn list_dir_inner(
    udid: Option<&str>,
    target: AfcTarget<'_>,
    path: String,
) -> Result<Vec<AfcEntry>, IdeviceError> {
    let mut afc = connect_afc(udid, target).await?;
    let names = afc.list_dir(&path).await?;
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        if name == "." || name == ".." {
            continue;
        }
        let entry_path = join_remote_path(&path, &name);
        // La información de cada entrada se lee aparte: si
        // una falla (un enlace roto, por ejemplo), la entrada
        // sale igual como fichero sin tamaño ni fecha, en vez
        // de tumbar todo el listado.
        let entry = match afc.get_file_info(&entry_path).await {
            Ok(info) => AfcEntry {
                name: name.clone(),
                path: entry_path,
                is_dir: info.st_ifmt == "S_IFDIR",
                size: info.size as u64,
                modified: Some(info.modified.to_string()),
            },
            Err(_) => AfcEntry {
                name,
                path: entry_path,
                is_dir: false,
                size: 0,
                modified: None,
            },
        };
        entries.push(entry);
    }
    sort_entries(&mut entries);
    Ok(entries)
}

/// Espacio del sistema de archivos de medios del equipo.
pub fn device_info(udid: Option<&str>) -> Result<AfcDeviceInfo, ChannelError> {
    check_apple_mobile_device()?;
    run_async(AFC_SHORT_TIMEOUT, async move {
        let mut afc = connect_afc(udid, AfcTarget::Media).await?;
        let info = afc.get_device_info().await?;
        Ok(AfcDeviceInfo {
            total_bytes: info.total_bytes as u64,
            free_bytes: info.free_bytes as u64,
        })
    })
}

/// Crea un directorio (un solo nivel: el padre tiene que
/// existir).
pub fn make_dir(udid: Option<&str>, path: &str) -> Result<(), ChannelError> {
    let path = normalize_remote_path(path)?;
    if path == "/" {
        return Err(ChannelError::Protocol("la raíz ya existe".to_string()));
    }
    check_apple_mobile_device()?;
    run_async(AFC_SHORT_TIMEOUT, async move {
        let mut afc = connect_afc(udid, AfcTarget::Media).await?;
        afc.mk_dir(&path).await?;
        Ok(())
    })
}

/// Borra un fichero o un directorio vacío del equipo. No
/// borra directorios con contenido: el equipo lo rechaza.
/// El llamador confirma antes (GUI/consola).
pub fn remove_entry(udid: Option<&str>, path: &str) -> Result<(), ChannelError> {
    let path = normalize_remote_path(path)?;
    if path == "/" {
        return Err(ChannelError::Protocol(
            "no se puede borrar la raíz".to_string(),
        ));
    }
    check_apple_mobile_device()?;
    run_async(AFC_SHORT_TIMEOUT, async move {
        let mut afc = connect_afc(udid, AfcTarget::Media).await?;
        afc.remove(&path).await?;
        Ok(())
    })
}

/// Baja un fichero del equipo a una ruta local. Escribe
/// primero en `<destino>.part` y renombra al terminar: si
/// falla o el usuario lo para, no queda un fichero a
/// medias con el nombre bueno. `on_progress` recibe
/// (bajados, total).
pub fn download_file(
    udid: Option<&str>,
    remote: &str,
    local: &Path,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<u64, ChannelError> {
    check_apple_mobile_device()?;
    let remote = normalize_remote_path(remote)?;
    let local = local.to_path_buf();
    run_async(
        AFC_TRANSFER_TIMEOUT,
        download_inner(udid, remote, local, on_progress),
    )
}

async fn download_inner(
    udid: Option<&str>,
    remote: String,
    local: PathBuf,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<u64, IdeviceError> {
    let mut afc = connect_afc(udid, AfcTarget::Media).await?;
    let info = afc.get_file_info(&remote).await?;
    if info.st_ifmt == "S_IFDIR" {
        return Err(IdeviceError::UnexpectedResponse(format!(
            "{remote} es un directorio: baja los ficheros uno a uno"
        )));
    }
    let total = info.size as u64;
    let mut file = afc.open(&remote, AfcFopenMode::RdOnly).await?;
    let part = local.with_extension("part");
    let mut out = match File::create(&part) {
        Ok(out) => out,
        Err(error) => {
            let _ = file.close().await;
            return Err(IdeviceError::Socket(error));
        }
    };
    let mut downloaded: u64 = 0;
    let result = async {
        loop {
            if cancel_requested() {
                return Err(IdeviceError::CanceledByUser);
            }
            let chunk = file.read_n(AFC_CHUNK).await?;
            if chunk.is_empty() {
                break;
            }
            if out.write_all(&chunk).is_err() {
                return Err(IdeviceError::Socket(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "no se pudo escribir el fichero local",
                )));
            }
            downloaded += chunk.len() as u64;
            on_progress(downloaded, total);
        }
        Ok(downloaded)
    }
    .await;
    let _ = file.close().await;
    match result {
        Ok(downloaded) => {
            drop(out);
            match std::fs::rename(&part, &local) {
                Ok(()) => Ok(downloaded),
                Err(error) => {
                    let _ = std::fs::remove_file(&part);
                    Err(IdeviceError::Socket(error))
                }
            }
        }
        Err(error) => {
            drop(out);
            let _ = std::fs::remove_file(&part);
            Err(error)
        }
    }
}

/// Sube un fichero local al equipo (crea o trunca el
/// destino). Si el destino termina en `/`, se le añade el
/// nombre del fichero local. El llamador confirma antes
/// de invocarla porque un destino existente se trunca.
/// `on_progress` recibe (subidos, total).
pub fn upload_file(
    udid: Option<&str>,
    local: &Path,
    remote: &str,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<u64, ChannelError> {
    // La comprobación del fichero local va antes de buscar
    // el servicio de Apple: no hace falta el equipo para
    // que falle.
    if !local.is_file() {
        return Err(ChannelError::Protocol(format!(
            "no existe el fichero: {}",
            local.display()
        )));
    }
    check_apple_mobile_device()?;
    let remote = if remote.ends_with('/') {
        match local.file_name() {
            Some(name) => normalize_remote_path(&format!("{remote}{}", name.to_string_lossy()))?,
            None => normalize_remote_path(remote)?,
        }
    } else {
        normalize_remote_path(remote)?
    };
    let local = local.to_path_buf();
    run_async(
        AFC_TRANSFER_TIMEOUT,
        upload_inner(udid, remote, local, on_progress),
    )
}

async fn upload_inner(
    udid: Option<&str>,
    remote: String,
    local: PathBuf,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<u64, IdeviceError> {
    let total = match std::fs::metadata(&local) {
        Ok(metadata) => metadata.len(),
        Err(error) => return Err(IdeviceError::Socket(error)),
    };
    let mut input = match File::open(&local) {
        Ok(input) => input,
        Err(error) => return Err(IdeviceError::Socket(error)),
    };
    let mut afc = connect_afc(udid, AfcTarget::Media).await?;
    let mut file = afc.open(&remote, AfcFopenMode::WrOnly).await?;
    let mut uploaded: u64 = 0;
    let mut buffer = vec![0u8; AFC_CHUNK];
    let result = async {
        loop {
            if cancel_requested() {
                return Err(IdeviceError::CanceledByUser);
            }
            let read = match input.read(&mut buffer) {
                Ok(read) => read,
                Err(error) => return Err(IdeviceError::Socket(error)),
            };
            if read == 0 {
                break;
            }
            file.write_entire(&buffer[..read]).await?;
            uploaded += read as u64;
            on_progress(uploaded, total);
        }
        Ok(uploaded)
    }
    .await;
    let _ = file.close().await;
    result
}

/// Baja un fichero de los Documents de una app a una ruta
/// local (mismo contrato que download_file, con `.part`).
pub fn download_app_file(
    udid: Option<&str>,
    bundle_id: &str,
    remote: &str,
    local: &Path,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<u64, ChannelError> {
    if bundle_id.trim().is_empty() {
        return Err(ChannelError::Protocol(
            "falta el bundle id de la app".to_string(),
        ));
    }
    check_apple_mobile_device()?;
    let remote = normalize_remote_path(remote)?;
    let local = local.to_path_buf();
    let bundle_id = bundle_id.to_string();
    run_async(
        AFC_TRANSFER_TIMEOUT,
        download_app_inner(udid, bundle_id, remote, local, on_progress),
    )
}

async fn download_app_inner(
    udid: Option<&str>,
    bundle_id: String,
    remote: String,
    local: PathBuf,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<u64, IdeviceError> {
    let mut afc = connect_afc(udid, AfcTarget::AppDocuments(&bundle_id)).await?;
    let info = afc.get_file_info(&remote).await?;
    if info.st_ifmt == "S_IFDIR" {
        return Err(IdeviceError::UnexpectedResponse(format!(
            "{remote} es un directorio: baja los ficheros uno a uno"
        )));
    }
    let total = info.size as u64;
    let mut file = afc.open(&remote, AfcFopenMode::RdOnly).await?;
    let part = local.with_extension("part");
    let mut out = match File::create(&part) {
        Ok(out) => out,
        Err(error) => {
            let _ = file.close().await;
            return Err(IdeviceError::Socket(error));
        }
    };
    let mut downloaded: u64 = 0;
    let result = async {
        loop {
            if cancel_requested() {
                return Err(IdeviceError::CanceledByUser);
            }
            let chunk = file.read_n(AFC_CHUNK).await?;
            if chunk.is_empty() {
                break;
            }
            if out.write_all(&chunk).is_err() {
                return Err(IdeviceError::Socket(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "no se pudo escribir el fichero local",
                )));
            }
            downloaded += chunk.len() as u64;
            on_progress(downloaded, total);
        }
        Ok(downloaded)
    }
    .await;
    let _ = file.close().await;
    match result {
        Ok(downloaded) => {
            drop(out);
            match std::fs::rename(&part, &local) {
                Ok(()) => Ok(downloaded),
                Err(error) => {
                    let _ = std::fs::remove_file(&part);
                    Err(IdeviceError::Socket(error))
                }
            }
        }
        Err(error) => {
            drop(out);
            let _ = std::fs::remove_file(&part);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_remote_path_keeps_root_and_joins() {
        assert_eq!(normalize_remote_path("").unwrap(), "/");
        assert_eq!(normalize_remote_path("/").unwrap(), "/");
        assert_eq!(normalize_remote_path("/DCIM").unwrap(), "/DCIM");
        assert_eq!(normalize_remote_path("DCIM").unwrap(), "/DCIM");
        assert_eq!(
            normalize_remote_path("/DCIM//100APPLE/").unwrap(),
            "/DCIM/100APPLE"
        );
        assert_eq!(
            normalize_remote_path("/DCIM/./100APPLE").unwrap(),
            "/DCIM/100APPLE"
        );
    }

    #[test]
    fn normalize_remote_path_rejects_parent_escape() {
        // `..` no sale de la raíz ni en el primer nivel ni
        // escondido en medio de la ruta.
        assert!(normalize_remote_path("/../etc").is_err());
        assert!(normalize_remote_path("/DCIM/../../etc").is_err());
        assert!(normalize_remote_path("..").is_err());
    }

    #[test]
    fn join_remote_path_handles_root() {
        assert_eq!(join_remote_path("/", "DCIM"), "/DCIM");
        assert_eq!(join_remote_path("/DCIM", "100APPLE"), "/DCIM/100APPLE");
    }

    #[test]
    fn sort_entries_dirs_first_then_name_case_insensitive() {
        let mut entries = vec![
            AfcEntry {
                name: "zebra.jpg".to_string(),
                path: "/zebra.jpg".to_string(),
                is_dir: false,
                size: 10,
                modified: None,
            },
            AfcEntry {
                name: "DCIM".to_string(),
                path: "/DCIM".to_string(),
                is_dir: true,
                size: 0,
                modified: None,
            },
            AfcEntry {
                name: "Apple.jpg".to_string(),
                path: "/Apple.jpg".to_string(),
                is_dir: false,
                size: 10,
                modified: None,
            },
            AfcEntry {
                name: "100APPLE".to_string(),
                path: "/100APPLE".to_string(),
                is_dir: true,
                size: 0,
                modified: None,
            },
        ];
        sort_entries(&mut entries);
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["100APPLE", "DCIM", "Apple.jpg", "zebra.jpg"]);
    }

    #[test]
    fn map_idevice_error_explains_what_to_do() {
        // Cada error del crate dice qué tiene que hacer el
        // usuario, no solo qué falló.
        assert!(map_idevice_error(IdeviceError::DeviceLocked)
            .to_string()
            .contains("desbloquéalo"));
        assert!(map_idevice_error(IdeviceError::InvalidHostID)
            .to_string()
            .contains("Confiar"));
        assert!(map_idevice_error(IdeviceError::DeviceNotFound)
            .to_string()
            .contains("usbmuxd"));
        assert!(map_idevice_error(IdeviceError::NotFound)
            .to_string()
            .contains("no existe esa ruta"));
    }

    #[test]
    fn upload_rejects_missing_local_file_before_connecting() {
        // La comprobación va antes de buscar el servicio de
        // Apple: no hace falta el equipo para que falle.
        let error = upload_file(
            None,
            Path::new("/no/existe/foto.jpg"),
            "/DCIM/foto.jpg",
            &mut |_, _| {},
        )
        .expect_err("fichero local ausente");
        assert!(
            error.to_string().contains("no existe el fichero"),
            "{error}"
        );
    }

    #[test]
    fn list_app_documents_rejects_empty_bundle_id() {
        let error = list_app_documents(None, "  ", "/").expect_err("bundle id vacío");
        assert!(error.to_string().contains("bundle id"), "{error}");
    }

    #[test]
    fn remove_entry_rejects_root() {
        assert!(remove_entry(None, "/").is_err());
        assert!(make_dir(None, "/").is_err());
    }

    #[test]
    fn afc_constants_are_sane() {
        assert_eq!(AFC_ROOT, "/");
        assert_eq!(PHOTOS_DIR, "/DCIM");
        assert_eq!(AFC_CHUNK, 1 << 20);
        assert_eq!(AFC_SHORT_TIMEOUT, Duration::from_secs(30));
        assert_eq!(AFC_TRANSFER_TIMEOUT, Duration::from_secs(1800));
    }
}
