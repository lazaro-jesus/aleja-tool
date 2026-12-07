// mtk/da/backup.rs — Copias de seguridad en disco de
// particiones y del seccfg.
//
// Antes de cualquier escritura/borrado destructivo, el
// contenido actual se vuelca a disco con su SHA-256 y un
// sidecar JSON, para poder restaurar si algo sale mal. Los
// ficheros nunca se sobrescriben (create_new): dos backups
// del mismo segundo llevarían el mismo nombre, así que el
// segundo falla con AlreadyExists en vez de pisar el primero.
//
// Dos formatos: "raw" (volcado completo, byte por byte) y
// "sparse" (formato sparse de Android: solo los bloques con
// datos se guardan; los bloques todo ceros no ocupan nada en
// el fichero). El sparse existe para userdata: una partición
// de 64 GB casi vacía se respalda en el tamaño de sus datos
// reales, no en 64 GB. El contenido reconstruido es idéntico
// al original y el sidecar guarda el SHA-256 de los bytes
// originales (no del fichero sparse).
//
// Antes de crear el fichero se comprueba el espacio libre
// del volumen destino: en raw se exige el tamaño completo
// más una reserva para el sidecar; en sparse solo un mínimo
// prudente (cabecera + un trozo RAW + sidecar), porque el
// tamaño en disco no se conoce por adelantado y exigir el
// tamaño de la partición bloquearía casi todos los backups
// de userdata. Si no hay sitio, el backup falla sin escribir
// nada. Si la escritura falla a mitad (disco lleno), el .bin
// parcial se borra: nunca queda un backup a medias con pinta
// de válido.
//
// La marca temporal es UTC (SystemTime es UTC; no hay
// dependencia de fecha/hora en el proyecto): el cálculo
// civil (días -> año/mes/día) es el algoritmo de Howard
// Hinnant, probado en los tests con fechas conocidas.
//
// Solo cubre el DA legacy (DaSession): el backup por
// XFlash/XML vendrá después, con sus propias lecturas por
// nombre.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::legacy::DaSession;
use super::seccfg::{parse_seccfg, SECCFG_READ_LEN};
use super::seccfg_v3::{parse_seccfg_v3, SECCFG_V3_READ_LEN};
use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::{resolve_partition, GptTable};
use crate::core::partition_names::is_userdata_name;
use crate::core::pmt::{resolve_pmt_partition, PmtTable};

/// Particiones de hasta este tamaño se leen enteras en RAM
/// para el backup; por encima se vuelcan por tramos con el
/// writer (nunca se carga una userdata de gigabytes entera).
pub const BACKUP_WHOLE_READ_LIMIT: u64 = 16 * 1024 * 1024;
/// Tamaño de tramo del volcado por streaming (256 MiB).
const BACKUP_STREAM_CHUNK: u64 = 256 * 1024 * 1024;

/// Reserva para el sidecar JSON en el pre-chequeo de espacio
/// libre: el sidecar son unos cientos de bytes; 4 KiB cubren
/// el JSON y el redondeo del sistema de ficheros, para que el
/// disco no se llene justo al escribir el sidecar después
/// del cuerpo.
const BACKUP_SIDECAR_RESERVE: u64 = 4096;

/// Mínimo de espacio libre que se exige para un backup
/// sparse: cabecera sparse (28 B) + un trozo RAW entero
/// (1 MiB, el máximo que acumula el codificador) con su
/// cabecera (12 B) + reserva del sidecar. El tamaño real en
/// disco de un sparse no se conoce por adelantado (depende
/// de cuántos bloques tengan datos), así que NO se exige el
/// tamaño de la partición: una userdata de 64 GB casi vacía
/// se respalda en kilobytes y exigir 64 GB libres bloquearía
/// casi todos los backups de userdata. Lo que se garantiza
/// con este mínimo es poder empezar con sitio para la
/// cabecera, un trozo de datos completo y el sidecar; si el
/// disco se llena a mitad, la escritura falla como
/// BackupError::Io y el parcial se limpia (ver
/// write_backup_file).
pub const SPARSE_MIN_FREE_SPACE: u64 = SPARSE_FILE_HEADER_SIZE as u64
    + SPARSE_CHUNK_HEADER_SIZE as u64
    + SPARSE_MAX_RAW_CHUNK_BYTES as u64
    + BACKUP_SIDECAR_RESERVE;

/// Consulta de espacio libre, inyectable para tests: recibe
/// el directorio destino (que ya existe en el volumen) y
/// devuelve los bytes libres de ese volumen, o None si no se
/// puede saber. La lógica del pre-chequeo nunca llama a la
/// API del sistema directamente: usa esta función, y en
/// producción se pasa None (consulta real) o se deja que
/// check_backup_free_space la resuelva.
pub type FreeSpaceQuery = fn(&Path) -> Option<u64>;

