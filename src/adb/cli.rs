// cli.rs — operaciones ADB/Fastboot mediante platform-tools.
//
// Detección de adb.exe (en orden): carpeta platform-tools
// del zip (assets.rs) primero; si falta o no coincide,
// platform-tools instalado (PATH, ANDROID_HOME /
// ANDROID_SDK_ROOT, %USERPROFILE%\platform-tools, junto al
// .exe). Si no hay ninguno, error claro.
//
// Cada llamada es un proceso adb.exe corto (sin servidor
// persistente propio: `adb devices` levanta el servidor solo
// si hace falta). Las salidas se parsean de forma defensiva:
// un equipo `unauthorized` u `offline` se informa, nunca se
// trata como conectado.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::adb::transport::AdbShell;
use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;

/// Interruptor global de ADB: con ADB apagado, ningún
/// adb.exe se lanza en el programa. Fastboot usa una puerta
/// independiente; los caminos USB directos tampoco dependen de adb.exe.
/// El valor vive en aleja-settings.json y lo pone la GUI al arrancar.
static ADB_ENABLED: AtomicBool = AtomicBool::new(true);

/// Activa o desactiva la ejecución de `adb.exe` en toda la app.
pub fn set_adb_enabled(enabled: bool) {
    ADB_ENABLED.store(enabled, Ordering::SeqCst);
}

/// Indica si las operaciones que lanzan `adb.exe` están activadas.
pub fn adb_enabled() -> bool {
    ADB_ENABLED.load(Ordering::SeqCst)
}

/// Candado para los tests que tocan el flag global de ADB:
/// los tests corren en paralelo y el flag es global, así
/// que los tests que lo cambian deben serializarse con él.
#[cfg(test)]
pub(crate) static ADB_FLAG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// De dónde salió el adb.exe que se está usando (para el
/// registro: el usuario ve qué camino funcionó).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdbSource {
    /// Copia incluida en el zip (platform-tools/ junto al
    /// .exe, o assets/platform-tools/ del repo).
    Bundled,
    /// platform-tools instalado en el PC.
    Installed,
}

impl AdbSource {
    pub fn label(self) -> &'static str {
        match self {
            AdbSource::Bundled => "incluido",
            AdbSource::Installed => "instalado",
        }
    }
}

/// Un `adb.exe` localizado y listo para usar.
#[derive(Clone, Debug)]
pub struct AdbLocation {
    /// Ruta al adb.exe (o "adb" si se resuelve por PATH).
    pub adb: PathBuf,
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

/// Localiza adb.exe: carpeta platform-tools del zip primero
/// (con los 4 ficheros verificados, DLLs incluidas, porque
/// adb.exe no arranca sin ellas), instalación existente
/// después. None si no hay ninguna de las dos.
pub fn find_adb() -> Option<AdbLocation> {
    if let Ok(dir) = crate::adb::assets::bundled_dir() {
        let adb = dir.join("adb.exe");
        if adb.is_file() {
            return Some(AdbLocation {
                adb,
                source: AdbSource::Bundled,
            });
        }
    }
    find_installed_adb()
}

/// Localiza `fastboot.exe` incluido en el zip o una
/// instalación existente.
pub fn find_fastboot() -> Option<PathBuf> {
    if let Ok(fastboot) = crate::adb::assets::tool_path("fastboot.exe") {
        if fastboot.is_file() {
            return Some(fastboot);
        }
    }
    find_installed_tool(fastboot_exe_name())
}

/// Busca platform-tools instalado: PATH, ANDROID_HOME /
/// ANDROID_SDK_ROOT, %USERPROFILE%\platform-tools y junto al
/// .exe. No toca la carpeta del zip (eso lo hace find_adb).
/// Público para elegir explícitamente una instalación de adb.
pub fn find_installed_adb() -> Option<AdbLocation> {
    let adb = find_installed_tool(adb_exe_name())?;
    Some(AdbLocation {
        adb,
        source: AdbSource::Installed,
    })
}

fn find_installed_tool(executable: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(path) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for dir in path.split(sep) {
            if !dir.is_empty() {
                candidates.push(PathBuf::from(dir).join(executable));
            }
        }
    }
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(sdk) = std::env::var(var) {
            candidates.push(PathBuf::from(sdk).join("platform-tools").join(executable));
        }
    }
    if cfg!(windows) {
        if let Ok(home) = std::env::var("USERPROFILE") {
            candidates.push(PathBuf::from(home).join("platform-tools").join(executable));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join(executable));
        }
    }
    for path in candidates {
        if path.is_file() {
            return Some(path);
        }
    }
    // Último recurso: ejecutar por PATH solo si `version`
    // responde, para no devolver un nombre que no existe.
    if Command::new(executable)
        .arg("version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
    {
        return Some(PathBuf::from(executable));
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

// Estado del equipo en la CLI de ADB: consultas que se conservan para la consola/GUI.
#[allow(dead_code)]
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

    /// ¿Lo recupera `adb reconnect offline`? Los offline sí, y
    /// los connecting también (descubrimiento de Lachi,
    /// 2026-12-10: un equipo en `connecting` volvió a `device`
    /// con `adb reconnect offline`, sin kill-server).
    pub fn is_reconnectable(&self) -> bool {
        match self {
            CliDeviceState::Offline => true,
            CliDeviceState::Other(state) => state == "connecting",
            _ => false,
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

/// Error al elegir el equipo ADB: sin pista y con más de un
/// equipo autorizado, no se elige ninguno en silencio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePickError {
    /// Ningún equipo autorizado (o la serie pedida no está entre ellos).
    NotFound,
    /// Más de un equipo autorizado y sin serie explícita.
    Ambiguous { count: usize },
}

impl std::fmt::Display for DevicePickError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DevicePickError::NotFound => write!(f, "no authorized ADB device found"),
            DevicePickError::Ambiguous { count } => write!(
                f,
                "{count} authorized ADB devices and no serial given: select one"
            ),
        }
    }
}

impl std::error::Error for DevicePickError {}

