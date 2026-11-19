// cli.rs — transporte ADB por adb.exe (platform-tools).
//
// Este es el camino PRINCIPAL de ADB desde este lote: el ADB
// USB propio (adb/mod.rs, nusb) queda como respaldo detrás de
// la misma interfaz (ver transport.rs). Motivo: en el PC de
// Lachi la interfaz ADB está ligada al driver compuesto de
// Samsung y nusb no puede reclamarla ("incompatible driver"),
// mientras que adb.exe funciona porque va por AdbWinApi.dll →
// AdbWinUsbApi.dll → WinUSB. MaKraMc y frp-freedom hacen lo
// mismo: el exploit es AT por serie y todo lo de ADB lo
// delegan a adb.exe.
//
// Detección de adb.exe (en orden): copia embebida extraída
// (embedded.rs) primero; si la extracción falla, platform-tools
// instalado (PATH, ANDROID_HOME / ANDROID_SDK_ROOT,
// %USERPROFILE%\platform-tools, junto al .exe). Si no hay
// ninguno, error claro (el llamador pasa al respaldo USB).
//
// Cada llamada es un proceso adb.exe corto (sin servidor
// persistente propio: `adb devices` levanta el servidor solo
// si hace falta). Las salidas se parsean de forma defensiva:
// un equipo `unauthorized` u `offline` se informa, nunca se
// trata como conectado.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

use crate::adb::transport::AdbShell;
use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;

/// De dónde salió el adb.exe que se está usando (para el
/// registro: el usuario ve qué camino funcionó).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdbSource {
    /// Copia embebida extraída a la caché (embedded.rs).
    Embedded,
    /// platform-tools instalado en el PC.
    Installed,
}

impl AdbSource {
    pub fn label(self) -> &'static str {
        match self {
            AdbSource::Embedded => "embebido",
            AdbSource::Installed => "instalado",
        }
    }
}

/// Un adb.exe (y su fastboot, si está en la misma carpeta)
/// localizado y listo para usar.
#[derive(Clone, Debug)]
pub struct AdbLocation {
    /// Ruta al adb.exe (o "adb" si se resuelve por PATH).
    pub adb: PathBuf,
    /// fastboot.exe en la misma carpeta, si existe.
    pub fastboot: Option<PathBuf>,
    /// De dónde salió.
    pub source: AdbSource,
}

/// Nombre del ejecutable adb según la plataforma.
fn adb_exe_name() -> &'static str {
    if cfg!(windows) {
        "adb.exe"
    } else {
        "adb"
    }
}

fn fastboot_exe_name() -> &'static str {
    if cfg!(windows) {
        "fastboot.exe"
    } else {
        "fastboot"
    }
}

/// Localiza adb.exe: copia embebida primero, instalación
/// existente después. None si no hay ninguna de las dos.
/// La copia embebida siempre lleva nombres Windows (adb.exe),
/// también en Linux: es la que se empaqueta en el binario.
pub fn find_adb() -> Option<AdbLocation> {
    if let Ok(dir) = crate::adb::embedded::ensure_extracted() {
        let adb = dir.join("adb.exe");
        if adb.is_file() {
            let fastboot = dir.join("fastboot.exe");
            return Some(AdbLocation {
                adb,
                fastboot: fastboot.is_file().then_some(fastboot),
                source: AdbSource::Embedded,
            });
        }
    }
    find_installed_adb()
}

/// Busca platform-tools instalado: PATH, ANDROID_HOME /
// ANDROID_SDK_ROOT, %USERPROFILE%\platform-tools y junto al
/// .exe. No toca la copia embebida (eso lo hace find_adb).
/// Público para el módulo de test, que compara el adb.exe
/// embebido con el instalado por separado.
pub fn find_installed_adb() -> Option<AdbLocation> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(path) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for dir in path.split(sep) {
            if !dir.is_empty() {
                candidates.push(PathBuf::from(dir).join(adb_exe_name()));
            }
        }
    }
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(sdk) = std::env::var(var) {
            candidates.push(
                PathBuf::from(sdk)
                    .join("platform-tools")
                    .join(adb_exe_name()),
            );
        }
    }
    if cfg!(windows) {
        if let Ok(home) = std::env::var("USERPROFILE") {
            candidates.push(
                PathBuf::from(home)
                    .join("platform-tools")
                    .join(adb_exe_name()),
            );
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join(adb_exe_name()));
        }
    }
    for adb in candidates {
        if adb.is_file() {
            let fastboot = adb
                .parent()
                .map(|dir| dir.join(fastboot_exe_name()))
                .filter(|path| path.is_file());
            return Some(AdbLocation {
                adb,
                fastboot,
                source: AdbSource::Installed,
            });
        }
    }
    // Último recurso: "adb" por PATH sin ruta completa (el
    // propio Command lo resuelve). Solo si `adb version`
    // responde: así no se devuelve un nombre que no existe.
    if Command::new(adb_exe_name())
        .arg("version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
    {
        return Some(AdbLocation {
            adb: PathBuf::from(adb_exe_name()),
            fastboot: None,
            source: AdbSource::Installed,
        });
    }
    None
}