/// Bytes libres del volumen que contiene `path` en Windows
/// (GetDiskFreeSpaceExW, bytes libres disponibles para el
/// usuario que llama). En cualquier otro sistema devuelve
/// None: std no tiene API para esto y la herramienta solo
/// corre en Windows; el host de desarrollo (Linux, donde
/// corren `cargo check`/`cargo test`) no necesita el chequeo
/// y el backup sigue sin bloquearse. Un None nunca es un
/// error: el pre-chequeo se salta y, si el disco está lleno
/// de verdad, la escritura falla como BackupError::Io.
fn query_free_space(path: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        query_free_space_windows(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// GetDiskFreeSpaceExW sobre `path` (Windows). El path se
/// pasa en UTF-16 con terminador nulo; la API resuelve el
/// volumen que lo contiene aunque el fichero final no exista
/// todavía (aquí se le pasa el directorio, que ya existe).
#[cfg(windows)]
fn query_free_space_windows(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_bytes_available: u64 = 0;
    // Solo interesa el espacio libre disponible (el segundo
    // parámetro): total y total libre no se usan. En
    // windows-sys 0.61 PCWSTR es un alias de *const u16, así
    // que el puntero se pasa directo.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_bytes_available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        None
    } else {
        Some(free_bytes_available)
    }
}

/// Bytes libres que debe haber antes de empezar un backup de
/// `format` ("raw" o "sparse") y tamaño de partición `size`:
/// en raw, el tamaño completo más la reserva del sidecar; en
/// sparse, el mínimo prudente (el tamaño en disco no se
/// conoce por adelantado, ver SPARSE_MIN_FREE_SPACE).
fn required_free_space(format: &str, size: u64) -> u64 {
    if format == "sparse" {
        SPARSE_MIN_FREE_SPACE
    } else {
        size.saturating_add(BACKUP_SIDECAR_RESERVE)
    }
}

/// Pre-chequeo de espacio libre antes de crear el fichero de
/// backup: si el volumen destino no tiene sitio para lo que
/// se va a escribir, error InsufficientDiskSpace SIN haber
/// creado ni escrito nada. `query` es la consulta inyectada
/// (tests); None usa la consulta real del sistema. Si la
/// consulta no puede saber el espacio libre (None), el
/// chequeo se salta: bloquear el backup por no poder
/// preguntar sería peor que intentarlo, y el fallo real de
/// escritura sigue llegando como BackupError::Io.
fn check_backup_free_space(
    dir: &Path,
    path: &Path,
    format: &str,
    size: u64,
    query: Option<FreeSpaceQuery>,
) -> Result<(), BackupError> {
    let needed = required_free_space(format, size);
    let query = query.unwrap_or(query_free_space);
    let Some(available) = query(dir) else {
        return Ok(());
    };
    if available < needed {
        return Err(BackupError::InsufficientDiskSpace {
            needed,
            available,
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

/// Error de backup: nunca se escribe un backup a medias sin
/// decirlo, y nunca se restaura un backup que no verifica.
#[derive(Debug)]
pub enum BackupError {
    /// Fallo del canal / del DA al leer la partición.
    Channel(ChannelError),
    /// Fallo de E/S al escribir el backup en disco.
    Io(io::Error),
    /// El fichero de backup ya existe: no se sobrescribe.
    AlreadyExists(PathBuf),
    /// La partición pedida no existe o no se puede resolver.
    InvalidPartition(String),
    /// El backup (bytes o sidecar) no verifica: longitud,
    /// formato, hash o SHA-256 del sidecar.
    InvalidBackup(String),
    /// No hay espacio libre suficiente en el volumen destino
    /// para el backup: se detecta antes de escribir nada.
    InsufficientDiskSpace {
        /// Bytes que harían falta (tamaño del backup + reserva
        /// del sidecar; en sparse, el mínimo prudente).
        needed: u64,
        /// Bytes libres que hay en el volumen destino.
        available: u64,
        /// Ruta del fichero de backup que se iba a escribir.
        path: PathBuf,
    },
    /// No se pudo localizar el directorio de backups
    /// (LOCALAPPDATA ausente).
    NoBackupDir(String),
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channel(error) => write!(f, "backup channel error: {error:?}"),
            Self::Io(error) => write!(f, "backup I/O error: {error}"),
            Self::AlreadyExists(path) => write!(
                f,
                "backup file already exists, refusing to overwrite: {}",
                path.display()
            ),
            Self::InvalidPartition(message) => {
                write!(f, "backup invalid partition: {message}")
            }
            Self::InvalidBackup(message) => write!(f, "backup invalid: {message}"),
            Self::InsufficientDiskSpace {
                needed,
                available,
                path,
            } => write!(
                f,
                "insufficient disk space for backup {}: need {} bytes but only {} bytes are free on the destination volume",
                path.display(),
                needed,
                available
            ),
            Self::NoBackupDir(message) => write!(f, "backup directory error: {message}"),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<ChannelError> for BackupError {
    fn from(error: ChannelError) -> Self {
        Self::Channel(error)
    }
}

impl From<io::Error> for BackupError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for BackupError {
    fn from(error: serde_json::Error) -> Self {
        Self::InvalidBackup(format!("backup JSON error: {error}"))
    }
}

/// SHA-256 en hex de unos bytes.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Fecha y hora UTC como YYYYMMDD-HHMMSS, a partir de
/// segundos desde el epoch (función pura, probada).
fn timestamp_from_unix(secs: u64) -> String {
    let days = secs / 86_400;
    let secs_of_day = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// Días desde 1970-01-01 -> (año, mes, día), algoritmo civil
/// de Howard Hinnant (sin dependencias).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as u64, m, d)
}

/// Marca temporal UTC actual como YYYYMMDD-HHMMSS.
pub fn timestamp_now() -> Result<String, BackupError> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| {
            BackupError::NoBackupDir(format!("system clock is before UNIX epoch: {error}"))
        })?
        .as_secs();
    Ok(timestamp_from_unix(secs))
}

/// Directorio de backups bajo %LOCALAPPDATA%\ALEJA Tool\
/// (mismo sitio que los backups PIT de Samsung): el
/// llamador pasa el subdirectorio ("seccfg-backups",
/// "mtk-partition-backups", ...).
pub fn default_backup_dir(subdir: &str) -> Result<PathBuf, BackupError> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            BackupError::NoBackupDir(
                "LOCALAPPDATA is not available; cannot locate the backup directory".to_string(),
            )
        })?;
    Ok(PathBuf::from(local_app_data)
        .join("ALEJA Tool")
        .join(subdir))
}

/// Información de un backup de partición ya escrito.
#[derive(Clone, Debug)]
pub struct PartitionBackupInfo {
    /// Ruta del .bin escrito.
    pub path: PathBuf,
    /// SHA-256 del contenido volcado (de los bytes originales
    /// de la partición; en sparse, del contenido reconstruido,
    /// no del fichero sparse).
    pub sha256: String,
    /// Byte offset de la partición en el área de usuario.
    pub address: u64,
    /// Tamaño en bytes de la partición volcada (contenido
    /// original, no tamaño del fichero).
    pub size: u64,
    /// Formato del fichero: "raw" o "sparse".
    pub format: String,
    /// Bytes que ocupa el fichero en disco (en sparse, menos
    /// que `size`; en raw, igual).
    pub file_size: u64,
}

impl PartitionBackupInfo {
    /// Resumen en texto plano (para el log). En sparse se
    /// ven los dos tamaños: el de la partición y el del
    /// fichero en disco.
    pub fn display(&self) -> String {
        if self.format == "sparse" {
            format!(
                "backup: {} (sparse: {} bytes of partition data, {} bytes on disk, at 0x{:x}, sha256 {})",
                self.path.display(),
                self.size,
                self.file_size,
                self.address,
                self.sha256
            )
        } else {
            format!(
                "backup: {} ({} bytes at 0x{:x}, sha256 {})",
                self.path.display(),
                self.size,
                self.address,
                self.sha256
            )
        }
    }
}

/// Escribe un backup en `dir` con el cuerpo que produce
/// `write_body` (que devuelve el SHA-256 de lo escrito) y el
/// sidecar JSON. El .bin se crea con create_new (no se
/// sobrescribe) y el sidecar tampoco: si el .bin es nuevo, el
/// sidecar no debería existir. Es el embudo único de los
/// backups de partición: quien escribe un backup pasa por
/// aquí o el sidecar no existe.
///
/// Antes de crear el fichero se comprueba el espacio libre
/// del volumen destino (check_backup_free_space): en raw se
/// exige el tamaño completo más la reserva del sidecar; en
/// sparse, solo el mínimo prudente (el tamaño en disco no se
/// conoce por adelantado). `free_space` es la consulta
/// inyectada (tests); None usa la consulta real del sistema.
///
/// Si el cuerpo o el sidecar fallan a mitad, NO queda un
/// .bin parcial con pinta de válido: el .bin se borra (y el
/// sidecar también si llegó a crearse). Sin sidecar, un .bin
/// huérfano no se puede verificar ni restaurar, así que
/// borrarlo es lo seguro; el sidecar solo se borra si lo creó
/// esta llamada (uno preexistente, que hizo fallar la
/// creación con AlreadyExists, no se toca).
fn write_backup_file<F>(
    dir: &Path,
    name: &str,
    address: u64,
    size: u64,
    hw_code: Option<u16>,
    format: &str,
    free_space: Option<FreeSpaceQuery>,
    write_body: F,
) -> Result<PartitionBackupInfo, BackupError>
where
    F: FnOnce(&mut File) -> Result<String, BackupError>,
{
    fs::create_dir_all(dir).map_err(|error| {
        BackupError::Io(io::Error::new(
            error.kind(),
            format!("cannot create backup directory {}: {error}", dir.display()),
        ))
    })?;
    // El nombre de la partición termina en el nombre del
    // fichero (`{name}-{timestamp}.bin`): viene de la GPT del
    // equipo o lo teclea el usuario, así que se valida antes
    // del join — un `..` o un separador no debe salirse de la
    // carpeta de backup.
    if !crate::core::gpt::is_safe_backup_name(name) {
        return Err(BackupError::InvalidPartition(format!(
            "unsafe partition name for a backup file: {name:?}"
        )));
    }
    let timestamp = timestamp_now()?;
    let path = dir.join(format!("{name}-{timestamp}.bin"));
    // La ruta final debe quedarse dentro de `dir`: el nombre
    // ya se validó como un solo componente, así que el padre
    // de la ruta tiene que ser `dir`.
    if path.parent() != Some(dir) {
        return Err(BackupError::InvalidPartition(format!(
            "backup path escapes the backup directory: {}",
            path.display()
        )));
    }
    // Pre-chequeo de espacio libre ANTES de crear el fichero:
    // si no hay sitio, error sin haber escrito nada.
    check_backup_free_space(dir, &path, format, size, free_space)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                BackupError::AlreadyExists(path.clone())
            } else {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("cannot create backup {}: {error}", path.display()),
                ))
            }
        })?;
    let sidecar_path = path.with_extension("json");
    // Cuerpo + sidecar dentro de un cierre que es dueño del
    // fichero: al salir del cierre (éxito o error) el
    // descriptor ya está cerrado, y en Windows un fichero
    // abierto no se puede borrar, así que la limpieza del
    // parcial tiene que ir después del cierre.
    let mut sidecar_created = false;
    let result = (|| {
        let mut file = file;
        let sha256 = write_body(&mut file)?;
        file.flush()?;
        let file_size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        let sidecar = json!({
            "partition": name,
            "format": format,
            "address": address,
            "size": size,
            "file_size": file_size,
            "sha256": sha256,
            "hw_code": hw_code,
            "timestamp": timestamp,
        });
        let mut sidecar_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&sidecar_path)
            .map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    BackupError::AlreadyExists(sidecar_path.clone())
                } else {
                    BackupError::Io(io::Error::new(
                        error.kind(),
                        format!(
                            "cannot create backup sidecar {}: {error}",
                            sidecar_path.display()
                        ),
                    ))
                }
            })?;
        sidecar_created = true;
        sidecar_file.write_all(serde_json::to_string_pretty(&sidecar)?.as_bytes())?;
        sidecar_file.flush()?;
        Ok(PartitionBackupInfo {
            path: path.clone(),
            sha256,
            address,
            size,
            format: format.to_string(),
            file_size,
        })
    })();
    if result.is_err() {
        // Limpieza del parcial: el .bin sin sidecar (o a
        // medias) no debe quedar con pinta de válido. El
        // sidecar solo se borra si lo creó esta llamada.
        let _ = fs::remove_file(&path);
        if sidecar_created {
            let _ = fs::remove_file(&sidecar_path);
        }
    }
    result
}

/// Escribe un backup de partición a partir de unos bytes ya
/// leídos (particiones pequeñas). El sidecar lleva el modelo
/// (hw_code si se conoce), la dirección, el tamaño y el
/// SHA-256. No sobrescribe: si el fichero existe, error.
pub fn write_partition_backup_bytes(
    dir: &Path,
    name: &str,
    address: u64,
    hw_code: Option<u16>,
    data: &[u8],
) -> Result<PartitionBackupInfo, BackupError> {
    let size = data.len() as u64;
    write_backup_file(dir, name, address, size, hw_code, "raw", None, |file| {
        file.write_all(data)?;
        Ok(sha256_hex(data))
    })
}

/// Escribe un backup de partición volcando `size` bytes desde
/// `reader` (particiones grandes, sin cargarlas en RAM). Si el
/// lector da menos bytes de los pedidos (o más), error: un
/// backup corto no es un backup.
pub fn write_partition_backup_stream(
    dir: &Path,
    name: &str,
    address: u64,
    hw_code: Option<u16>,
    reader: &mut dyn Read,
    size: u64,
) -> Result<PartitionBackupInfo, BackupError> {
    write_backup_file(dir, name, address, size, hw_code, "raw", None, |file| {
        let mut hasher = Sha256::new();
        let mut remaining = size;
        let mut buf = vec![0u8; 1024 * 1024];
        while remaining > 0 {
            let want = (remaining.min(buf.len() as u64)) as usize;
            let read = reader.read(&mut buf[..want]).map_err(|error| {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("backup stream read failed: {error}"),
                ))
            })?;
            if read == 0 {
                return Err(BackupError::InvalidBackup(format!(
                    "backup stream ended early: {remaining} of {size} bytes missing"
                )));
            }
            hasher.update(&buf[..read]);
            file.write_all(&buf[..read])?;
            remaining -= read as u64;
        }
        // Un lector que dé más bytes de los pedidos también es
        // un backup corrupto: se detecta leyendo un byte más.
        let mut extra = [0u8; 1];
        if reader.read(&mut extra)? != 0 {
            return Err(BackupError::InvalidBackup(format!(
                "backup stream has more than {size} bytes"
            )));
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    })
}