/// Elige la serie indicada si está autorizada; sin pista, usa la
/// primera serie autorizada SOLO si hay una: con más de un
/// equipo autorizado y sin serie, error (Ambiguous) en vez de
/// elegir el primero en silencio — un reinicio podría caer en
/// el equipo equivocado. Estados `unauthorized` y `offline` no
/// se consideran utilizables.
pub fn pick_device_serial(
    devices: &[CliDevice],
    serial_hint: &str,
) -> Result<String, DevicePickError> {
    if !serial_hint.is_empty() {
        return devices
            .iter()
            .find(|device| device.serial == serial_hint && device.state == CliDeviceState::Device)
            .map(|device| device.serial.clone())
            .ok_or(DevicePickError::NotFound);
    }
    let authorized: Vec<&CliDevice> = devices
        .iter()
        .filter(|device| device.state == CliDeviceState::Device)
        .collect();
    match authorized.len() {
        0 => Err(DevicePickError::NotFound),
        1 => Ok(authorized[0].serial.clone()),
        count => Err(DevicePickError::Ambiguous { count }),
    }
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

/// `adb reboot` con el adb localizado. Sin serie no se manda
/// nada: un reinicio sin equipo elegido no debe caer en otro
/// equipo (ver `pick_device_serial`).
pub fn reboot(adb: &Path, serial: &str, mode: AdbRebootMode) -> Result<(), ChannelError> {
    if serial.is_empty() {
        return Err(ChannelError::NotFound(
            "reboot sin serie: selecciona el equipo antes de reiniciar".to_string(),
        ));
    }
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
    PowerOff,
}

impl AdbRebootMode {
    /// Todos los modos, en el orden de los botones del panel.
    pub const ALL: [AdbRebootMode; 5] = [
        AdbRebootMode::System,
        AdbRebootMode::Download,
        AdbRebootMode::Recovery,
        AdbRebootMode::Bootloader,
        AdbRebootMode::PowerOff,
    ];

    /// Etiqueta del botón (y del menú de consola).
    pub fn label(self) -> &'static str {
        match self {
            AdbRebootMode::System => "System",
            AdbRebootMode::Download => "Download Mode",
            AdbRebootMode::Bootloader => "Bootloader",
            AdbRebootMode::Recovery => "Recovery",
            AdbRebootMode::PowerOff => "Power off",
        }
    }

    /// Argumento de `adb reboot` (None = sin argumento: al
    /// sistema). `-p` apaga el dispositivo.
    pub fn arg(self) -> Option<&'static str> {
        match self {
            AdbRebootMode::System => None,
            AdbRebootMode::Bootloader => Some("bootloader"),
            AdbRebootMode::Recovery => Some("recovery"),
            AdbRebootMode::Download => Some("download"),
            AdbRebootMode::PowerOff => Some("-p"),
        }
    }
}

/// `adb -s <serial> shell <command>`: la salida estándar del
/// comando. Un código de salida distinto de cero es Err con
/// el stderr recortado (los comandos de settings no imprimen
/// nada al ir bien: salida vacía es éxito).
pub fn shell(adb: &Path, serial: &str, command: &str) -> Result<String, ChannelError> {
    shell_with_timeout(adb, serial, command, Duration::from_secs(60))
}

/// `adb -s <serial> shell <command>` con límite de tiempo explícito.
pub fn shell_with_timeout(
    adb: &Path,
    serial: &str,
    command: &str,
    timeout: Duration,
) -> Result<String, ChannelError> {
    let output = run(adb, &["-s", serial, "shell", command], timeout)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `adb -s <serial> shell getprop <key>`: el valor, None si
/// viene vacío (la propiedad no existe o no se puede leer).
// Lectura de propiedades por ADB: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn getprop(adb: &Path, serial: &str, key: &str) -> Result<Option<String>, ChannelError> {
    let output = shell(adb, serial, &format!("getprop {key}"))?;
    let value = output.trim().to_string();
    Ok(if value.is_empty() { None } else { Some(value) })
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

/// `adb reconnect offline`: pide al servidor que reconecte los
/// equipos en estado offline (también los unauthorized), y los
/// que aparecen como `connecting`, sin reiniciar el servidor.
/// Más ligero que kill-server + start-server; el primer intento
/// cuando un equipo aparece como offline o connecting en
/// `adb devices` (descubrimiento de Lachi, 2026-12-02 para
/// offline y 2026-12-10 para connecting).
/// `adb reconnect offline`: reintenta la conexión con los
/// equipos en estado offline (o connecting: `adb reconnect
/// connecting` no existe, la sintaxis es `adb reconnect
/// [device|offline]`).
///
/// Con `serial_hint` no vacío, el reconnect va dirigido con
/// `-s <serial>` a ese equipo y solo a ese: sin -s, el
/// comando toca TODOS los equipos offline conectados, y si
/// otro equipo se conecta a mitad de una operación, el
/// reconnect lo alcanza también (con dos equipos, `adb`
/// sin -s no sabe hacia dónde va el comando). Con la pista
/// vacía se conserva el comportamiento global de antes (el
/// que llama no sabía a qué equipo iba dirigido).
pub fn reconnect_offline(adb: &Path, serial_hint: &str) -> Result<(), ChannelError> {
    if serial_hint.is_empty() {
        run(adb, &["reconnect", "offline"], Duration::from_secs(30))?;
    } else {
        run(
            adb,
            &["-s", serial_hint, "reconnect", "offline"],
            Duration::from_secs(30),
        )?;
    }
    Ok(())
}

/// ¿Lista `adb devices` algún equipo en estado offline?
pub fn has_offline_device(devices: &[CliDevice]) -> bool {
    devices
        .iter()
        .any(|device| device.state == CliDeviceState::Offline)
}

/// ¿Lista `adb devices` algún equipo recuperable con
/// `adb reconnect offline` (offline o connecting)?
pub fn has_reconnectable_device(devices: &[CliDevice]) -> bool {
    devices.iter().any(|device| device.state.is_reconnectable())
}

/// `adb -s <serial> push <local> <remote>`.
pub fn push(adb: &Path, serial: &str, local: &Path, remote: &str) -> Result<(), ChannelError> {
    run(
        adb,
        &["-s", serial, "push", &local.to_string_lossy(), remote],
        Duration::from_secs(300),
    )?;
    Ok(())
}

/// `adb -s <serial> pull <remote> <local>`.
// `adb pull`: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn pull(adb: &Path, serial: &str, remote: &str, local: &Path) -> Result<(), ChannelError> {
    run(
        adb,
        &["-s", serial, "pull", remote, &local.to_string_lossy()],
        Duration::from_secs(300),
    )?;
    Ok(())
}

/// ¿La salida de `adb install` trae "Success"? La salida
/// típica es "Performing Streamed Install" y luego una línea
/// con "Success" sola. Se compara la línea completa (sin
/// espacios) para no confundirla con otras palabras.
pub fn install_output_is_success(text: &str) -> bool {
    text.lines().any(|line| line.trim() == "Success")
}

/// Motivo de fallo de `adb install`: la primera línea que
/// empieza por "Failure" (por ejemplo
/// "Failure [INSTALL_FAILED_ALREADY_EXISTS]").
pub fn install_failure_reason(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| line.starts_with("Failure"))
        .map(str::to_string)
}