/// Estado de un equipo en `adb devices`. Solo `Device` es un
/// equipo conectado y usable; los demás se informan, nunca se
/// tratan como conectados.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliDeviceState {
    /// device: conectado y autorizado.
    Device,
    /// unauthorized: falta tocar Allow en el teléfono.
    Unauthorized,
    /// offline: visible pero sin responder.
    Offline,
    /// Otro estado que adb reporte (sideload, recovery...).
    Other(String),
}

impl CliDeviceState {
    /// ¿Se puede trabajar con este equipo?
    pub fn is_connected(&self) -> bool {
        matches!(self, CliDeviceState::Device)
    }

    pub fn label(&self) -> &str {
        match self {
            CliDeviceState::Device => "device",
            CliDeviceState::Unauthorized => "unauthorized",
            CliDeviceState::Offline => "offline",
            CliDeviceState::Other(state) => state,
        }
    }
}

/// Un equipo listado por `adb devices`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliDevice {
    pub serial: String,
    pub state: CliDeviceState,
}

/// Parseo defensivo de la salida de `adb devices`:
///
/// ```text
/// List of devices attached
/// R28M326Z4AB	device
/// emulator-5554	offline
/// ```
///
/// Se salta la cabecera, se ignoran las líneas vacías y las
/// que no traen serie + estado, y los estados desconocidos
/// quedan como Other. Nunca se inventa un equipo.
pub fn parse_devices_output(text: &str) -> Vec<CliDevice> {
    let mut devices = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("List of devices") {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        // La cabecera de daemon ("* daemon not running...") va
        // por stderr y no llega aquí; si llegara, no tiene dos
        // campos útiles y se ignora igual.
        if serial.starts_with('*') {
            continue;
        }
        devices.push(CliDevice {
            serial: serial.to_string(),
            state: match state {
                "device" => CliDeviceState::Device,
                "unauthorized" => CliDeviceState::Unauthorized,
                "offline" => CliDeviceState::Offline,
                other => CliDeviceState::Other(other.to_string()),
            },
        });
    }
    devices
}

/// `adb devices` con el adb localizado. Devuelve la lista
/// (vacía si no hay nada conectado). El servidor se levanta
/// solo si hace falta.
pub fn devices(adb: &Path) -> Result<Vec<CliDevice>, ChannelError> {
    let output = run(adb, &["devices"], Duration::from_secs(30))?;
    Ok(parse_devices_output(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// `adb reboot` con el adb localizado.
pub fn reboot(adb: &Path, serial: &str, mode: AdbRebootMode) -> Result<(), ChannelError> {
    // `adb reboot` sin argumento reinicia al sistema; con
    // argumento, al modo pedido (bootloader, recovery,
    // download, sideload, fastboot). El reinicio corta la
    // conexión ADB: es el efecto buscado, no un fallo.
    let mut args: Vec<&str> = vec!["-s", serial, "reboot"];
    if let Some(arg) = mode.arg() {
        args.push(arg);
    }
    run(adb, &args, Duration::from_secs(60))?;
    Ok(())
}

/// Destino de `adb reboot <modo>`: el argumento que se le
/// pasa a adb (None = reinicio normal al sistema).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdbRebootMode {
    System,
    Bootloader,
    Recovery,
    Download,
    Sideload,
    Fastboot,
}

impl AdbRebootMode {
    /// Todos los modos, en el orden de los botones del panel.
    pub const ALL: [AdbRebootMode; 6] = [
        AdbRebootMode::System,
        AdbRebootMode::Bootloader,
        AdbRebootMode::Recovery,
        AdbRebootMode::Download,
        AdbRebootMode::Sideload,
        AdbRebootMode::Fastboot,
    ];

    /// Etiqueta del botón (y del menú de consola).
    pub fn label(self) -> &'static str {
        match self {
            AdbRebootMode::System => "System",
            AdbRebootMode::Bootloader => "Bootloader",
            AdbRebootMode::Recovery => "Recovery",
            AdbRebootMode::Download => "Download",
            AdbRebootMode::Sideload => "Sideload",
            AdbRebootMode::Fastboot => "Fastboot",
        }
    }

    /// Argumento de `adb reboot` (None = sin argumento: al
    /// sistema). Los nombres son los que acepta adb: en
    /// Samsung, `download` entra en Download/Odin y
    /// `fastboot` entra en fastbootd.
    pub fn arg(self) -> Option<&'static str> {
        match self {
            AdbRebootMode::System => None,
            AdbRebootMode::Bootloader => Some("bootloader"),
            AdbRebootMode::Recovery => Some("recovery"),
            AdbRebootMode::Download => Some("download"),
            AdbRebootMode::Sideload => Some("sideload"),
            AdbRebootMode::Fastboot => Some("fastboot"),
        }
    }
}