/// (offset, tamaño) de una partición por nombre (GPT primero,
/// PMT si no hay GPT o el nombre no está en ella). Una
/// partición de tamaño 0 no se puede respaldar. Es pub(crate)
/// porque la restauración (restore.rs) resuelve el mismo rango.
pub(crate) fn resolve_partition_range(
    name: &str,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
) -> Result<(u64, u64), BackupError> {
    let (offset, size) = if let Some(table) = gpt {
        match resolve_partition(name, table) {
            Ok(found) => found,
            Err(_) => match pmt {
                Some(table) => resolve_pmt_partition(name, table).map_err(|error| {
                    BackupError::InvalidPartition(format!(
                        "partition {name} not found in the GPT table or the PMT table: {error}"
                    ))
                })?,
                None => {
                    return Err(BackupError::InvalidPartition(format!(
                        "partition {name} not found in the GPT table"
                    )))
                }
            },
        }
    } else if let Some(table) = pmt {
        resolve_pmt_partition(name, table).map_err(|error| {
            BackupError::InvalidPartition(format!(
                "partition {name} not found in the PMT table: {error}"
            ))
        })?
    } else {
        return Err(BackupError::InvalidPartition(
            "partition backup needs a GPT table, a PMT table, or both".to_string(),
        ));
    };
    if size == 0 {
        return Err(BackupError::InvalidPartition(format!(
            "partition {name} has size 0: nothing to back up"
        )));
    }
    Ok((offset, size))
}

/// Lee una partición por nombre (GPT primero, PMT si no hay
/// GPT o el nombre no está en ella) y la vuelca a disco en
/// `dir` como `<nombre>-<YYYYMMDD-HHMMSS>.bin` + sidecar
/// `.json` (modelo/hw_code, dirección, tamaño, SHA-256).
/// Particiones pequeñas se leen enteras; las grandes se
/// vuelcan por tramos con read_partition_to_writer /
/// read_flash_to_writer, sin cargarlas en RAM. No sobrescribe
/// un backup existente. Devuelve la ruta y el SHA-256: el
/// llamador lo muestra en el log antes de escribir nada.
pub fn backup_partition_to_file(
    session: &mut DaSession,
    name: &str,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    dir: &Path,
) -> Result<PartitionBackupInfo, BackupError> {
    let (offset, size) = resolve_partition_range(name, gpt, pmt)?;
    let hw_code = session.hw_code;
    if size <= BACKUP_WHOLE_READ_LIMIT {
        let data = session.read_partition_any(name, gpt, pmt, size)?;
        if data.len() as u64 != size {
            return Err(BackupError::InvalidBackup(format!(
                "short read backing up {name}: got {} of {size} bytes",
                data.len()
            )));
        }
        return write_partition_backup_bytes(dir, name, offset, hw_code, &data);
    }
    // Partición grande: volcado por tramos, sin cargarla en
    // RAM. La dirección legacy es u64 (el cable lleva BE u64):
    // un tramo que desborde u64 es error, nunca se envuelve
    // en silencio.
    let address = offset;
    let storage = session.storage;
    let part = session.part;
    write_backup_file(dir, name, offset, size, hw_code, "raw", None, |file| {
        let mut hasher = Sha256::new();
        let mut remaining = size;
        let mut chunk_offset: u64 = 0;
        while remaining > 0 {
            let chunk = remaining.min(BACKUP_STREAM_CHUNK);
            let chunk_address = address.checked_add(chunk_offset).ok_or_else(|| {
                BackupError::InvalidPartition(format!(
                    "partition {name} chunk at 0x{chunk_offset:x} overflows the legacy address"
                ))
            })?;
            // Hasher como writer: read_flash_to_writer vuelca
            // en él y el hash se calcula al vuelo.
            let mut hashing = HashingWriter {
                inner: &mut *file,
                hasher: &mut hasher,
            };
            let written =
                session.read_flash_to_writer(chunk_address, chunk, storage, part, &mut hashing)?;
            if written != chunk {
                return Err(BackupError::InvalidBackup(format!(
                    "short read backing up {name}: got {written} of {chunk} bytes in chunk at 0x{chunk_offset:x}"
                )));
            }
            chunk_offset += chunk;
            remaining -= chunk;
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    })
}

/// Writer que reenvía a otro writer y alimenta un SHA-256 al
/// vuelo: el volcado por tramos hashea sin guardar los datos.
struct HashingWriter<'a, W: Write> {
    inner: &'a mut W,
    hasher: &'a mut Sha256,
}