/// Comprueba la salida de un install: cualquier línea
/// "Failure [...]" manda sobre "Success" (una salida mixta
/// no es un éxito: si un split falló, la sesión no se
/// aplicó entera). Sin Failure: Success → Ok; si no, Err
/// con la salida recortada.
fn check_install_output(text: &str) -> Result<(), ChannelError> {
    if let Some(reason) = install_failure_reason(text) {
        return Err(ChannelError::Protocol(reason));
    }
    if install_output_is_success(text) {
        return Ok(());
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        Err(ChannelError::Protocol(
            "adb install no devolvió Success ni motivo".to_string(),
        ))
    } else {
        Err(ChannelError::Protocol(format!(
            "adb install no devolvió Success: {trimmed}"
        )))
    }
}

/// `adb -s <serial> install [-r] <apk>`.
/// Serie vacía → error. Timeout de 300 s: un APK grande
/// tarda en subirse e instalarse.
pub fn install(adb: &Path, serial: &str, apk: &Path, reinstall: bool) -> Result<(), ChannelError> {
    if serial.is_empty() {
        return Err(ChannelError::NotFound(
            "install sin serie: selecciona el equipo antes de instalar".to_string(),
        ));
    }
    let apk_arg = apk.to_string_lossy().into_owned();
    let mut args: Vec<&str> = vec!["-s", serial, "install"];
    if reinstall {
        args.push("-r");
    }
    args.push(&apk_arg);
    let output = run(adb, &args, Duration::from_secs(300))?;
    check_install_output(&program_output(&output))
}

/// `adb -s <serial> install-multiple -r <apk...>`.
/// Serie vacía o lista vacía → error. Timeout de 600 s: son
/// varios APK (base + splits de un XAPK).
pub fn install_multiple(adb: &Path, serial: &str, apks: &[&Path]) -> Result<(), ChannelError> {
    if serial.is_empty() {
        return Err(ChannelError::NotFound(
            "install-multiple sin serie: selecciona el equipo antes de instalar".to_string(),
        ));
    }
    if apks.is_empty() {
        return Err(ChannelError::Protocol(
            "install-multiple sin APK".to_string(),
        ));
    }
    let owned: Vec<String> = apks
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let mut args: Vec<&str> = vec!["-s", serial, "install-multiple", "-r"];
    args.extend(owned.iter().map(String::as_str));
    let output = run(adb, &args, Duration::from_secs(600))?;
    check_install_output(&program_output(&output))
}

/// `adb -s <serial> uninstall [-k] <package>`.
/// Serie vacía o paquete vacío → error. Timeout de 120 s.
/// La salida es "Success" o "Failure [...]" (el mismo
/// formato que `adb install`: un Failure manda sobre un
/// Success, y sin ninguno de los dos es error con la salida
/// recortada).
pub fn uninstall(
    adb: &Path,
    serial: &str,
    package: &str,
    keep_data: bool,
) -> Result<(), ChannelError> {
    if serial.is_empty() {
        return Err(ChannelError::NotFound(
            "uninstall sin serie: selecciona el equipo antes de desinstalar".to_string(),
        ));
    }
    if !crate::adb::device_apps::is_valid_package_name(package) {
        return Err(ChannelError::Protocol(format!(
            "nombre de paquete no válido: {package}"
        )));
    }
    let mut args: Vec<&str> = vec!["-s", serial, "uninstall"];
    if keep_data {
        args.push("-k");
    }
    args.push(package);
    let output = run(adb, &args, Duration::from_secs(120))?;
    check_uninstall_output(&program_output(&output))
}

/// Comprueba la salida de un uninstall: cualquier línea
/// "Failure [...]" manda sobre "Success" (igual que en
/// install). Sin Failure: Success → Ok; si no, Err con la
/// salida recortada.
fn check_uninstall_output(text: &str) -> Result<(), ChannelError> {
    if let Some(reason) = install_failure_reason(text) {
        return Err(ChannelError::Protocol(reason));
    }
    if install_output_is_success(text) {
        return Ok(());
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        Err(ChannelError::Protocol(
            "adb uninstall no devolvió Success ni motivo".to_string(),
        ))
    } else {
        Err(ChannelError::Protocol(format!(
            "adb uninstall no devolvió Success: {trimmed}"
        )))
    }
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
    let output = run_program(fastboot, &["devices"], Duration::from_secs(30), "fastboot")?;
    Ok(parse_fastboot_devices(&program_output(&output)))
}

/// Lee una variable mediante `fastboot getvar <name>`.
pub fn fastboot_getvar(fastboot: &Path, serial: &str, name: &str) -> Result<String, ChannelError> {
    if name.trim().is_empty() {
        return Err(ChannelError::Protocol(
            "fastboot getvar name must not be empty".to_string(),
        ));
    }
    let output = run_program(
        fastboot,
        &["-s", serial, "getvar", name],
        Duration::from_secs(30),
        "fastboot",
    )?;
    let text = program_output(&output);
    parse_fastboot_getvar_output(&text, name).ok_or_else(|| {
        ChannelError::Protocol(format!(
            "fastboot getvar {name} did not return a value: {}",
            text.trim()
        ))
    })
}

/// Destino de `fastboot reboot` o un comando OEM equivalente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FastbootRebootMode {
    System,
    Bootloader,
    Recovery,
    Edl,
    PowerOff,
}

impl FastbootRebootMode {
    /// Todos los destinos que expone el panel Fastboot.
    pub const ALL: [FastbootRebootMode; 5] = [
        FastbootRebootMode::System,
        FastbootRebootMode::Bootloader,
        FastbootRebootMode::Recovery,
        FastbootRebootMode::Edl,
        FastbootRebootMode::PowerOff,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FastbootRebootMode::System => "System",
            FastbootRebootMode::Bootloader => "Bootloader",
            FastbootRebootMode::Recovery => "Recovery",
            FastbootRebootMode::Edl => "EDL (unlocked)",
            FastbootRebootMode::PowerOff => "Power off",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            FastbootRebootMode::System => &["reboot"],
            FastbootRebootMode::Bootloader => &["reboot-bootloader"],
            FastbootRebootMode::Recovery => &["reboot", "recovery"],
            FastbootRebootMode::Edl => &["oem", "edl"],
            // `oem poweroff` NO es estándar: el comando del
            // protocolo fastboot es `powerdown`
            // (fastboot_protocol.txt), pero el cliente
            // fastboot de platform-tools no lo expone como
            // subcomando (verificado en el binario actual:
            // ni --help ni sus cadenas mencionan powerdown),
            // así que `oem poweroff` es lo único que se puede
            // mandar por el CLI. Funciona en ABOOT de
            // Qualcomm y en otros bootloaders que lo
            // implementan; los demás lo rechazan con FAIL y
            // eso llega como error, nunca como éxito
            // silencioso.
            FastbootRebootMode::PowerOff => &["oem", "poweroff"],
        }
    }
}