/// `adb -s <serial> shell <command>`: la salida estándar del
/// comando. Un código de salida distinto de cero es Err con
/// el stderr recortado (los comandos de settings no imprimen
/// nada al ir bien: salida vacía es éxito).
pub fn shell(adb: &Path, serial: &str, command: &str) -> Result<String, ChannelError> {
    let output = run(
        adb,
        &["-s", serial, "shell", command],
        Duration::from_secs(60),
    )?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `adb shell <command>` sin -s (un solo equipo conectado;
/// adb se queja si hay más de uno).
pub fn shell_any(adb: &Path, command: &str) -> Result<String, ChannelError> {
    let output = run(adb, &["shell", command], Duration::from_secs(60))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `adb -s <serial> shell getprop <key>`: el valor, None si
/// viene vacío (la propiedad no existe o no se puede leer).
pub fn getprop(
    adb: &Path,
    serial: &str,
    key: &str,
) -> Result<Option<String>, ChannelError> {
    let output = shell(adb, serial, &format!("getprop {key}"))?;
    let value = output.trim().to_string();
    Ok(if value.is_empty() {
        None
    } else {
        Some(value)
    })
}

/// `adb kill-server`: corta el servidor (libera la interfaz
/// ADB si la tenía retenida).
pub fn kill_server(adb: &Path) -> Result<(), ChannelError> {
    run(adb, &["kill-server"], Duration::from_secs(30))?;
    Ok(())
}

/// `adb start-server`: levanta el servidor (si ya corría, no
/// hace nada).
pub fn start_server(adb: &Path) -> Result<(), ChannelError> {
    run(adb, &["start-server"], Duration::from_secs(30))?;
    Ok(())
}

/// `adb -s <serial> push <local> <remote>`.
pub fn push(
    adb: &Path,
    serial: &str,
    local: &Path,
    remote: &str,
) -> Result<(), ChannelError> {
    run(
        adb,
        &[
            "-s",
            serial,
            "push",
            &local.to_string_lossy(),
            remote,
        ],
        Duration::from_secs(300),
    )?;
    Ok(())
}

/// `adb -s <serial> pull <remote> <local>`.
pub fn pull(
    adb: &Path,
    serial: &str,
    remote: &str,
    local: &Path,
) -> Result<(), ChannelError> {
    run(
        adb,
        &[
            "-s",
            serial,
            "pull",
            remote,
            &local.to_string_lossy(),
        ],
        Duration::from_secs(300),
    )?;
    Ok(())
}

/// Parseo defensivo de `fastboot devices`: líneas
/// `<serial>\tfastboot`. Se ignora lo que no cumpla eso.
pub fn parse_fastboot_devices(text: &str) -> Vec<String> {
    let mut serials = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        if let (Some(serial), Some(mode)) = (parts.next(), parts.next()) {
            if mode == "fastboot" {
                serials.push(serial.to_string());
            }
        }
    }
    serials
}

/// `fastboot devices` con el fastboot localizado.
pub fn fastboot_devices(fastboot: &Path) -> Result<Vec<String>, ChannelError> {
    let output = run(fastboot, &["devices"], Duration::from_secs(30))?;
    Ok(parse_fastboot_devices(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// Shell por adb.exe para una serie concreta: el lado CLI del
/// trait AdbShell (ver transport.rs). Sin autenticación RSA
/// propia: la autorización es la del servidor adb (el Allow
/// del teléfono lo gestiona él).
#[derive(Clone, Debug)]
pub struct CliShell {
    adb: PathBuf,
    serial: String,
}

impl CliShell {
    pub fn new(adb: PathBuf, serial: String) -> Self {
        Self { adb, serial }
    }

    /// Serie del equipo al que habla esta shell.
    pub fn serial(&self) -> &str {
        &self.serial
    }
}

impl AdbShell for CliShell {
    fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
        shell(&self.adb, &self.serial, command)
    }
}

/// Ejecuta un adb.exe corto con timeout y cancelación: si el
/// usuario pulsa Stop (ver core/cancel.rs) o se agota el
/// tiempo, se mata el proceso hijo y devuelve Err. En Windows
/// el hijo no abre ventana de consola (CREATE_NO_WINDOW).
/// Un código de salida distinto de cero es Err con el stderr.
/// La salida se lee en hilos aparte mientras el hijo corre:
/// sin eso, una salida mayor que el buffer del pipe (64 KiB)
/// bloquearía al hijo y el timeout no llegaría nunca.
fn run(adb: &Path, args: &[&str], timeout: Duration) -> Result<Output, ChannelError> {
    let mut command = Command::new(adb);
    command.args(args);
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: el adb.exe no parpadea una consola
        // al lanzarse desde la GUI.
        command.creation_flags(0x0800_0000);
    }
    let mut child: Child = command
        .spawn()
        .map_err(|error| ChannelError::Usb(format!("no se pudo lanzar {}: {error}", adb.display())))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout {
            use std::io::Read;
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr {
            use std::io::Read;
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if cancel_requested() {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(ChannelError::Protocol("stopped by user".to_string()));
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(ChannelError::Protocol(format!(
                        "adb {} no respondió en {} s",
                        args.join(" "),
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(ChannelError::Usb(format!(
                    "esperar a {}: {error}",
                    adb.display()
                )));
            }
        }
    };
    // El bucle solo sale con Some (los demás caminos hacen
    // return): el else es defensa, nunca pánico.
    let Some(status) = status else {
        let _ = out_thread.join();
        let _ = err_thread.join();
        return Err(ChannelError::Protocol(format!(
            "adb {} terminó sin código de salida",
            args.join(" ")
        )));
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    let output = Output {
        status,
        stdout,
        stderr,
    };
    if status.success() {
        return Ok(output);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(ChannelError::Usb(format!(
        "adb {} terminó con {status}{}",
        args.join(" "),
        if stderr.is_empty() {
            String::new()
        } else {
            format!(": {stderr}")
        }
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_devices_typical() {
        let text = "List of devices attached\nR28M326Z4AB\tdevice\n";
        let devices = parse_devices_output(text);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].serial, "R28M326Z4AB");
        assert!(devices[0].state.is_connected());
    }

    #[test]
    fn parse_devices_states_are_not_connected() {
        let text = "List of devices attached\n\
                    ABC123\tunauthorized\n\
                    DEF456\toffline\n\
                    GHI789\tsideload\n";
        let devices = parse_devices_output(text);
        assert_eq!(devices.len(), 3);
        assert!(!devices[0].state.is_connected());
        assert_eq!(devices[0].state, CliDeviceState::Unauthorized);
        assert!(!devices[1].state.is_connected());
        assert_eq!(devices[1].state, CliDeviceState::Offline);
        assert!(!devices[2].state.is_connected());
        assert_eq!(
            devices[2].state,
            CliDeviceState::Other("sideload".to_string())
        );
    }

    #[test]
    fn parse_devices_ignores_header_empty_and_daemon_lines() {
        let text = "List of devices attached\n\n* daemon not running; starting now at tcp:5037 *\nR28M326Z4AB device\nMALFORMED\n";
        let devices = parse_devices_output(text);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].serial, "R28M326Z4AB");
    }

    #[test]
    fn parse_devices_empty() {
        assert!(parse_devices_output("List of devices attached\n").is_empty());
        assert!(parse_devices_output("").is_empty());
    }

    #[test]
    fn parse_fastboot_devices_typical() {
        let text = "R58MB4D497M\tfastboot\nXYZ\tother\n";
        assert_eq!(
            parse_fastboot_devices(text),
            vec!["R58MB4D497M".to_string()]
        );
    }

    #[test]
    fn reboot_modes_have_unique_labels() {
        use std::collections::HashSet;
        let labels: HashSet<&str> = AdbRebootMode::ALL
            .iter()
            .map(|mode| mode.label())
            .collect();
        assert_eq!(labels.len(), AdbRebootMode::ALL.len());
        assert_eq!(AdbRebootMode::ALL.len(), 6);
    }

    #[test]
    fn reboot_mode_args_match_adb() {
        // Solo System va sin argumento; los demás llevan el
        // nombre que acepta `adb reboot <modo>`.
        assert_eq!(AdbRebootMode::System.arg(), None);
        assert_eq!(AdbRebootMode::Bootloader.arg(), Some("bootloader"));
        assert_eq!(AdbRebootMode::Recovery.arg(), Some("recovery"));
        assert_eq!(AdbRebootMode::Download.arg(), Some("download"));
        assert_eq!(AdbRebootMode::Sideload.arg(), Some("sideload"));
        assert_eq!(AdbRebootMode::Fastboot.arg(), Some("fastboot"));
    }

    #[test]
    fn find_adb_returns_embedded_here() {
        // En esta máquina la copia embebida se extrae a la
        // caché: find_adb la encuentra y es la primera opción.
        let location = find_adb().expect("la copia embebida debe existir");
        assert_eq!(location.source, AdbSource::Embedded);
        assert!(location.adb.is_file());
    }
}