impl<W: Write> Write for HashingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hasher.update(&buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// ---------------------------------------------------------------------
// Backup sparse (formato sparse de Android).
// ---------------------------------------------------------------------

/// Tamaño de bloque del formato sparse de Android (el mismo
/// que usan las imágenes del firmware: `simg2img` lo
/// entiende y fastboot lo flashea directo).
pub const SPARSE_BLOCK_SIZE: usize = 4096;
// Formato sparse de Android (system/core/libsparse): las
// constantes son pub(crate) porque el lector de imágenes
// sparse de restore.rs las comparte.
pub(crate) const SPARSE_MAGIC: u32 = 0xED26FF3A;
pub(crate) const SPARSE_MAJOR_VERSION: u16 = 1;
pub(crate) const SPARSE_MINOR_VERSION: u16 = 0;
pub(crate) const SPARSE_FILE_HEADER_SIZE: u16 = 28;
pub(crate) const SPARSE_CHUNK_HEADER_SIZE: u16 = 12;
pub(crate) const SPARSE_CHUNK_RAW: u16 = 0xCAC1;
pub(crate) const SPARSE_CHUNK_FILL: u16 = 0xCAC2;
pub(crate) const SPARSE_CHUNK_DONT_CARE: u16 = 0xCAC3;
pub(crate) const SPARSE_CHUNK_CRC32: u16 = 0xCAC4;
/// Máximo de datos en un trozo RAW (1 MiB): una racha larga
/// de bloques con datos se parte en varios trozos en vez de
/// acumularla entera en RAM.
const SPARSE_MAX_RAW_CHUNK_BYTES: usize = 1024 * 1024;

/// Codificador sparse por streaming: recibe los bytes
/// originales en trozos de cualquier tamaño, hashea el
/// original al vuelo y escribe la imagen sparse en `inner`.
/// La cabecera se escribe con ceros al crear y se parchea al
/// final (el total de bloques y de trozos solo se conoce
/// cuando termina la lectura), así que `inner` tiene que
/// permitir Seek.
struct SparseEncoder<W: Write + Seek> {
    inner: W,
    hasher: Sha256,
    expected_size: u64,
    bytes_seen: u64,
    written: u64,
    total_blocks: u32,
    total_chunks: u32,
    staging: [u8; SPARSE_BLOCK_SIZE],
    staging_len: usize,
    run_is_zero: bool,
    run_blocks: u32,
    run_raw: Vec<u8>,
}

impl<W: Write + Seek> SparseEncoder<W> {
    fn new(mut inner: W, expected_size: u64) -> Result<Self, BackupError> {
        inner.write_all(&[0u8; SPARSE_FILE_HEADER_SIZE as usize])?;
        Ok(Self {
            inner,
            hasher: Sha256::new(),
            expected_size,
            bytes_seen: 0,
            written: SPARSE_FILE_HEADER_SIZE as u64,
            total_blocks: 0,
            total_chunks: 0,
            staging: [0u8; SPARSE_BLOCK_SIZE],
            staging_len: 0,
            run_is_zero: true,
            run_blocks: 0,
            run_raw: Vec::new(),
        })
    }

    /// Empuja bytes originales: se hashean tal cual llegan y
    /// se van clasificando por bloques de 4 KiB (todo ceros
    /// -> DONT_CARE; con datos -> RAW). Acepta trozos de
    /// cualquier tamaño (el DA escribe como le llega).
    fn push_bytes(&mut self, mut buf: &[u8]) -> Result<(), BackupError> {
        self.hasher.update(buf);
        self.bytes_seen += buf.len() as u64;
        while !buf.is_empty() {
            let take = (SPARSE_BLOCK_SIZE - self.staging_len).min(buf.len());
            self.staging[self.staging_len..self.staging_len + take].copy_from_slice(&buf[..take]);
            self.staging_len += take;
            buf = &buf[take..];
            if self.staging_len == SPARSE_BLOCK_SIZE {
                let block = self.staging;
                self.push_block(&block)?;
                self.staging_len = 0;
            }
        }
        Ok(())
    }

    fn push_block(&mut self, block: &[u8; SPARSE_BLOCK_SIZE]) -> Result<(), BackupError> {
        self.total_blocks = self.total_blocks.checked_add(1).ok_or_else(|| {
            BackupError::InvalidBackup("sparse image exceeds the 32-bit block count".to_string())
        })?;
        if block.iter().all(|byte| *byte == 0) {
            if !self.run_is_zero && self.run_blocks > 0 {
                self.flush_raw_run()?;
            }
            self.run_is_zero = true;
            self.run_blocks += 1;
        } else {
            if self.run_is_zero && self.run_blocks > 0 {
                self.flush_dont_care_run()?;
            }
            self.run_is_zero = false;
            self.run_raw.extend_from_slice(block);
            self.run_blocks += 1;
            if self.run_raw.len() >= SPARSE_MAX_RAW_CHUNK_BYTES {
                self.flush_raw_run()?;
            }
        }
        Ok(())
    }

    fn write_chunk_header(
        &mut self,
        chunk_type: u16,
        chunk_blocks: u32,
        total_size: u32,
    ) -> Result<(), BackupError> {
        let mut header = [0u8; SPARSE_CHUNK_HEADER_SIZE as usize];
        header[0..2].copy_from_slice(&chunk_type.to_le_bytes());
        header[2..4].copy_from_slice(&0u16.to_le_bytes());
        header[4..8].copy_from_slice(&chunk_blocks.to_le_bytes());
        header[8..12].copy_from_slice(&total_size.to_le_bytes());
        self.inner.write_all(&header)?;
        Ok(())
    }

    fn flush_raw_run(&mut self) -> Result<(), BackupError> {
        if self.run_blocks == 0 || self.run_is_zero {
            return Ok(());
        }
        let data_len = u32::try_from(self.run_raw.len())
            .map_err(|_| BackupError::InvalidBackup("sparse RAW chunk too large".to_string()))?;
        let total = (SPARSE_CHUNK_HEADER_SIZE as u32)
            .checked_add(data_len)
            .ok_or_else(|| BackupError::InvalidBackup("sparse RAW chunk too large".to_string()))?;
        self.write_chunk_header(SPARSE_CHUNK_RAW, self.run_blocks, total)?;
        self.inner.write_all(&self.run_raw)?;
        self.written += total as u64;
        self.total_chunks = self.total_chunks.checked_add(1).ok_or_else(|| {
            BackupError::InvalidBackup("sparse image exceeds the 32-bit chunk count".to_string())
        })?;
        self.run_raw.clear();
        self.run_blocks = 0;
        Ok(())
    }

    fn flush_dont_care_run(&mut self) -> Result<(), BackupError> {
        if self.run_blocks == 0 || !self.run_is_zero {
            return Ok(());
        }
        self.write_chunk_header(
            SPARSE_CHUNK_DONT_CARE,
            self.run_blocks,
            SPARSE_CHUNK_HEADER_SIZE as u32,
        )?;
        self.written += SPARSE_CHUNK_HEADER_SIZE as u64;
        self.total_chunks = self.total_chunks.checked_add(1).ok_or_else(|| {
            BackupError::InvalidBackup("sparse image exceeds the 32-bit chunk count".to_string())
        })?;
        self.run_blocks = 0;
        Ok(())
    }

    /// Cierra la imagen: vacía el último bloque parcial
    /// (relleno con ceros: el sidecar guarda el tamaño
    /// original, así que la reconstrucción sabe cuántos bytes
    /// son reales), vuelca la racha abierta, comprueba que
    /// llegaron exactamente `expected_size` bytes y parchea la
    /// cabecera con los totales. Devuelve el SHA-256 de los
    /// bytes originales y los bytes escritos en disco.
    fn finish(mut self) -> Result<(String, u64), BackupError> {
        if self.staging_len > 0 {
            for byte in &mut self.staging[self.staging_len..] {
                *byte = 0;
            }
            let block = self.staging;
            self.push_block(&block)?;
            self.staging_len = 0;
        }
        if self.run_blocks > 0 {
            if self.run_is_zero {
                self.flush_dont_care_run()?;
            } else {
                self.flush_raw_run()?;
            }
        }
        if self.bytes_seen != self.expected_size {
            return Err(BackupError::InvalidBackup(format!(
                "sparse backup stream ended early: got {} of {} bytes",
                self.bytes_seen, self.expected_size
            )));
        }
        let mut header = [0u8; SPARSE_FILE_HEADER_SIZE as usize];
        header[0..4].copy_from_slice(&SPARSE_MAGIC.to_le_bytes());
        header[4..6].copy_from_slice(&SPARSE_MAJOR_VERSION.to_le_bytes());
        header[6..8].copy_from_slice(&SPARSE_MINOR_VERSION.to_le_bytes());
        header[8..10].copy_from_slice(&SPARSE_FILE_HEADER_SIZE.to_le_bytes());
        header[10..12].copy_from_slice(&SPARSE_CHUNK_HEADER_SIZE.to_le_bytes());
        header[12..16].copy_from_slice(&(SPARSE_BLOCK_SIZE as u32).to_le_bytes());
        header[16..20].copy_from_slice(&self.total_blocks.to_le_bytes());
        header[20..24].copy_from_slice(&self.total_chunks.to_le_bytes());
        header[24..28].copy_from_slice(&0u32.to_le_bytes());
        self.inner.seek(io::SeekFrom::Start(0))?;
        self.inner.write_all(&header)?;
        self.inner.flush()?;
        let sha256 = self
            .hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok((sha256, self.written))
    }
}

impl<W: Write + Seek> Write for SparseEncoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.push_bytes(buf).map_err(|error| match error {
            BackupError::Io(inner) => inner,
            other => io::Error::other(other.to_string()),
        })?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Escribe un backup sparse de partición a partir de unos
/// bytes ya leídos (particiones pequeñas). El sidecar lleva
/// format "sparse", el tamaño original y el SHA-256 de los
/// bytes originales.
pub fn write_partition_backup_sparse_bytes(
    dir: &Path,
    name: &str,
    address: u64,
    hw_code: Option<u16>,
    data: &[u8],
) -> Result<PartitionBackupInfo, BackupError> {
    let size = data.len() as u64;
    write_backup_file(dir, name, address, size, hw_code, "sparse", None, |file| {
        let mut encoder = SparseEncoder::new(&mut *file, size)?;
        encoder.write_all(data)?;
        let (sha256, _written) = encoder.finish()?;
        Ok(sha256)
    })
}

/// Escribe un backup sparse volcando `size` bytes desde
/// `reader` (particiones grandes, sin cargarlas en RAM). Si
/// el lector da menos bytes de los pedidos (o más), error.
pub fn write_partition_backup_sparse_stream(
    dir: &Path,
    name: &str,
    address: u64,
    hw_code: Option<u16>,
    reader: &mut dyn Read,
    size: u64,
) -> Result<PartitionBackupInfo, BackupError> {
    write_backup_file(dir, name, address, size, hw_code, "sparse", None, |file| {
        let mut encoder = SparseEncoder::new(&mut *file, size)?;
        let mut remaining = size;
        let mut buf = vec![0u8; 1024 * 1024];
        while remaining > 0 {
            let want = (remaining.min(buf.len() as u64)) as usize;
            let read = reader.read(&mut buf[..want]).map_err(|error| {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("sparse backup stream read failed: {error}"),
                ))
            })?;
            if read == 0 {
                return Err(BackupError::InvalidBackup(format!(
                    "sparse backup stream ended early: {remaining} of {size} bytes missing"
                )));
            }
            encoder.write_all(&buf[..read])?;
            remaining -= read as u64;
        }
        let mut extra = [0u8; 1];
        if reader.read(&mut extra)? != 0 {
            return Err(BackupError::InvalidBackup(format!(
                "sparse backup stream has more than {size} bytes"
            )));
        }
        let (sha256, _written) = encoder.finish()?;
        Ok(sha256)
    })
}

/// Lee una partición por nombre y la vuelca a disco como
/// imagen sparse (`<nombre>-<YYYYMMDD-HHMMSS>.bin` + sidecar
/// `.json` con format "sparse", tamaño original y SHA-256 de
/// los bytes originales). Particiones pequeñas se leen
/// enteras; las grandes se vuelcan por tramos con
/// read_flash_to_writer, sin cargarlas en RAM. El fichero en
/// disco solo guarda los bloques con datos: una userdata de
/// 64 GB casi vacía ocupa lo que tengan sus datos, no 64 GB.
/// La lectura sí recorre la partición entera (hay que leer
/// para saber qué bloques están vacíos): el sparse ahorra
/// disco, no tiempo de lectura.
pub fn backup_partition_to_sparse_file(
    session: &mut DaSession,
    name: &str,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    dir: &Path,
) -> Result<PartitionBackupInfo, BackupError> {
    let (offset, size) = resolve_partition_range(name, gpt, pmt)?;
    let hw_code = session.hw_code;
    if size <= BACKUP_WHOLE_READ_LIMIT {
        let data = session.read_partition_any(name, gpt, pmt, size)?;
        if data.len() as u64 != size {
            return Err(BackupError::InvalidBackup(format!(
                "short read backing up {name}: got {} of {size} bytes",
                data.len()
            )));
        }
        return write_partition_backup_sparse_bytes(dir, name, offset, hw_code, &data);
    }
    let address = offset;
    let storage = session.storage;
    let part = session.part;
    write_backup_file(dir, name, offset, size, hw_code, "sparse", None, |file| {
        let mut encoder = SparseEncoder::new(&mut *file, size)?;
        let mut remaining = size;
        let mut chunk_offset: u64 = 0;
        while remaining > 0 {
            let chunk = remaining.min(BACKUP_STREAM_CHUNK);
            let chunk_address = address.checked_add(chunk_offset).ok_or_else(|| {
                BackupError::InvalidPartition(format!(
                    "partition {name} chunk at 0x{chunk_offset:x} overflows the legacy address"
                ))
            })?;
            let written =
                session.read_flash_to_writer(chunk_address, chunk, storage, part, &mut encoder)?;
            if written != chunk {
                return Err(BackupError::InvalidBackup(format!(
                    "short read backing up {name}: got {written} of {chunk} bytes in chunk at 0x{chunk_offset:x}"
                )));
            }
            chunk_offset += chunk;
            remaining -= chunk;
        }
        let (sha256, _written) = encoder.finish()?;
        Ok(sha256)
    })
}

/// Qué copia se hace antes de borrar una partición (regla de
/// backup): todo se respalda en raw salvo userdata, que solo
/// se respalda en sparse y solo si se pide (opcional); sin esa
/// opción, userdata se borra sin copia.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EraseBackupPlan {
    /// Copia raw completa (todas las particiones menos userdata).
    Raw,
    /// Copia sparse (solo userdata, cuando se pide).
    Sparse,
    /// Sin copia (solo userdata sin la opción sparse).
    Skip,
}