/// Ejecuta el destino de reinicio Fastboot seleccionado.
pub fn fastboot_reboot(
    fastboot: &Path,
    serial: &str,
    mode: FastbootRebootMode,
) -> Result<(), ChannelError> {
    if mode == FastbootRebootMode::Edl {
        return fastboot_oem_edl(fastboot, serial);
    }
    let mut args = vec!["-s", serial];
    args.extend_from_slice(mode.args());
    run_program(fastboot, &args, Duration::from_secs(60), "fastboot")?;
    Ok(())
}

/// Lee las líneas INFO de `fastboot oem device-info`.
pub fn fastboot_oem_device_info(
    fastboot: &Path,
    serial: &str,
) -> Result<Vec<String>, ChannelError> {
    let output = run_program(
        fastboot,
        &["-s", serial, "oem", "device-info"],
        Duration::from_secs(30),
        "fastboot",
    )?;
    Ok(program_output(&output)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// Ejecuta la orden ya expuesta `fastboot oem edl`.
pub fn fastboot_oem_edl(fastboot: &Path, serial: &str) -> Result<(), ChannelError> {
    run_program(
        fastboot,
        &["-s", serial, "oem", "edl"],
        Duration::from_secs(60),
        "fastboot",
    )?;
    Ok(())
}

/// Timeouts de flasheo por Fastboot: flashear una imagen
/// grande tarda minutos (una partición super de 2 GB, o un
/// `fastboot update` entero), así que el timeout es largo a
/// propósito. El usuario puede parar con Stop en cualquier
/// momento (run_program lo vigila).
pub const FASTBOOT_FLASH_TIMEOUT: Duration = Duration::from_secs(600);
const FASTBOOT_ERASE_TIMEOUT: Duration = Duration::from_secs(300);
const FASTBOOT_UPDATE_TIMEOUT: Duration = Duration::from_secs(900);
const FASTBOOT_SHORT_TIMEOUT: Duration = Duration::from_secs(60);

/// Revisa la salida de un comando fastboot: fastboot imprime
/// líneas `(bootloader)` y termina en OKAY o FAILED. Un FAILED
/// debe ser error con el texto real, nunca un Ok silencioso:
/// hay versiones de fastboot que salen con código 0 aunque el
/// comando falló, así que el código de salida no basta. El
/// FAILED va en la misma línea de la operación (`Writing
/// 'boot'  FAILED (remote: ...)`), así que se busca como
/// palabra suelta, no al inicio de línea. La ausencia de
/// FAILED es éxito (getvar y reboot no imprimen OKAY, solo
/// `Finished.`).
pub fn parse_fastboot_command_output(text: &str) -> Result<(), ChannelError> {
    for line in text.lines() {
        if line.split_whitespace().any(|word| word == "FAILED") {
            let trimmed = line.trim();
            let mut message = format!("fastboot FAILED: {trimmed}");
            // La salida completa, recortada, para no perder el
            // motivo cuando la línea FAILED es genérica.
            let full = text.trim();
            if !full.is_empty() && full.len() <= 2000 {
                message.push_str("\n--- fastboot output ---\n");
                message.push_str(full);
            }
            // Lección del Motorola kansas (MT6835): un init_boot
            // parcheado con Magisk lo rechaza el bootloader
            // con `Preflash validation failed`; en ese teléfono
            // fallaron el 27.0 y el 31.1, y funcionó KernelSU Next.
            // Otra vía: flashear el vbmeta con la verificación
            // desactivada y luego el init_boot parcheado con
            // Magisk (la guía avisa que puede borrar datos).
            if text.contains("Preflash validation failed") {
                message.push_str("\nPista: en Motorola esto suele ser un init_boot parcheado con Magisk (en el kansas fallan el 27.0 y el 31.1). Re-parchea el init_boot stock con KernelSU Next, o flashea el vbmeta con la verificación desactivada (`fastboot flash vbmeta --disable-verity --disable-verification vbmeta.img`) y luego el init_boot parcheado con Magisk (puede borrar datos).");
            }
            return Err(ChannelError::Usb(message));
        }
    }
    Ok(())
}

/// Valida un nombre de partición fastboot: no vacío y sin
/// espacios (fastboot lo partiría en dos argumentos).
fn validate_partition(partition: &str) -> Result<String, ChannelError> {
    let partition = partition.trim();
    if partition.is_empty() {
        return Err(ChannelError::Protocol(
            "fastboot partition name must not be empty".to_string(),
        ));
    }
    if partition.chars().any(char::is_whitespace) {
        return Err(ChannelError::Protocol(format!(
            "fastboot partition name must not contain spaces: {partition}"
        )));
    }
    Ok(partition.to_string())
}

/// `is-userspace: yes` es la forma estándar de saber que el
/// equipo está en fastbootd (userspace fastboot).
fn is_userspace_fastbootd(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("yes")
}

/// Comparación defensiva del nombre de partición: el flash por
/// fastboot es sensible a mayúsculas, pero la guarda de fastbootd
/// no debe saltarse por un `INIT_BOOT`.
fn is_init_boot_partition(partition: &str) -> bool {
    partition.trim().eq_ignore_ascii_case("init_boot")
}

/// Ruta de fichero como &str para pasársela a fastboot.exe.
/// Comprueba que existe antes de lanzar nada, para fallar
/// pronto con un mensaje claro en vez de con el FAILED del
/// bootloader.
fn validate_file_arg(file: &Path) -> Result<String, ChannelError> {
    if !file.is_file() {
        return Err(ChannelError::Protocol(format!(
            "no existe el fichero: {}",
            file.display()
        )));
    }
    file.to_str().map(str::to_string).ok_or_else(|| {
        ChannelError::Protocol(format!("la ruta no es UTF-8 válido: {}", file.display()))
    })
}

/// Flashea una imagen en una partición: `fastboot -s <serial>
/// flash <partition> <file>`. Con `raw` usa `flash:raw`
/// (escribe la imagen tal cual, sin sparse). Devuelve la
/// salida de fastboot para el log.
///
/// Honestidad: fastboot NO puede leer particiones, así que
/// aquí NO hay respaldo previo posible — el punto de
/// restauración son los propios ficheros del firmware. El
/// llamador (GUI/consola) debe avisar antes de flashear.
///
/// fastbootd: antes de flashear se comprueba con `getvar
/// is-userspace` si el equipo está en fastbootd. Ahí `init_boot`
/// no está expuesta en algunos equipos (Motorola kansas: tamaño
/// 0, el flash falla con `No such file or directory`), así que
/// ese caso se rechaza sin intentarlo; con otra partición el
/// flash sigue pero el aviso queda al inicio de la salida para
/// el log. Si el getvar no responde (bootloader viejo sin esa
/// variable), no se bloquea nada: aviso y se sigue.
pub fn fastboot_flash(
    fastboot: &Path,
    serial: &str,
    partition: &str,
    file: &Path,
    raw: bool,
) -> Result<String, ChannelError> {
    let partition = validate_partition(partition)?;
    let file_arg = validate_file_arg(file)?;
    let is_userspace = fastboot_getvar(fastboot, serial, "is-userspace").ok();
    let in_fastbootd = is_userspace
        .as_deref()
        .map(is_userspace_fastbootd)
        .unwrap_or(false);
    if in_fastbootd && is_init_boot_partition(&partition) {
        return Err(ChannelError::Protocol(
            "el equipo está en fastbootd y ahí `init_boot` no está expuesta en estos equipos (tamaño 0 / 'No such file or directory'): flashea desde el fastboot del bootloader con `fastboot reboot bootloader` y reintenta"
                .to_string(),
        ));
    }
    let command = if raw { "flash:raw" } else { "flash" };
    let output = run_program(
        fastboot,
        &["-s", serial, command, &partition, &file_arg],
        FASTBOOT_FLASH_TIMEOUT,
        "fastboot",
    )?;
    let mut text = program_output(&output);
    parse_fastboot_command_output(&text)?;
    if in_fastbootd {
        text.insert_str(
            0,
            "ATENCIÓN: el equipo está en fastbootd, donde algunas particiones pueden no estar visibles; si el flash falla con 'No such file or directory', reintenta desde el fastboot del bootloader.\n",
        );
    } else if is_userspace.is_none() {
        text.insert_str(
            0,
            "Aviso: no se pudo comprobar si el equipo está en fastbootd (getvar is-userspace sin respuesta).\n",
        );
    }
    Ok(text)
}

/// Borra una partición: `fastboot -s <serial> erase
/// <partition>`. Destructivo y sin respaldo posible por
/// fastboot (ver fastboot_flash): la GUI y la consola piden
/// confirmación antes de llamar aquí.
pub fn fastboot_erase(
    fastboot: &Path,
    serial: &str,
    partition: &str,
) -> Result<String, ChannelError> {
    let partition = validate_partition(partition)?;
    let output = run_program(
        fastboot,
        &["-s", serial, "erase", &partition],
        FASTBOOT_ERASE_TIMEOUT,
        "fastboot",
    )?;
    let text = program_output(&output);
    parse_fastboot_command_output(&text)?;
    Ok(text)
}

/// Cambia el slot activo (A/B): `fastboot -s <serial>
/// set_active <a|b>`. Se acepta también `_a`/`_b` (algunos
/// scripts lo escriben así) y se normaliza.
pub fn fastboot_set_active(
    fastboot: &Path,
    serial: &str,
    slot: &str,
) -> Result<String, ChannelError> {
    let slot = slot.trim().trim_start_matches('_').to_ascii_lowercase();
    if slot != "a" && slot != "b" {
        return Err(ChannelError::Protocol(format!(
            "fastboot set_active slot must be a or b, got: {slot}"
        )));
    }
    let output = run_program(
        fastboot,
        &["-s", serial, "set_active", &slot],
        FASTBOOT_SHORT_TIMEOUT,
        "fastboot",
    )?;
    let text = program_output(&output);
    parse_fastboot_command_output(&text)?;
    Ok(text)
}

/// Comando OEM genérico: `fastboot -s <serial> oem <args...>`
/// (p. ej. `fb_mode_set`, `config unset console`). Lo usan los
/// pasos `oem` de los scripts de flasheo.
pub fn fastboot_oem(
    fastboot: &Path,
    serial: &str,
    args: &[String],
) -> Result<String, ChannelError> {
    if args.is_empty() {
        return Err(ChannelError::Protocol(
            "fastboot oem needs at least one argument".to_string(),
        ));
    }
    let mut argv: Vec<&str> = vec!["-s", serial, "oem"];
    argv.extend(args.iter().map(String::as_str));
    let output = run_program(fastboot, &argv, FASTBOOT_SHORT_TIMEOUT, "fastboot")?;
    let text = program_output(&output);
    parse_fastboot_command_output(&text)?;
    Ok(text)
}

/// Flashea un zip de actualización: `fastboot -s <serial>
/// update <zip>` (el zip lleva android-info.txt y las
/// imágenes; fastboot decide qué particiones toca). No hace
/// falta cwd: el zip se pasa por ruta. Timeout largo: es un
/// flasheo completo.
pub fn fastboot_update(fastboot: &Path, serial: &str, zip: &Path) -> Result<String, ChannelError> {
    let zip_arg = validate_file_arg(zip)?;
    let output = run_program(
        fastboot,
        &["-s", serial, "update", &zip_arg],
        FASTBOOT_UPDATE_TIMEOUT,
        "fastboot",
    )?;
    let text = program_output(&output);
    parse_fastboot_command_output(&text)?;
    Ok(text)
}

/// Reinicia al fastbootd (modo fastboot en userspace):
/// `fastboot -s <serial> reboot fastboot`. Lo usan los pasos
/// `reboot fastboot` de los scripts.
pub fn fastboot_reboot_to_fastbootd(fastboot: &Path, serial: &str) -> Result<String, ChannelError> {
    let output = run_program(
        fastboot,
        &["-s", serial, "reboot", "fastboot"],
        FASTBOOT_SHORT_TIMEOUT,
        "fastboot",
    )?;
    let text = program_output(&output);
    parse_fastboot_command_output(&text)?;
    Ok(text)
}

/// Extrae el valor de una salida `fastboot getvar`, que puede llegar
/// por stdout o stderr y suele incluir el prefijo `(bootloader)`.
///
/// Ojo: los bootloaders MTK de Motorola contestan la variable
/// inexistente con el valor literal `not found` en vez de con un
/// FAILED (`(bootloader) unlocked: not found`); ese centinela se
/// trata como variable ausente, no como valor.
pub fn parse_fastboot_getvar_output(text: &str, name: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let line = line
            .strip_prefix("(bootloader)")
            .or_else(|| line.strip_prefix("(BOOTLOADER)"))
            .unwrap_or(line)
            .trim();
        if let Some((key, value)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case(name) && !value.trim().is_empty() {
                let value = value.trim();
                // Centinela de variable inexistente (ver el doc
                // de la función): se ignora y se sigue buscando.
                if value.eq_ignore_ascii_case("not found") {
                    continue;
                }
                return Some(value.to_string());
            }
        }
    }
    None
}

fn program_output(output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&stderr);
    }
    text
}