/// Plan de backup antes de borrar `partition_name`:
/// userdata en sparse si `sparse_userdata` está pedido, sin
/// copia si no; cualquier otra partición, en raw.
pub fn erase_backup_plan(partition_name: &str, sparse_userdata: bool) -> EraseBackupPlan {
    // userdata en sus dos ortografías: "userdata" (GPT) y
    // "USRDATA" (PMT de MTK, abreviatura sin la 'e'). Sin el
    // alias, una userdata resuelta por la PMT caería en Raw y
    // el backup intentaría volcar la partición entera en raw.
    if is_userdata_name(partition_name) {
        if sparse_userdata {
            EraseBackupPlan::Sparse
        } else {
            EraseBackupPlan::Skip
        }
    } else {
        EraseBackupPlan::Raw
    }
}

// ---------------------------------------------------------------------
// Backup del seccfg.
// ---------------------------------------------------------------------

/// Metadatos del sidecar de un backup de seccfg (lo que se
/// sabe del seccfg leído: algoritmo y estado de bloqueo).
#[derive(Clone, Debug)]
pub struct SeccfgBackupMeta {
    /// Algoritmo con el que verificó el hash (Sha, SW, Hw...).
    pub algo: String,
    /// Estado de bloqueo leído (p. ej. "default (locked)").
    pub lock: String,
    /// hw_code del equipo, si se conoce.
    pub hw_code: Option<u16>,
}

/// Un backup de seccfg cargado y verificado desde disco.
#[derive(Clone, Debug)]
pub struct LoadedSeccfgBackup {
    /// Bytes del backup (0x200 en V4, 0x1A00 en V3).
    pub bytes: Vec<u8>,
    /// Formato detectado por la cabecera.
    pub format: super::seccfg_v3::SecCfgFormat,
    /// Algoritmo del sidecar (o "unknown" si no hay sidecar).
    pub algo: String,
    /// Estado de bloqueo del sidecar (o "unknown").
    pub lock: String,
    /// Dirección del sidecar, si la había.
    pub address: Option<u64>,
    /// SHA-256 de los bytes leídos.
    pub sha256: String,
}

/// Nombre de fichero con marca temporal para un backup de
/// seccfg: `seccfg-v4-<YYYYMMDD-HHMMSS>.bin` o
/// `seccfg-v3-<YYYYMMDD-HHMMSS>.bin`.
pub fn seccfg_backup_filename(format: super::seccfg_v3::SecCfgFormat, timestamp: &str) -> String {
    match format {
        super::seccfg_v3::SecCfgFormat::V3 => format!("seccfg-v3-{timestamp}.bin"),
        super::seccfg_v3::SecCfgFormat::V4 => format!("seccfg-v4-{timestamp}.bin"),
        super::seccfg_v3::SecCfgFormat::Unknown => format!("seccfg-unknown-{timestamp}.bin"),
    }
}

/// Guarda un backup de seccfg en `path` (ruta completa del
/// .bin, que el llamador construye con
/// seccfg_backup_filename + el directorio): los bytes tal
/// cual se leyeron, más un sidecar `.json` con formato,
/// dirección, algoritmo, estado de bloqueo, hw_code, marca
/// temporal y SHA-256. La longitud tiene que ser la del
/// formato (0x200 en V4, 0x1A00 en V3): un backup corto no
/// se guarda. No sobrescribe: si el fichero existe, error.
/// Devuelve la ruta escrita.
pub fn save_seccfg_backup(
    path: &Path,
    format: super::seccfg_v3::SecCfgFormat,
    address: u64,
    raw_bytes: &[u8],
    meta: &SeccfgBackupMeta,
) -> Result<PathBuf, BackupError> {
    let expected_len = match format {
        super::seccfg_v3::SecCfgFormat::V3 => SECCFG_V3_READ_LEN,
        super::seccfg_v3::SecCfgFormat::V4 => SECCFG_READ_LEN,
        super::seccfg_v3::SecCfgFormat::Unknown => {
            return Err(BackupError::InvalidBackup(
                "cannot back up a seccfg of unknown format".to_string(),
            ))
        }
    };
    if raw_bytes.len() != expected_len {
        return Err(BackupError::InvalidBackup(format!(
            "seccfg {} backup must be {expected_len:#x} bytes, got {:#x}",
            format.display(),
            raw_bytes.len()
        )));
    }
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir).map_err(|error| {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("cannot create backup directory {}: {error}", dir.display()),
                ))
            })?;
        }
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                BackupError::AlreadyExists(path.to_path_buf())
            } else {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("cannot create seccfg backup {}: {error}", path.display()),
                ))
            }
        })?;
    file.write_all(raw_bytes)?;
    file.flush()?;
    let sha256 = sha256_hex(raw_bytes);
    let timestamp = timestamp_now()?;
    let sidecar_path = path.with_extension("json");
    let sidecar = json!({
        "partition": "seccfg",
        "format": format.display(),
        "address": address,
        "algo": meta.algo,
        "lock": meta.lock,
        "hw_code": meta.hw_code,
        "timestamp": timestamp,
        "sha256": sha256,
    });
    let mut sidecar_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&sidecar_path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                BackupError::AlreadyExists(sidecar_path.clone())
            } else {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!(
                        "cannot create seccfg backup sidecar {}: {error}",
                        sidecar_path.display()
                    ),
                ))
            }
        })?;
    sidecar_file.write_all(serde_json::to_string_pretty(&sidecar)?.as_bytes())?;
    sidecar_file.flush()?;
    Ok(path.to_path_buf())
}

/// Verifica unos bytes de seccfg sin sesión (solo host):
/// detecta el formato por la cabecera, exige la longitud del
/// formato (0x200 en V4, 0x1A00 en V3) y re-parsea/verifica
/// los bytes con los algoritmos del host (Sha y SW). Un hash
/// HW no verifica sin el motor SEJ del equipo: se devuelve
/// un error claro (nunca se restaura a ciegas). Devuelve el
/// formato verificado.
pub fn verify_seccfg_backup_bytes(
    bytes: &[u8],
) -> Result<super::seccfg_v3::SecCfgFormat, BackupError> {
    use super::seccfg_v3::SecCfgFormat;
    let format = super::seccfg_v3::detect_seccfg_format(bytes);
    match format {
        SecCfgFormat::V4 => {
            if bytes.len() != SECCFG_READ_LEN {
                return Err(BackupError::InvalidBackup(format!(
                    "seccfg V4 backup must be {SECCFG_READ_LEN:#x} bytes, got {:#x}",
                    bytes.len()
                )));
            }
            parse_seccfg(bytes).map_err(|error| match error {
                super::seccfg::SeccfgError::HashMismatch => BackupError::InvalidBackup(
                    "seccfg V4 backup hash does not verify on the host (it may be a hardware-sealed hash: restoring needs a live device session to verify; refusing to restore blind)".to_string(),
                ),
                other => BackupError::InvalidBackup(format!("seccfg V4 backup invalid: {other}")),
            })?;
        }
        SecCfgFormat::V3 => {
            if bytes.len() != SECCFG_V3_READ_LEN {
                return Err(BackupError::InvalidBackup(format!(
                    "seccfg V3 backup must be {SECCFG_V3_READ_LEN:#x} bytes, got {:#x}",
                    bytes.len()
                )));
            }
            parse_seccfg_v3(bytes).map_err(|error| match error {
                super::seccfg_v3::SeccfgV3Error::InnerUnverified => {
                    BackupError::InvalidBackup(
                        "seccfg V3 backup inner data does not verify on the host (it may be a hardware-sealed inner: restoring needs a live device session to verify; refusing to restore blind)".to_string(),
                    )
                }
                other => {
                    BackupError::InvalidBackup(format!("seccfg V3 backup invalid: {other}"))
                }
            })?;
        }
        SecCfgFormat::Unknown => {
            return Err(BackupError::InvalidBackup(
                "seccfg backup has an unknown format (neither V3 nor V4 header)".to_string(),
            ));
        }
    }
    Ok(format)
}

/// Carga un backup de seccfg desde `path` (.bin) y lo
/// verifica con verify_seccfg_backup_bytes (longitud,
/// formato y hash en el host). Si hay sidecar `.json`, se
/// lee y se comprueba su SHA-256 contra los bytes; sin
/// sidecar, algo/lock/address quedan en "unknown"/None.
/// Un backup que no verifica no se carga: nunca se restaura
/// a ciegas.
pub fn load_seccfg_backup(path: &Path) -> Result<LoadedSeccfgBackup, BackupError> {
    let bytes = fs::read(path).map_err(|error| {
        BackupError::Io(io::Error::new(
            error.kind(),
            format!("cannot read seccfg backup {}: {error}", path.display()),
        ))
    })?;
    let format = verify_seccfg_backup_bytes(&bytes)?;
    let sha256 = sha256_hex(&bytes);
    let mut algo = "unknown".to_string();
    let mut lock = "unknown".to_string();
    let mut address = None;
    let sidecar_path = path.with_extension("json");
    if let Ok(sidecar_text) = fs::read_to_string(&sidecar_path) {
        let sidecar: serde_json::Value = serde_json::from_str(&sidecar_text).map_err(|error| {
            BackupError::InvalidBackup(format!(
                "seccfg backup sidecar {} is not valid JSON: {error}",
                sidecar_path.display()
            ))
        })?;
        if let Some(sidecar_sha) = sidecar.get("sha256").and_then(|value| value.as_str()) {
            if sidecar_sha != sha256 {
                return Err(BackupError::InvalidBackup(format!(
                    "seccfg backup sidecar SHA-256 ({sidecar_sha}) does not match the backup bytes ({sha256}): the backup is corrupt"
                )));
            }
        }
        if let Some(value) = sidecar.get("algo").and_then(|value| value.as_str()) {
            algo = value.to_string();
        }
        if let Some(value) = sidecar.get("lock").and_then(|value| value.as_str()) {
            lock = value.to_string();
        }
        address = sidecar.get("address").and_then(|value| value.as_u64());
    }
    Ok(LoadedSeccfgBackup {
        bytes,
        format,
        algo,
        lock,
        address,
        sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Directorio temporal único para un test (se borra al
    /// final; sin dependencia de tempfile).
    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("aleja-tool-backup-tests")
            .join(format!(
                "{name}-{}-{}",
                std::process::id(),
                timestamp_now().unwrap_or_default()
            ));
        fs::create_dir_all(&dir).expect("test dir must be created");
        dir
    }

    fn remove_test_dir(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn timestamp_matches_known_dates() {
        // Epoch UTC y una fecha conocida (2023-11-14 22:13:20
        // UTC = 1700000000).
        assert_eq!(timestamp_from_unix(0), "19700101-000000");
        assert_eq!(timestamp_from_unix(1_700_000_000), "20231114-221320");
        assert_eq!(timestamp_from_unix(86_400), "19700102-000000");
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn write_bytes_roundtrip_and_sidecar() {
        let dir = test_dir("bytes");
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let info = write_partition_backup_bytes(&dir, "frp", 0x100000, Some(0x1234), &data)
            .expect("backup must be written");
        assert!(info.path.exists(), "backup file must exist");
        assert_eq!(info.sha256, sha256_hex(&data));
        assert_eq!(info.address, 0x100000);
        assert_eq!(info.size, data.len() as u64);
        let back = fs::read(&info.path).expect("backup must be readable");
        assert_eq!(back, data, "roundtrip bytes must match");
        let sidecar_path = info.path.with_extension("json");
        let sidecar: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&sidecar_path).expect("sidecar must exist"))
                .expect("sidecar must be valid JSON");
        assert_eq!(sidecar["partition"], "frp");
        assert_eq!(sidecar["format"], "raw");
        assert_eq!(sidecar["address"], 0x100000);
        assert_eq!(sidecar["size"], data.len() as u64);
        assert_eq!(sidecar["sha256"], sha256_hex(&data));
        assert_eq!(sidecar["hw_code"], 0x1234);
        remove_test_dir(&dir);
    }

    #[test]
    fn write_refuses_to_overwrite() {
        let dir = test_dir("overwrite");
        let data = b"backup data";
        let info = write_partition_backup_bytes(&dir, "frp", 0x100000, None, data)
            .expect("first backup must be written");
        // Mismo nombre de fichero: el segundo intento (con el
        // mismo segundo en la marca) debe fallar; si el reloj
        // cambió de segundo, el nombre cambia y no hay
        // colisión: en ese caso se fuerza la colisión
        // escribiendo de nuevo sobre la misma ruta.
        let direct = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info.path);
        assert!(
            direct.is_err(),
            "create_new on an existing backup must fail"
        );
        remove_test_dir(&dir);
    }

    #[test]
    fn write_stream_roundtrip_and_rejects_short_stream() {
        let dir = test_dir("stream");
        let data: Vec<u8> = (0..5_000_000u32).map(|i| (i % 251) as u8).collect();
        let mut reader = Cursor::new(data.clone());
        let info = write_partition_backup_stream(
            &dir,
            "userdata",
            0x1000000,
            None,
            &mut reader,
            data.len() as u64,
        )
        .expect("stream backup must be written");
        assert_eq!(info.sha256, sha256_hex(&data));
        assert_eq!(fs::read(&info.path).expect("backup must be readable"), data);
        // Flujo corto: faltan bytes (otro nombre para no
        // chocar con el backup anterior del mismo segundo).
        let mut short = Cursor::new(data[..100].to_vec());
        let error = write_partition_backup_stream(
            &dir,
            "userdata-short",
            0x1000000,
            None,
            &mut short,
            data.len() as u64,
        )
        .expect_err("short stream must error");
        assert!(
            matches!(error, BackupError::InvalidBackup(_)),
            "short stream must be InvalidBackup: {error}"
        );
        remove_test_dir(&dir);
    }

    /// Seccfg V4 sintético válido con algoritmo Sha (mismo
    /// constructor que en seccfg.rs).
    fn synthetic_sha_seccfg_v4(lock: u32) -> Vec<u8> {
        use sha2::Digest as _;
        let mut data = vec![0u8; SECCFG_READ_LEN];
        data[0..4].copy_from_slice(&0x4D4D4D4Du32.to_le_bytes());
        data[4..8].copy_from_slice(&4u32.to_le_bytes());
        data[8..12].copy_from_slice(&60u32.to_le_bytes());
        data[12..16].copy_from_slice(&lock.to_le_bytes());
        data[16..20].copy_from_slice(&0u32.to_le_bytes());
        data[20..24].copy_from_slice(&0u32.to_le_bytes());
        data[24..28].copy_from_slice(&0x45454545u32.to_le_bytes());
        let digest = Sha256::digest(&data[..28]);
        data[28..60].copy_from_slice(digest.as_slice());
        data
    }

    /// Seccfg V3 sintético válido con algoritmo SW (mismo
    /// constructor que en seccfg_v3.rs).
    fn synthetic_sw_seccfg_v3(attr: u32, enc_len: u32) -> Option<Vec<u8>> {
        use crate::mtk::da::seccfg::aes256_cbc_encrypt_sw;
        let mut inner = vec![0u8; crate::mtk::da::seccfg_v3::SECCFG_V3_DATA_LEN];
        inner[0..4].copy_from_slice(b"IIII");
        inner[0x824..0x828].copy_from_slice(&0x43434343u32.to_le_bytes());
        inner[0x828..0x82c].copy_from_slice(&attr.to_le_bytes());
        inner[0x850..0x854].copy_from_slice(b"XXXX");
        aes256_cbc_encrypt_sw(&mut inner).ok()?;
        let mut data = vec![0u8; SECCFG_V3_READ_LEN];
        data[..16].copy_from_slice(b"AND_SECCFG_v\0\0\0\0");
        data[0x10..0x14].copy_from_slice(&0x4D4D4D4Du32.to_le_bytes());
        data[0x14..0x18].copy_from_slice(&3u32.to_le_bytes());
        data[0x18..0x1c].copy_from_slice(&0x1860u32.to_le_bytes());
        data[0x20..0x24].copy_from_slice(&enc_len.to_le_bytes());
        data[0x2c..0x2c + crate::mtk::da::seccfg_v3::SECCFG_V3_DATA_LEN].copy_from_slice(&inner);
        data[0x185c..0x1860].copy_from_slice(&0x45454545u32.to_le_bytes());
        Some(data)
    }

    #[test]
    fn seccfg_backup_roundtrip_v4_sha() {
        let dir = test_dir("seccfg-v4");
        let bytes = synthetic_sha_seccfg_v4(1);
        let meta = SeccfgBackupMeta {
            algo: "Sha (plain SHA-256)".to_string(),
            lock: "default (locked)".to_string(),
            hw_code: Some(0x1234),
        };
        let path = dir.join(seccfg_backup_filename(
            crate::mtk::da::seccfg_v3::SecCfgFormat::V4,
            &timestamp_now().expect("timestamp"),
        ));
        let saved = save_seccfg_backup(
            &path,
            crate::mtk::da::seccfg_v3::SecCfgFormat::V4,
            0x800000,
            &bytes,
            &meta,
        )
        .expect("V4 backup must be saved");
        assert_eq!(saved, path);
        let loaded = load_seccfg_backup(&path).expect("V4 backup must load");
        assert_eq!(loaded.bytes, bytes);
        assert_eq!(loaded.format, crate::mtk::da::seccfg_v3::SecCfgFormat::V4);
        assert_eq!(loaded.algo, "Sha (plain SHA-256)");
        assert_eq!(loaded.lock, "default (locked)");
        assert_eq!(loaded.address, Some(0x800000));
        assert_eq!(loaded.sha256, sha256_hex(&bytes));
        remove_test_dir(&dir);
    }

    #[test]
    fn seccfg_backup_roundtrip_v3_sw() {
        let dir = test_dir("seccfg-v3");
        let bytes = synthetic_sw_seccfg_v3(0x33333333, 0x01000000)
            .expect("synthetic SW V3 seccfg must build");
        let meta = SeccfgBackupMeta {
            algo: "SW (AES-256-CBC, fixed software key)".to_string(),
            lock: "default (locked)".to_string(),
            hw_code: None,
        };
        let path = dir.join(seccfg_backup_filename(
            crate::mtk::da::seccfg_v3::SecCfgFormat::V3,
            &timestamp_now().expect("timestamp"),
        ));
        save_seccfg_backup(
            &path,
            crate::mtk::da::seccfg_v3::SecCfgFormat::V3,
            0x800000,
            &bytes,
            &meta,
        )
        .expect("V3 backup must be saved");
        let loaded = load_seccfg_backup(&path).expect("V3 backup must load");
        assert_eq!(loaded.bytes, bytes);
        assert_eq!(loaded.format, crate::mtk::da::seccfg_v3::SecCfgFormat::V3);
        assert_eq!(loaded.sha256, sha256_hex(&bytes));
        remove_test_dir(&dir);
    }

    #[test]
    fn seccfg_backup_refuses_bad_backups() {
        let dir = test_dir("seccfg-bad");
        // Truncado (V4 con menos de 0x200).
        let truncated = synthetic_sha_seccfg_v4(1)[..0x100].to_vec();
        assert!(
            matches!(
                verify_seccfg_backup_bytes(&truncated),
                Err(BackupError::InvalidBackup(_))
            ),
            "truncated V4 backup must be refused"
        );
        // Formato desconocido.
        assert!(
            matches!(
                verify_seccfg_backup_bytes(&[0xAAu8; 0x200]),
                Err(BackupError::InvalidBackup(_))
            ),
            "unknown-format backup must be refused"
        );
        // Hash corrupto (un byte cambiado en el hash guardado).
        let mut corrupt = synthetic_sha_seccfg_v4(1);
        corrupt[40] ^= 0xFF;
        assert!(
            matches!(
                verify_seccfg_backup_bytes(&corrupt),
                Err(BackupError::InvalidBackup(_))
            ),
            "corrupt-hash V4 backup must be refused"
        );
        // Longitud V3 incorrecta (cabecera V3 con 0x200 bytes).
        let v3_short = synthetic_sw_seccfg_v3(0x33333333, 0x01000000)
            .expect("synthetic SW V3 seccfg must build")[..0x200]
            .to_vec();
        assert!(
            matches!(
                verify_seccfg_backup_bytes(&v3_short),
                Err(BackupError::InvalidBackup(_))
            ),
            "wrong-length V3 backup must be refused"
        );
        // Guardar se niega a sobrescribir.
        let bytes = synthetic_sha_seccfg_v4(1);
        let meta = SeccfgBackupMeta {
            algo: "Sha".to_string(),
            lock: "default (locked)".to_string(),
            hw_code: None,
        };
        let path = dir.join("seccfg-v4-test.bin");
        save_seccfg_backup(
            &path,
            crate::mtk::da::seccfg_v3::SecCfgFormat::V4,
            0x800000,
            &bytes,
            &meta,
        )
        .expect("first save must work");
        let error = save_seccfg_backup(
            &path,
            crate::mtk::da::seccfg_v3::SecCfgFormat::V4,
            0x800000,
            &bytes,
            &meta,
        )
        .expect_err("second save on the same path must fail");
        assert!(
            matches!(error, BackupError::AlreadyExists(_)),
            "overwrite must be AlreadyExists: {error}"
        );
        // El sidecar con SHA-256 distinto se rechaza al cargar.
        let sidecar_path = path.with_extension("json");
        let mut sidecar: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&sidecar_path).expect("sidecar"))
                .expect("sidecar JSON");
        sidecar["sha256"] =
            json!("0000000000000000000000000000000000000000000000000000000000000000");
        fs::write(
            &sidecar_path,
            serde_json::to_string_pretty(&sidecar).expect("sidecar JSON"),
        )
        .expect("sidecar rewrite");
        assert!(
            matches!(
                load_seccfg_backup(&path),
                Err(BackupError::InvalidBackup(_))
            ),
            "sidecar SHA-256 mismatch must be refused"
        );
        remove_test_dir(&dir);
    }

    /// Codifica `data` en sparse (en memoria) y devuelve el
    /// fichero: alimenta el codificador en trozos de 1000
    /// bytes (desalineados con el bloque de 4 KiB) para
    /// ejercitar el staging de bloques parciales.
    fn sparse_encode(data: &[u8]) -> (Vec<u8>, String) {
        let mut cursor = Cursor::new(Vec::new());
        let mut encoder =
            SparseEncoder::new(&mut cursor, data.len() as u64).expect("encoder must be created");
        for chunk in data.chunks(1000) {
            encoder.write_all(chunk).expect("encoder must accept bytes");
        }
        let (sha256, _written) = encoder.finish().expect("encoder must finish");
        (cursor.into_inner(), sha256)
    }

    /// Decodificador sparse mínimo (solo para tests): parsea
    /// cabecera y trozos y reconstruye los bytes originales
    /// (DONT_CARE -> ceros). Panic si el formato es inválido.
    fn sparse_decode(bytes: &[u8]) -> Vec<u8> {
        assert!(
            bytes.len() >= SPARSE_FILE_HEADER_SIZE as usize,
            "sparse file too short"
        );
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        assert_eq!(magic, SPARSE_MAGIC, "sparse magic must match");
        let blk_sz = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        assert_eq!(blk_sz, SPARSE_BLOCK_SIZE, "sparse block size must be 4 KiB");
        let total_blks = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
        let total_chunks = u32::from_le_bytes(bytes[20..24].try_into().unwrap());
        let mut out = Vec::new();
        let mut pos = SPARSE_FILE_HEADER_SIZE as usize;
        for _ in 0..total_chunks {
            let chunk_type = u16::from_le_bytes(bytes[pos..pos + 2].try_into().unwrap());
            let chunk_blocks =
                u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let total_size =
                u32::from_le_bytes(bytes[pos + 8..pos + 12].try_into().unwrap()) as usize;
            pos += SPARSE_CHUNK_HEADER_SIZE as usize;
            match chunk_type {
                SPARSE_CHUNK_RAW => {
                    let data_len = chunk_blocks * blk_sz;
                    assert_eq!(total_size, SPARSE_CHUNK_HEADER_SIZE as usize + data_len);
                    out.extend_from_slice(&bytes[pos..pos + data_len]);
                    pos += data_len;
                }
                SPARSE_CHUNK_DONT_CARE => {
                    assert_eq!(total_size, SPARSE_CHUNK_HEADER_SIZE as usize);
                    out.extend(std::iter::repeat(0u8).take(chunk_blocks * blk_sz));
                }
                other => panic!("unexpected sparse chunk type {other:#x}"),
            }
        }
        assert_eq!(
            out.len(),
            total_blks * blk_sz,
            "decoded size must match total blocks"
        );
        out
    }

    #[test]
    fn sparse_all_zero_is_tiny() {
        let data = vec![0u8; 3 * SPARSE_BLOCK_SIZE];
        let (encoded, sha256) = sparse_encode(&data);
        // Cabecera (28) + un solo trozo DONT_CARE (12).
        assert_eq!(encoded.len(), 40, "all-zero input must encode to 40 bytes");
        assert_eq!(sha256, sha256_hex(&data));
        let total_chunks = u32::from_le_bytes(encoded[20..24].try_into().unwrap());
        assert_eq!(total_chunks, 1);
        assert_eq!(sparse_decode(&encoded), data, "roundtrip must be lossless");
    }

    #[test]
    fn sparse_mixed_layout_roundtrip() {
        let mut data = vec![0u8; 4 * SPARSE_BLOCK_SIZE];
        data[SPARSE_BLOCK_SIZE..2 * SPARSE_BLOCK_SIZE].fill(0xAB);
        data[2 * SPARSE_BLOCK_SIZE..3 * SPARSE_BLOCK_SIZE].fill(0xCD);
        let (encoded, sha256) = sparse_encode(&data);
        assert_eq!(sha256, sha256_hex(&data));
        let total_chunks = u32::from_le_bytes(encoded[20..24].try_into().unwrap());
        assert_eq!(total_chunks, 3, "zero, RAW(2), zero must be 3 chunks");
        let total_blks = u32::from_le_bytes(encoded[16..20].try_into().unwrap());
        assert_eq!(total_blks, 4);
        assert_eq!(sparse_decode(&encoded), data, "roundtrip must be lossless");
    }

    #[test]
    fn sparse_partial_final_block_is_zero_padded() {
        let mut data = vec![0u8; 5000];
        data[4096..5000].fill(0x5A);
        let (encoded, _sha256) = sparse_encode(&data);
        let total_blks = u32::from_le_bytes(encoded[16..20].try_into().unwrap());
        assert_eq!(total_blks, 2, "5000 bytes need 2 sparse blocks");
        let decoded = sparse_decode(&encoded);
        assert_eq!(decoded.len(), 2 * SPARSE_BLOCK_SIZE);
        assert_eq!(&decoded[..5000], &data[..]);
        assert!(
            decoded[5000..].iter().all(|byte| *byte == 0),
            "padding must be zero"
        );
    }

    #[test]
    fn sparse_short_stream_errors() {
        let dir = test_dir("sparse-short");
        let data = vec![0xAAu8; 2 * SPARSE_BLOCK_SIZE];
        let mut short = Cursor::new(data[..100].to_vec());
        let error = write_partition_backup_sparse_stream(
            &dir,
            "userdata",
            0x1000000,
            None,
            &mut short,
            data.len() as u64,
        )
        .expect_err("short sparse stream must error");
        assert!(
            matches!(error, BackupError::InvalidBackup(_)),
            "short sparse stream must be InvalidBackup: {error}"
        );
        remove_test_dir(&dir);
    }

    #[test]
    fn sparse_bytes_sidecar_says_sparse() {
        let dir = test_dir("sparse-bytes");
        let mut data = vec![0u8; 5 * SPARSE_BLOCK_SIZE];
        data[SPARSE_BLOCK_SIZE..2 * SPARSE_BLOCK_SIZE].fill(0x11);
        let info = write_partition_backup_sparse_bytes(&dir, "userdata", 0x1000000, None, &data)
            .expect("sparse backup must be written");
        assert_eq!(info.format, "sparse");
        assert_eq!(info.size, data.len() as u64);
        assert_eq!(info.sha256, sha256_hex(&data));
        assert!(
            info.file_size < data.len() as u64,
            "sparse file must be smaller than the partition"
        );
        let back = fs::read(&info.path).expect("sparse backup must be readable");
        assert_eq!(back.len() as u64, info.file_size);
        assert_eq!(
            sparse_decode(&back),
            data,
            "stored sparse file must decode to the original"
        );
        let sidecar: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(info.path.with_extension("json")).expect("sidecar must exist"),
        )
        .expect("sidecar must be valid JSON");
        assert_eq!(sidecar["format"], "sparse");
        assert_eq!(sidecar["size"], data.len() as u64);
        assert_eq!(sidecar["file_size"], info.file_size);
        assert_eq!(sidecar["sha256"], sha256_hex(&data));
        remove_test_dir(&dir);
    }

    #[test]
    fn erase_backup_plan_userdata_is_optional() {
        assert_eq!(erase_backup_plan("userdata", false), EraseBackupPlan::Skip);
        assert_eq!(erase_backup_plan("userdata", true), EraseBackupPlan::Sparse);
        assert_eq!(erase_backup_plan("USERDATA", true), EraseBackupPlan::Sparse);
        // "USRDATA" es userdata en la PMT (abreviatura, no
        // solo mayúsculas): mismo plan que userdata, nunca Raw.
        assert_eq!(erase_backup_plan("USRDATA", false), EraseBackupPlan::Skip);
        assert_eq!(erase_backup_plan("USRDATA", true), EraseBackupPlan::Sparse);
        assert_eq!(erase_backup_plan("frp", false), EraseBackupPlan::Raw);
        assert_eq!(erase_backup_plan("frp", true), EraseBackupPlan::Raw);
        assert_eq!(erase_backup_plan("persistent", false), EraseBackupPlan::Raw);
    }

    #[test]
    fn malicious_partition_name_is_rejected_before_any_write() {
        let dir = test_dir("malicious-name");
        // Nombres que intentarían salirse de la carpeta de
        // backup: todos se rechazan sin crear ningún fichero.
        for bad in ["../evil", "..", ".", "a/b", "a\\b", "", "a\0b"] {
            let result = write_partition_backup_bytes(&dir, bad, 0, None, b"abc");
            assert!(result.is_err(), "{bad:?} debe rechazarse: {result:?}");
        }
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "ningún nombre malicioso debe dejar ficheros"
        );
        // Un nombre normal sí se respalda, dentro de la carpeta.
        let info = write_partition_backup_bytes(&dir, "frp", 0, None, b"abc")
            .expect("un nombre normal debe respaldarse");
        assert!(
            info.path.starts_with(&dir),
            "el backup debe quedar en la carpeta: {}",
            info.path.display()
        );
        assert!(info.path.is_file());
        remove_test_dir(&dir);
    }

    #[test]
    fn raw_precheck_fails_without_writing_anything() {
        let dir = test_dir("precheck-raw-fail");
        // 10 000 bytes de cuerpo + 4096 de reserva del sidecar
        // = 14 096 necesarios; solo hay 100 libres.
        let error = write_backup_file(
            &dir,
            "frp",
            0x100000,
            10_000,
            None,
            "raw",
            Some(|_| Some(100)),
            |file| {
                file.write_all(b"must never be written")?;
                Ok(sha256_hex(b"must never be written"))
            },
        )
        .expect_err("backup without free space must fail");
        match &error {
            BackupError::InsufficientDiskSpace {
                needed,
                available,
                path,
            } => {
                assert_eq!(
                    *needed,
                    10_000 + 4096,
                    "needed must be size + sidecar reserve"
                );
                assert_eq!(*available, 100);
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                assert!(
                    file_name.starts_with("frp-") && file_name.ends_with(".bin"),
                    "error path must be the backup file: {}",
                    path.display()
                );
            }
            other => panic!("expected InsufficientDiskSpace, got: {other}"),
        }
        let message = error.to_string();
        assert!(
            message.contains("14096") && message.contains("100"),
            "message must say how much is needed and how much is free: {message}"
        );
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "failed pre-check must not create any file"
        );
        remove_test_dir(&dir);
    }

    /// Espacio libre justo para un backup raw de 11 bytes de
    /// cuerpo ("backup data") + 4096 de reserva del sidecar:
    /// la consulta inyectada es un puntero `fn`, así que los
    /// valores fijos van en funciones nombradas, no en
    /// cierres que capturen variables.
    fn free_space_exact_for_backup_data(_path: &Path) -> Option<u64> {
        Some(11 + 4096)
    }

    #[test]
    fn raw_precheck_passes_when_space_is_enough() {
        let dir = test_dir("precheck-raw-ok");
        let data = b"backup data";
        // Justo lo necesario: disponible == necesario pasa.
        let info = write_backup_file(
            &dir,
            "frp",
            0x100000,
            data.len() as u64,
            None,
            "raw",
            Some(free_space_exact_for_backup_data),
            |file| {
                file.write_all(data)?;
                Ok(sha256_hex(data))
            },
        )
        .expect("backup with exactly enough space must be written");
        assert_eq!(fs::read(&info.path).expect("backup must be readable"), data);
        assert!(
            info.path.with_extension("json").exists(),
            "sidecar must exist"
        );
        // Espacio desconocido (la consulta devuelve None): el
        // chequeo se salta y el backup sigue adelante.
        let info = write_backup_file(
            &dir,
            "frp-unknown",
            0x100000,
            data.len() as u64,
            None,
            "raw",
            Some(|_| None),
            |file| {
                file.write_all(data)?;
                Ok(sha256_hex(data))
            },
        )
        .expect("backup with unknown free space must be written");
        assert!(info.path.exists());
        remove_test_dir(&dir);
    }

    #[test]
    fn sparse_precheck_uses_minimum_not_partition_size() {
        // El mínimo sparse es cabecera (28) + cabecera de
        // trozo (12) + un trozo RAW entero (1 MiB) + reserva
        // del sidecar (4096).
        assert_eq!(SPARSE_MIN_FREE_SPACE, 28 + 12 + 1024 * 1024 + 4096);
        let dir = test_dir("precheck-sparse");
        // Una userdata de 64 GiB con solo 2 GiB libres: el
        // pre-chequeo pasa, porque el sparse no ocupa 64 GiB.
        let size_64gib = 64 * 1024 * 1024 * 1024u64;
        let info = write_backup_file(
            &dir,
            "userdata",
            0x1000000,
            size_64gib,
            None,
            "sparse",
            Some(|_| Some(2 * 1024 * 1024 * 1024)),
            |file| {
                file.write_all(b"sparse")?;
                Ok(sha256_hex(b"sparse"))
            },
        )
        .expect("sparse backup of a 64 GiB partition with 2 GiB free must pass the pre-check");
        assert!(info.path.exists());
        // Un byte por debajo del mínimo: falla, y dice cuánto
        // falta (el mínimo, no el tamaño de la partición).
        let error = write_backup_file(
            &dir,
            "userdata-small",
            0x1000000,
            size_64gib,
            None,
            "sparse",
            Some(|_| Some(SPARSE_MIN_FREE_SPACE - 1)),
            |file| {
                file.write_all(b"sparse")?;
                Ok(sha256_hex(b"sparse"))
            },
        )
        .expect_err("sparse backup below the minimum must fail");
        match error {
            BackupError::InsufficientDiskSpace { needed, .. } => {
                assert_eq!(needed, SPARSE_MIN_FREE_SPACE);
            }
            other => panic!("expected InsufficientDiskSpace, got: {other}"),
        }
        remove_test_dir(&dir);
    }

    #[test]
    fn partial_body_is_removed_on_write_failure() {
        let dir = test_dir("partial-body");
        // Simula "disco lleno a mitad de escritura": el cuerpo
        // escribe unos bytes y luego falla con StorageFull.
        let error = write_backup_file(
            &dir,
            "frp",
            0x100000,
            10_000,
            None,
            "raw",
            Some(|_| Some(u64::MAX)),
            |file| {
                file.write_all(b"partial backup bytes")?;
                file.flush()?;
                Err(BackupError::Io(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "simulated disk full mid-write",
                )))
            },
        )
        .expect_err("mid-write failure must error");
        assert!(
            matches!(error, BackupError::Io(_)),
            "mid-write failure must propagate as BackupError::Io: {error}"
        );
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "a failed body must not leave a partial .bin behind"
        );
        remove_test_dir(&dir);
    }

    #[test]
    fn sidecar_failure_removes_bin_too() {
        // El sidecar se crea con create_new: si ya existe, el
        // backup falla con AlreadyExists DESPUÉS de haber
        // creado el .bin. Ese .bin no debe quedar huérfano
        // (sin sidecar no se puede verificar ni restaurar) y
        // el sidecar preexistente, que no es nuestro, no se
        // toca. El nombre del sidecar depende del segundo
        // actual, así que se pre-crean los del segundo actual
        // y los dos siguientes; si el reloj se cruza de
        // segundo y no hay colisión, se reintenta con otro
        // directorio.
        for _attempt in 0..5 {
            let dir = test_dir("sidecar-fail");
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock must be after the UNIX epoch")
                .as_secs();
            for offset in 0..3u64 {
                let name = format!("frp-{}.json", timestamp_from_unix(secs + offset));
                fs::write(dir.join(name), b"{}").expect("pre-created sidecar must be written");
            }
            let result = write_backup_file(
                &dir,
                "frp",
                0x100000,
                4,
                None,
                "raw",
                Some(|_| Some(u64::MAX)),
                |file| {
                    file.write_all(b"data")?;
                    Ok(sha256_hex(b"data"))
                },
            );
            match result {
                Err(BackupError::AlreadyExists(_)) => {
                    let entries: Vec<_> = fs::read_dir(&dir)
                        .unwrap()
                        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                        .collect();
                    assert!(
                        !entries.iter().any(|name| name.ends_with(".bin")),
                        "a failed sidecar must not leave the .bin behind: {entries:?}"
                    );
                    assert_eq!(
                        entries
                            .iter()
                            .filter(|name| name.ends_with(".json"))
                            .count(),
                        3,
                        "the pre-existing sidecars must not be deleted: {entries:?}"
                    );
                    remove_test_dir(&dir);
                    return;
                }
                Ok(_) => {
                    // El reloj se cruzó de segundo y no hubo
                    // colisión: reintentar con otro directorio.
                    remove_test_dir(&dir);
                    continue;
                }
                Err(other) => panic!("unexpected error: {other}"),
            }
        }
        panic!("could not force a sidecar collision in 5 attempts");
    }
}