/// Shell por adb.exe para una serie concreta: implementación CLI
/// del trait AdbShell (ver transport.rs). La autorización la
/// gestiona el servidor adb y el teléfono.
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
    // Serie del equipo de la shell: se conserva para la consola/GUI.
    #[allow(dead_code)]
    pub fn serial(&self) -> &str {
        &self.serial
    }
}

impl AdbShell for CliShell {
    fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
        shell(&self.adb, &self.serial, command)
    }

    fn shell_with_timeout(
        &mut self,
        command: &str,
        timeout: Duration,
    ) -> Result<String, ChannelError> {
        shell_with_timeout(&self.adb, &self.serial, command, timeout)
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
    // Puerta global de ADB (botón "ADB" de la barra
    // superior): con ADB apagado no se lanza adb.exe en
    // absoluto — ni kill-server, ni devices, ni shell — para
    // no interferir con otros programas que usan ADB.
    if !adb_enabled() {
        return Err(ChannelError::Protocol(
            "ADB está deshabilitado: actívalo con el botón ADB de la barra superior para usar funciones ADB"
                .to_string(),
        ));
    }
    run_program(adb, args, timeout, "adb")
}

fn run_program(
    executable: &Path,
    args: &[&str],
    timeout: Duration,
    tool: &str,
) -> Result<Output, ChannelError> {
    let mut command = Command::new(executable);
    command.args(args);
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW evita una consola fugaz desde la GUI.
        command.creation_flags(0x0800_0000);
    }
    let mut child: Child = command.spawn().map_err(|error| {
        ChannelError::Usb(format!(
            "no se pudo lanzar {}: {error}",
            executable.display()
        ))
    })?;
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
                        "{tool} {} no respondió en {} s",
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
                    executable.display()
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
            "{tool} {} terminó sin código de salida",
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
    let message = program_output(&output).trim().to_string();
    Err(ChannelError::Usb(format!(
        "{tool} {} terminó con {status}{}",
        args.join(" "),
        if message.is_empty() {
            String::new()
        } else {
            format!(": {message}")
        }
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_disabled_gate_rejects_before_spawning_process() {
        let _lock = ADB_FLAG_TEST_LOCK.lock().unwrap();
        let was_enabled = adb_enabled();
        set_adb_enabled(false);
        let result = run(
            Path::new("adb-must-not-be-launched"),
            &["devices"],
            Duration::from_secs(1),
        );
        set_adb_enabled(was_enabled);
        assert!(matches!(
            result,
            Err(ChannelError::Protocol(message)) if message.contains("deshabilitado")
        ));
    }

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
    fn has_offline_device_detects_offline_state() {
        let devices = parse_devices_output("List of devices attached\nAAA device\nBBB offline\n");
        assert!(has_offline_device(&devices));
        let devices = parse_devices_output("List of devices attached\nAAA device\n");
        assert!(!has_offline_device(&devices));
        assert!(!has_offline_device(&[]));
    }

    #[test]
    fn connecting_state_is_reconnectable() {
        // Descubrimiento de Lachi, 2026-12-10: un equipo en
        // `connecting` volvió a `device` con
        // `adb reconnect offline` (sin kill-server).
        let devices =
            parse_devices_output("List of devices attached\nLMK4104TIJR4IVYD79 connecting\n");
        assert_eq!(devices.len(), 1);
        assert_eq!(
            devices[0].state,
            CliDeviceState::Other("connecting".to_string())
        );
        assert!(!devices[0].state.is_connected());
        assert!(devices[0].state.is_reconnectable());
        assert!(has_reconnectable_device(&devices));
        let offline = parse_devices_output("List of devices attached\nAAA offline\n");
        assert!(has_reconnectable_device(&offline));
        let usable = parse_devices_output(
            "List of devices attached\nAAA device\nBBB unauthorized\nCCC sideload\n",
        );
        assert!(!has_reconnectable_device(&usable));
        assert!(!has_reconnectable_device(&[]));
    }

    /// Restaura el flag global de ADB al salir del test (los
    /// tests corren en paralelo y el flag es global).
    struct AdbEnabledGuard(bool);

    impl AdbEnabledGuard {
        fn new(enabled: bool) -> Self {
            let previous = adb_enabled();
            set_adb_enabled(enabled);
            Self(previous)
        }
    }

    impl Drop for AdbEnabledGuard {
        fn drop(&mut self) {
            set_adb_enabled(self.0);
        }
    }

    #[test]
    fn adb_disabled_gate_blocks_run() {
        // Serializado con los demás tests del flag global.
        let _lock = ADB_FLAG_TEST_LOCK.lock().unwrap();
        // Apagado: run() rechaza sin lanzar adb.exe (aquí ni
        // siquiera existe un adb en esa ruta: la puerta es lo
        // que responde, no el spawn).
        {
            let _guard = AdbEnabledGuard::new(false);
            let error = reconnect_offline(Path::new("adb"), "").unwrap_err();
            assert!(
                error.to_string().contains("deshabilitado"),
                "error: {error}"
            );
        }
        // Encendido: el mismo camino intenta lanzar adb y
        // falla por spawn (no existe), no por la puerta.
        {
            let _guard = AdbEnabledGuard::new(true);
            let error = reconnect_offline(Path::new("adb-inexistente-aleja"), "").unwrap_err();
            assert!(
                !error.to_string().contains("deshabilitado"),
                "error: {error}"
            );
        }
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
    fn pick_device_serial_requires_authorized_state() {
        let devices =
            parse_devices_output("List of devices attached\nAAA unauthorized\nBBB device\n");
        assert_eq!(
            pick_device_serial(&devices, "AAA"),
            Err(DevicePickError::NotFound)
        );
        assert_eq!(pick_device_serial(&devices, "BBB").as_deref(), Ok("BBB"));
        assert_eq!(pick_device_serial(&devices, "").as_deref(), Ok("BBB"));
    }

    #[test]
    fn pick_device_serial_refuses_ambiguity_without_hint() {
        let devices = parse_devices_output("List of devices attached\nAAA device\nBBB device\n");
        // Dos autorizados y sin pista: no se elige ninguno en silencio.
        assert_eq!(
            pick_device_serial(&devices, ""),
            Err(DevicePickError::Ambiguous { count: 2 })
        );
        // Con pista explícita sí se elige.
        assert_eq!(pick_device_serial(&devices, "BBB").as_deref(), Ok("BBB"));
        // Sin ningún autorizado: NotFound.
        let none = parse_devices_output("List of devices attached\nAAA unauthorized\n");
        assert_eq!(
            pick_device_serial(&none, ""),
            Err(DevicePickError::NotFound)
        );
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
    fn parse_fastboot_getvar_reads_bootloader_output() {
        let output = "FAILED (remote: unknown variable)\n\
                      (bootloader) product:  merlin\n\
                      Finished. Total time: 0.001s\n";
        assert_eq!(
            parse_fastboot_getvar_output(output, "product").as_deref(),
            Some("merlin")
        );
        assert_eq!(parse_fastboot_getvar_output(output, "serialno"), None);
    }

    #[test]
    fn parse_fastboot_getvar_reads_securestate_and_is_userspace() {
        // Salida realista de un Motorola kansas (MT6835) en el
        // fastboot del bootloader.
        let output = "(bootloader) securestate: flashing_unlocked\n\
                      (bootloader) is-userspace: no\n\
                      Finished. Total time: 0.001s\n";
        assert_eq!(
            parse_fastboot_getvar_output(output, "securestate").as_deref(),
            Some("flashing_unlocked")
        );
        assert_eq!(
            parse_fastboot_getvar_output(output, "is-userspace").as_deref(),
            Some("no")
        );
        let fastbootd = "(bootloader) is-userspace: yes\n\
                         Finished. Total time: 0.001s\n";
        assert_eq!(
            parse_fastboot_getvar_output(fastbootd, "is-userspace").as_deref(),
            Some("yes")
        );
    }

    #[test]
    fn parse_fastboot_getvar_not_found_means_missing() {
        // El bootloader MTK de Motorola contesta la variable
        // inexistente con el valor literal `not found`.
        let output = "(bootloader) unlocked: not found\n\
                      Finished. Total time: 0.001s\n";
        assert_eq!(parse_fastboot_getvar_output(output, "unlocked"), None);
        // Si otra línea trae el valor real, esa manda.
        let output = "(bootloader) unlocked: not found\n\
                      (bootloader) unlocked: yes\n\
                      Finished. Total time: 0.001s\n";
        assert_eq!(
            parse_fastboot_getvar_output(output, "unlocked").as_deref(),
            Some("yes")
        );
    }

    #[test]
    fn is_userspace_fastbootd_values() {
        assert!(is_userspace_fastbootd("yes"));
        assert!(is_userspace_fastbootd("YES"));
        assert!(is_userspace_fastbootd(" yes "));
        assert!(!is_userspace_fastbootd("no"));
        assert!(!is_userspace_fastbootd(""));
        assert!(!is_userspace_fastbootd("not found"));
    }

    #[test]
    fn is_init_boot_partition_values() {
        assert!(is_init_boot_partition("init_boot"));
        assert!(is_init_boot_partition("INIT_BOOT"));
        assert!(is_init_boot_partition(" init_boot "));
        assert!(!is_init_boot_partition("boot"));
        assert!(!is_init_boot_partition("init_boot_a"));
        assert!(!is_init_boot_partition("vendor_boot"));
    }

    #[test]
    fn reboot_modes_have_unique_labels() {
        use std::collections::HashSet;
        let labels: HashSet<&str> = AdbRebootMode::ALL.iter().map(|mode| mode.label()).collect();
        assert_eq!(labels.len(), AdbRebootMode::ALL.len());
        assert_eq!(AdbRebootMode::ALL.len(), 5);
    }

    #[test]
    fn reboot_mode_labels_match_the_ui_targets() {
        assert_eq!(
            AdbRebootMode::ALL.map(AdbRebootMode::label),
            [
                "System",
                "Download Mode",
                "Recovery",
                "Bootloader",
                "Power off"
            ]
        );
        assert_eq!(
            FastbootRebootMode::ALL.map(FastbootRebootMode::label),
            [
                "System",
                "Bootloader",
                "Recovery",
                "EDL (unlocked)",
                "Power off"
            ]
        );
    }

    #[test]
    fn reboot_mode_args_match_adb() {
        // System va sin argumento; PowerOff usa -p.
        assert_eq!(AdbRebootMode::System.arg(), None);
        assert_eq!(AdbRebootMode::Bootloader.arg(), Some("bootloader"));
        assert_eq!(AdbRebootMode::Recovery.arg(), Some("recovery"));
        assert_eq!(AdbRebootMode::Download.arg(), Some("download"));
        assert_eq!(AdbRebootMode::PowerOff.arg(), Some("-p"));
    }

    #[test]
    fn fastboot_reboot_modes_have_expected_commands() {
        assert_eq!(
            FastbootRebootMode::ALL
                .iter()
                .map(|mode| mode.args())
                .collect::<Vec<_>>(),
            vec![
                &["reboot"][..],
                &["reboot-bootloader"][..],
                &["reboot", "recovery"][..],
                &["oem", "edl"][..],
                &["oem", "poweroff"][..],
            ]
        );
    }

    #[test]
    fn parse_fastboot_command_output_accepts_okay_and_finished() {
        // Flasheo típico: OKAY por envío y por escritura.
        assert!(parse_fastboot_command_output(
            "Sending 'boot' (12345 KB)                      OKAY [  0.123s]\n\
             Writing 'boot'                                 OKAY [  0.456s]\n\
             Finished. Total time: 0.579s\n"
        )
        .is_ok());
        // getvar/reboot no imprimen OKAY, solo Finished.
        assert!(parse_fastboot_command_output(
            "(bootloader) unlocked: yes\nFinished. Total time: 0.001s\n"
        )
        .is_ok());
        assert!(parse_fastboot_command_output("").is_ok());
    }

    #[test]
    fn parse_fastboot_command_output_rejects_failed() {
        let error = parse_fastboot_command_output(
            "Sending 'boot' (12345 KB)                      OKAY [  0.123s]\n\
             Writing 'boot'                                 FAILED (remote: 'partition not found')\n\
             Finished. Total time: 0.200s\n",
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("FAILED"), "{message}");
        assert!(message.contains("partition not found"), "{message}");
    }

    #[test]
    fn parse_fastboot_command_output_preflash_validation_hint() {
        // Salida realista del fallo del Motorola kansas con un
        // init_boot parcheado con Magisk (fallaron el 27.0 y el
        // 31.1; funcionó KernelSU Next). La pista menciona la
        // vía KernelSU y la vía vbmeta con verificación
        // desactivada.
        let error = parse_fastboot_command_output(
            "(bootloader) Preflash validation failed\n\
             Sending 'init_boot' (8192 KB)                  OKAY [  0.123s]\n\
             Writing 'init_boot'                            FAILED (remote: 'Preflash validation failed')\n\
             Finished. Total time: 0.200s\n",
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("Preflash validation failed"), "{message}");
        assert!(message.contains("KernelSU"), "{message}");
        assert!(message.contains("vbmeta"), "{message}");
        assert!(!message.contains("Magisk 27.0"), "{message}");
        // Sin ese texto no hay pista.
        let error = parse_fastboot_command_output(
            "Writing 'boot'                                 FAILED (remote: 'partition not found')\n",
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(!message.contains("KernelSU"), "{message}");
    }

    #[test]
    fn fastboot_flash_validates_without_spawning() {
        let fastboot = Path::new("no-existe-fastboot.exe");
        // Partición vacía o con espacios: error antes de lanzar nada.
        assert!(fastboot_flash(fastboot, "SERIAL", "", Path::new("boot.img"), false).is_err());
        assert!(
            fastboot_flash(fastboot, "SERIAL", "boot img", Path::new("boot.img"), false).is_err()
        );
        // Fichero que no existe: error antes de lanzar nada.
        assert!(fastboot_flash(
            fastboot,
            "SERIAL",
            "boot",
            Path::new("no-existe.img"),
            false
        )
        .is_err());
        assert!(
            fastboot_flash(fastboot, "SERIAL", "boot", Path::new("no-existe.img"), true).is_err()
        );
    }

    #[test]
    fn fastboot_erase_and_set_active_validate_without_spawning() {
        let fastboot = Path::new("no-existe-fastboot.exe");
        assert!(fastboot_erase(fastboot, "SERIAL", "").is_err());
        assert!(fastboot_erase(fastboot, "SERIAL", "user data").is_err());
        assert!(fastboot_set_active(fastboot, "SERIAL", "c").is_err());
        assert!(fastboot_set_active(fastboot, "SERIAL", "").is_err());
        // Slot válido con un binario que no existe: el error ya
        // es del lanzamiento, no de la validación (sigue siendo Err).
        assert!(fastboot_set_active(fastboot, "SERIAL", "a").is_err());
        assert!(fastboot_oem(fastboot, "SERIAL", &[]).is_err());
        assert!(fastboot_update(fastboot, "SERIAL", Path::new("no-existe.zip")).is_err());
    }

    #[test]
    fn install_output_success_needs_a_whole_success_line() {
        assert!(install_output_is_success(
            "Performing Streamed Install\nSuccess\n"
        ));
        assert!(install_output_is_success("Success"));
        assert!(!install_output_is_success(""));
        assert!(!install_output_is_success(
            "Failure [INSTALL_FAILED_ALREADY_EXISTS]\n"
        ));
        // "Successful" no es la línea "Success" de adb.
        assert!(!install_output_is_success("Installation Successful\n"));
    }

    #[test]
    fn install_failure_reason_picks_the_first_failure_line() {
        assert_eq!(
            install_failure_reason(
                "Performing Streamed Install\nFailure [INSTALL_FAILED_ALREADY_EXISTS]\n"
            ),
            Some("Failure [INSTALL_FAILED_ALREADY_EXISTS]".to_string())
        );
        assert_eq!(install_failure_reason("Success\n"), None);
        assert_eq!(install_failure_reason(""), None);
    }

    #[test]
    fn check_install_output_rejects_without_success() {
        assert!(check_install_output("Performing Streamed Install\nSuccess\n").is_ok());
        let error = check_install_output("Failure [INSTALL_FAILED_INVALID_APK]\n").unwrap_err();
        assert!(error.to_string().contains("INSTALL_FAILED_INVALID_APK"));
        let error = check_install_output("algo raro\n").unwrap_err();
        assert!(error.to_string().contains("no devolvió Success"));
    }

    #[test]
    fn check_install_output_failure_wins_over_success() {
        // Salida mixta (p. ej. wrapper de adb): un Failure
        // manda sobre un Success, no al revés.
        let error =
            check_install_output("Failure [INSTALL_FAILED_INVALID_APK]\nSuccess\n").unwrap_err();
        assert!(error.to_string().contains("INSTALL_FAILED_INVALID_APK"));
        let error =
            check_install_output("Success\nFailure [INSTALL_FAILED_INVALID_APK]\n").unwrap_err();
        assert!(error.to_string().contains("INSTALL_FAILED_INVALID_APK"));
    }

    #[test]
    fn check_uninstall_output_success_failure_and_empty() {
        assert!(check_uninstall_output("Success\n").is_ok());
        let error = check_uninstall_output("Failure [DELETE_FAILED_INTERNAL_ERROR]\n").unwrap_err();
        assert!(error.to_string().contains("DELETE_FAILED_INTERNAL_ERROR"));
        let error = check_uninstall_output("algo raro\n").unwrap_err();
        assert!(error.to_string().contains("no devolvió Success"));
        let error = check_uninstall_output("").unwrap_err();
        assert!(error.to_string().contains("no devolvió Success ni motivo"));
    }

    #[test]
    fn check_uninstall_output_failure_wins_over_success() {
        let error = check_uninstall_output("Failure [DELETE_FAILED_INTERNAL_ERROR]\nSuccess\n")
            .unwrap_err();
        assert!(error.to_string().contains("DELETE_FAILED_INTERNAL_ERROR"));
        let error = check_uninstall_output("Success\nFailure [DELETE_FAILED_INTERNAL_ERROR]\n")
            .unwrap_err();
        assert!(error.to_string().contains("DELETE_FAILED_INTERNAL_ERROR"));
    }

    #[test]
    fn uninstall_rejects_invalid_package_name_without_running_adb() {
        // La validación corre antes de lanzar adb: con un
        // adb inexistente y un paquete inválido, el error es
        // el de validación, no el de lanzamiento.
        let error = uninstall(
            Path::new("/no/existe/adb"),
            "emulator-1234",
            "com.example;rm -rf",
            false,
        )
        .unwrap_err();
        assert!(error.to_string().contains("nombre de paquete no válido"));
        // Un paquete vacío se rechaza por la misma vía.
        let error = uninstall(Path::new("/no/existe/adb"), "emulator-1234", "", false).unwrap_err();
        assert!(error.to_string().contains("nombre de paquete no válido"));
    }

    #[test]
    fn find_adb_returns_bundled_here() {
        // En esta máquina la carpeta platform-tools del repo
        // (assets/platform-tools/, descargada por build.rs)
        // se resuelve por el fallback: find_adb la encuentra
        // y es la primera opción.
        let location = find_adb().expect("la copia incluida debe existir");
        assert_eq!(location.source, AdbSource::Bundled);
        assert!(location.adb.is_file());
    }
}
