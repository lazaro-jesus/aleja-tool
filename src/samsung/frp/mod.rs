//! Samsung FRP bypass por comandos AT (puerto módem serie) y bypass
//! manual por ADB con comandos de settings.
//!
//! Módulo independiente (exploit), basado en el proyecto público
//! MaKraMc/Samsung-FRP-Bypass-GUI (GTK4 frontend del upstream
//! riskeco/Samsung-FRP-Bypass): la secuencia AT viene de su
//! `at_utils.py` y el bypass posterior a ADB es la vía manual
//! (`manualFRPBypass`) de su `adb_utils.py`. La implementación es
//! propia, reescrita en Rust; la secuencia de comandos es un hecho
//! del protocolo, no código copiado.
//!
//! # Mecanismo (según el código original leído)
//!
//! El equipo Samsung expone un puerto serie de módem cuando está
//! en modo módem. Por ese puerto se mandan comandos AT del
//! fabricante: primero `AT+KSTRINGB=0,3` (sondeo del modo de test)
//! y, tras entrar `*#0*#` en el marcador de emergencia, la
//! secuencia `AT+DUMPCTRL`, `AT+DEBUGLVC`, `AT+SWATD` y
//! `AT+ACTIVATE`, que pide al módem que active la depuración USB
//! (ADB) aunque el asistente de configuración esté bloqueado por
//! FRP. Con ADB ya activo, el bypass continúa por ADB (ver
//! `adb.rs`): los comandos de `settings` marcan el asistente como
//! completado y el equipo aprovisionado, se abre Ajustes y se
//! reinicia. El último paso (restablecimiento de fábrica desde
//! "Copia de seguridad y restablecimiento") es manual, en el
//! equipo, y no se automatiza aquí.
//!
//! # Requisitos y límites
//!
//! - El equipo DEBE exponer ya su puerto módem/AT (modo módem)
//!   antes del paso AT. El cambio de modo USB (configuración USB
//!   2) NO está implementado en este módulo: el archivo
//!   `usbswitcher.py` del repo original no se usa como fuente.
//! - Probado por los autores originales en muchos equipos con
//!   Android 13. Con Android más nuevo no tuvieron suerte
//!   (README del repo): no hay garantía de que funcione ahí.
//! - Este exploit NO escribe flash en ningún punto: solo manda
//!   comandos AT por serie y comandos `settings` por ADB.
//! - El análisis del blog de riskeco no se pudo leer (la
//!   descarga falló); el mecanismo de arriba es lo que el propio
//!   código original documenta y hace.
//!
//! # Flujo (el llamador lo encadena)
//!
//! 1. `FrpAtSession::open()` (o `open_named`) con el equipo ya
//!    en modo módem. Si hay varios puertos Samsung, se devuelve
//!    un error y hay que elegir por nombre: nunca se toma el
//!    primer puerto de la lista.
//! 2. `probe_test_mode()` (manda `AT+KSTRINGB=0,3`). Su
//!    resultado se informa, no es fatal: el propio original dice
//!    que esa comprobación no funcionaba en su Samsung.
//! 3. El usuario entra `*#0*#` en el marcador de emergencia.
//!    La librería NO bloquea en stdin: el llamador avisa cuando
//!    está hecho y llama a `enable_adb()`.
//! 4. `enable_adb()` manda los seis comandos en orden y devuelve
//!    el resultado de cada uno (comando, respuesta, éxito).
//! 5. Con ADB activo, `run_manual_frp_bypass(conn)` ejecuta los
//!    comandos de settings mediante `adb.exe shell`, lee toda la
//!    información del equipo por ADB y pide el reinicio.
//!
//! # Lo que se corrigió respecto al original
//!
//! - `list_serial_ports()` devolvía `ports[0]` a ciegas: aquí
//!   solo se abre un puerto identificado como módem Samsung
//!   (VID 0x04e8 y/o descripción), y si hay varios se pide
//!   elegir por nombre.
//! - `tryATCmds` imprimía "OK" cuando el resultado era False
//!   (lógica invertida): aquí cada comando devuelve su resultado
//!   con su respuesta y su éxito, sin invertir nada.
//! - `enableADB` bloqueaba en `input()` esperando el `*#0*#`:
//!   aquí el paso manual lo controla el llamador.
//! - No se usa `frp.bin` (binario del repo): solo la vía manual
//!   con comandos de settings, que es auditable.
//! - No se usa `usbswitcher.py`: el cambio de configuración USB
//!   no está implementado; el equipo debe estar ya en modo módem.

// Módulo FRP de Samsung: este fichero es el bypass por comandos AT
// (frp14.rs, en esta misma carpeta, es la variante TalkBack/Chrome
// para Android 14/15).
pub mod frp14;

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use crate::adb::device_info::read_adb_info;
use crate::adb::transport::AdbShell;
use crate::core::bulk_channel::{io_err, serial_err, ChannelError};
use crate::core::device::DeviceInfo;
use crate::core::usb_monitor::{is_phone_serial_port, list_devices, InterfaceSummary, UsbDevice};

/// VID USB de Samsung (el mismo que usa el resto del proyecto).
pub const SAMSUNG_VENDOR_ID: u16 = 0x04e8;
/// Baud del puerto módem, como en el original (pyserial 115200).
pub const FRP_BAUD_RATE: u32 = 115_200;
/// Timeout del puerto al abrirlo, como en el original (12 s).
pub const FRP_PORT_TIMEOUT: Duration = Duration::from_secs(12);
/// Pausa tras escribir cada comando antes de leer, como en el
/// original (`time.sleep(0.5)`).
pub const FRP_SETTLE_DELAY: Duration = Duration::from_millis(500);
/// Timeout por lectura durante el drenaje de la respuesta.
pub const FRP_DRAIN_TIMEOUT: Duration = Duration::from_millis(300);
/// Ventana máxima para drenar una respuesta completa.
pub const FRP_DRAIN_DEADLINE: Duration = Duration::from_secs(3);
/// Tope de seguridad para una respuesta AT (nunca debería
/// acercarse: las respuestas son de pocas decenas de bytes).
pub const FRP_MAX_REPLY_BYTES: usize = 64 * 1024;

/// Sondeo del modo de test (`*#0*#`), como en el original.
pub const AT_PROBE_TEST_MODE: &str = "AT+KSTRINGB=0,3";
/// Secuencia que activa la depuración USB, en orden, como en el
/// original (`enableADB`).
pub const ENABLE_ADB_COMMANDS: &[&str] = &[
    "AT+DUMPCTRL=1,0",
    "AT+DEBUGLVC=0,5",
    "AT+SWATD=0",
    "AT+ACTIVATE=0,0,0",
    "AT+SWATD=1",
    "AT+DEBUGLVC=0,5",
];
/// Tope de rondas del modo rápido (`enable_adb_repeated`): el
/// log de SamFw muestra su "rapid mode" mandando la secuencia
/// unas 18 veces seguidas hasta que aparece el ADB, sin
/// comprobar el modo de prueba. Aquí el tope es 10 y es
/// compartido: ninguna repetición corre sin tope, ni en consola
/// ni en la GUI (ambas usan esta constante).
pub const MAX_ENABLE_ADB_ROUNDS: u8 = 10;

/// Comandos de settings del bypass manual por ADB, en orden, como
/// en `manualFRPBypass` del original. Se ejecutan con
/// `adb.exe shell` (sin código de salida, la
/// salida vacía es lo normal en estos comandos).
pub const MANUAL_FRP_SHELL_COMMANDS: &[&str] = &[
    "settings put global setup_wizard_has_run 1",
    "settings put secure user_setup_complete 1",
    "content insert --uri content://settings/secure --bind name:s:DEVICE_PROVISIONED --bind value:i:1",
    "content insert --uri content://settings/secure --bind name:s:user_setup_complete --bind value:i:1",
    "content insert --uri content://settings/secure --bind name:s:INSTALL_NON_MARKET_APPS --bind value:i:1",
    "am start -c android.intent.category.HOME -a android.intent.action.MAIN",
];
/// Abre Ajustes tras los comandos de settings, como el original.
pub const MANUAL_FRP_OPEN_SETTINGS_COMMAND: &str =
    "am start -n com.android.settings/com.android.settings.Settings";
/// Reinicia el equipo al final del bypass manual, como el original.
pub const MANUAL_FRP_REBOOT_COMMAND: &str = "reboot";
/// Pausa tras los comandos de settings, como el original (5 s).
pub const MANUAL_FRP_WAIT_AFTER_COMMANDS: Duration = Duration::from_secs(5);
/// Pausa tras abrir Ajustes, como el original (5 s).
pub const MANUAL_FRP_WAIT_AFTER_SETTINGS: Duration = Duration::from_secs(5);

/// Un puerto serie candidato a puerto módem Samsung.
#[derive(Debug, Clone)]
pub struct SerialCandidate {
    /// Nombre del puerto (COM3, /dev/ttyUSB0, ...).
    pub port_name: String,
    /// VID USB, si el sistema lo informa. Hoy solo lo usa
    /// el constructor (score_port ya lo consumió de la
    /// información del puerto); se guarda para diagnóstico
    /// y para no perder identidad del candidato.
    #[allow(dead_code)]
    pub vid: Option<u16>,
    /// PID USB, si el sistema lo informa (igual que `vid`).
    #[allow(dead_code)]
    pub pid: Option<u16>,
    /// Fabricante, si el sistema lo informa.
    pub manufacturer: Option<String>,
    /// Producto, si el sistema lo informa.
    pub product: Option<String>,
    /// Nombre amistoso de Windows (Device Manager), si se
    /// pudo leer, p. ej. "SAMSUNG Mobile USB Modem #4
    /// (COM6)". Es el único sitio donde existe el número de
    /// instancia del módem (#N): la información USB del
    /// puerto no lo trae.
    pub friendly_name: Option<String>,
    /// Puntuación de la identificación (ver `score_port`).
    pub score: u8,
}

impl SerialCandidate {
    /// Una línea legible para elegir el puerto a mano: el
    /// nombre amistoso de Windows si se conoce ("SAMSUNG
    /// Mobile USB Modem #4 (COM6)", con el #N y el COM#), y
    /// si no "COM6 · SAMSUNG Mobile USB Modem" (puerto +
    /// producto). El #N solo existe en el nombre amistoso:
    /// sin él no se inventa ningún número.
    pub fn display(&self) -> String {
        if let Some(friendly) = &self.friendly_name {
            return friendly.clone();
        }
        let mut out = self.port_name.clone();
        if let Some(product) = &self.product {
            out.push_str(&format!(" · {product}"));
        } else if let Some(manufacturer) = &self.manufacturer {
            out.push_str(&format!(" · {manufacturer}"));
        }
        out
    }
}

/// Puntuación de un puerto como módem Samsung: +2 por VID Samsung
/// (0x04e8), +1 si el fabricante o el producto dicen "samsung" y
/// +1 si dicen "modem". Solo los puertos con 2 o más puntos son
/// candidatos: el VID solo ya basta, y un puerto sin VID también
/// vale si su descripción dice "Samsung" y "Modem".
fn score_port(info: &serialport::SerialPortInfo) -> u8 {
    let mut score = 0u8;
    if let serialport::SerialPortType::UsbPort(usb) = &info.port_type {
        if usb.vid == SAMSUNG_VENDOR_ID {
            score += 2;
        }
        let mut description = String::new();
        if let Some(manufacturer) = &usb.manufacturer {
            description.push_str(manufacturer);
            description.push(' ');
        }
        if let Some(product) = &usb.product {
            description.push_str(product);
        }
        let description = description.to_lowercase();
        if description.contains("samsung") {
            score += 1;
        }
        if description.contains("modem") {
            score += 1;
        }
    }
    score
}

fn candidate_from(
    info: &serialport::SerialPortInfo,
    score: u8,
    friendly_name: Option<String>,
) -> SerialCandidate {
    let (vid, pid, manufacturer, product) =
        if let serialport::SerialPortType::UsbPort(usb) = &info.port_type {
            (
                Some(usb.vid),
                Some(usb.pid),
                usb.manufacturer.clone(),
                usb.product.clone(),
            )
        } else {
            (None, None, None, None)
        };
    SerialCandidate {
        port_name: info.port_name.clone(),
        vid,
        pid,
        manufacturer,
        product,
        friendly_name,
        score,
    }
}

/// El COM de un nombre amistoso de puerto, p. ej.
/// "SAMSUNG Mobile USB Modem #4 (COM6)" -> Some("COM6").
/// El nombre de la clase Ports siempre lleva el puerto entre
/// paréntesis al final; sin ese sufijo no hay COM que sacar.
/// Función pura para poder probarla sin Windows. Fuera de
/// Windows solo la usan los tests (el SetupAPI no existe),
/// así que el aviso de código muerto no aplica ahí.
#[cfg_attr(not(windows), allow(dead_code))]
fn com_from_friendly_name(name: &str) -> Option<String> {
    let start = name.rfind("(COM")?;
    let rest = &name[start + 1..];
    let end = rest.find(')')?;
    let port = &rest[..end];
    if port.len() > 3
        && port[..3].eq_ignore_ascii_case("COM")
        && port[3..].chars().all(|c| c.is_ascii_digit())
    {
        Some(port.to_ascii_uppercase())
    } else {
        None
    }
}

/// Nombre amistoso de Windows (Device Manager) por puerto
/// serie, p. ej. "COM6" -> "SAMSUNG Mobile USB Modem #4
/// (COM6)". El #N es el número de instancia del módem en
/// Windows: solo existe en el nombre amistoso, no en la
/// información USB del puerto (serialport), así que se lee
/// con SetupAPI (clase Ports). Si no se puede enumerar (o
/// fuera de Windows), el mapa sale vacío y el llamador usa
/// el fallback sin #N; nunca pánico ni error.
fn friendly_names_by_port() -> std::collections::HashMap<String, String> {
    #[cfg(windows)]
    {
        friendly_names_by_port_windows()
    }
    #[cfg(not(windows))]
    {
        std::collections::HashMap::new()
    }
}

#[cfg(windows)]
fn friendly_names_by_port_windows() -> std::collections::HashMap<String, String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceRegistryPropertyW, DIGCF_PRESENT, GUID_DEVCLASS_PORTS, SPDRP_FRIENDLYNAME,
        SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    let mut out = std::collections::HashMap::new();
    // GUID_DEVCLASS_PORTS: la clase "Ports (COM & LPT)" del
    // Administrador de dispositivos, donde cada COM aparece
    // con su nombre amistoso ("... #N (COMn)"). En
    // windows-sys 0.61 PCWSTR es *const u16 y HDEVINFO es
    // *mut c_void, así que los nulos van con ptr::null().
    let hdev = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVCLASS_PORTS,
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT,
        )
    };
    if hdev == INVALID_HANDLE_VALUE as isize {
        return out;
    }
    let mut index = 0u32;
    loop {
        let mut devinfo: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
        devinfo.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInfo(hdev, index, &mut devinfo) } == 0 {
            // Fin de la lista (ERROR_NO_MORE_ITEMS) u otro
            // error de enumeración: se corta con el mapa
            // parcial que haya.
            break;
        }
        index += 1;
        let mut buffer = [0u16; 512];
        let mut reg_type = 0u32;
        let ok = unsafe {
            SetupDiGetDeviceRegistryPropertyW(
                hdev,
                &mut devinfo,
                SPDRP_FRIENDLYNAME,
                &mut reg_type,
                buffer.as_mut_ptr() as *mut u8,
                (buffer.len() * 2) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            continue;
        }
        let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        let friendly = String::from_utf16_lossy(&buffer[..end]);
        if let Some(port) = com_from_friendly_name(&friendly) {
            out.insert(port, friendly);
        }
    }
    unsafe { SetupDiDestroyDeviceInfoList(hdev) };
    out
}

/// Lista los puertos serie que parecen el puerto módem de un
/// Samsung, ordenados por puntuación. Vacío si no hay ninguno:
/// el equipo tiene que estar ya en modo módem.
pub fn find_samsung_ports() -> Result<Vec<SerialCandidate>, ChannelError> {
    let ports = serialport::available_ports().map_err(serial_err)?;
    // El nombre amistoso se lee una vez por enumeración
    // (SetupAPI, solo Windows): es el que trae el #N.
    let friendly = friendly_names_by_port();
    let mut candidates: Vec<SerialCandidate> = ports
        .iter()
        .filter(|info| is_phone_serial_port(info))
        .filter_map(|info| {
            let score = score_port(info);
            if score >= 2 {
                Some(candidate_from(
                    info,
                    score,
                    friendly.get(&info.port_name).cloned(),
                ))
            } else {
                None
            }
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.port_name.cmp(&b.port_name))
    });
    Ok(candidates)
}

/// Clasificación conservadora de la respuesta de un comando AT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtStatus {
    /// La respuesta terminó con `OK`.
    Success,
    /// La respuesta terminó con `ERROR`.
    Failure,
    /// No hubo una respuesta terminal reconocida.
    Indeterminate,
}

impl AtStatus {
    fn label(self) -> &'static str {
        match self {
            AtStatus::Success => "OK",
            AtStatus::Failure => "FAIL",
            AtStatus::Indeterminate => "UNCONFIRMED",
        }
    }
}

/// Resultado de un comando AT: el comando, la respuesta cruda y
/// su estado reconocido (sin tratar respuestas desconocidas como éxito).
#[derive(Debug, Clone)]
pub struct AtResult {
    pub command: String,
    pub reply: String,
    pub status: AtStatus,
}

impl AtResult {
    /// Una línea legible con el comando, el éxito y la respuesta
    /// (recortada si es muy larga).
    pub fn display(&self) -> String {
        let reply: String = self.reply.chars().take(200).collect();
        let reply = reply.replace("\r\n", " | ");
        let diagnostic = response_diagnostic(self);
        let diagnostic = diagnostic
            .map(|message| format!(" [{message}]"))
            .unwrap_or_default();
        format!(
            "{} -> {}{} ({})",
            self.command,
            self.status.label(),
            diagnostic,
            reply.trim()
        )
    }
}

fn response_diagnostic(result: &AtResult) -> Option<&'static str> {
    let has_exact_echo = result
        .reply
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case(&result.command));
    match (
        result.status,
        result.reply.trim().is_empty(),
        has_exact_echo,
    ) {
        (AtStatus::Indeterminate, true, _) => Some("no reply bytes or AT terminal"),
        (AtStatus::Indeterminate, false, true) => {
            Some("command echo received without final OK/ERROR")
        }
        (AtStatus::Indeterminate, false, false) => {
            Some("no exact command echo or final OK/ERROR; response may be delayed or interleaved")
        }
        (_, _, false) => Some("terminal seen without exact command echo; attribution is uncertain"),
        _ => None,
    }
}

/// Clasifica solo los terminadores AT explícitos. El eco, las
/// notificaciones intercaladas y las respuestas desconocidas no
/// confirman que el módem haya aceptado el comando.
fn classify_reply(_command: &str, reply: &str) -> AtStatus {
    reply
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            if line.eq_ignore_ascii_case("OK") {
                Some(AtStatus::Success)
            } else if line.eq_ignore_ascii_case("ERROR") {
                Some(AtStatus::Failure)
            } else {
                None
            }
        })
        .last()
        .unwrap_or(AtStatus::Indeterminate)
}

/// Resultado de la secuencia que activa ADB: un `AtResult` por
/// comando, en el orden en que se mandaron.
#[derive(Debug, Clone)]
pub struct EnableAdbReport {
    pub results: Vec<AtResult>,
}

impl EnableAdbReport {
    /// True si todos los comandos de la secuencia tuvieron éxito.
    pub fn all_succeeded(&self) -> bool {
        self.results
            .iter()
            .all(|result| result.status == AtStatus::Success)
    }

    /// Los comandos que fallaron, si hay alguno.
    pub fn failed(&self) -> Vec<&AtResult> {
        self.results
            .iter()
            .filter(|result| result.status == AtStatus::Failure)
            .collect()
    }

    /// Comandos cuya respuesta no confirmó éxito ni fallo.
    pub fn unconfirmed(&self) -> Vec<&AtResult> {
        self.results
            .iter()
            .filter(|result| result.status == AtStatus::Indeterminate)
            .collect()
    }

    /// Un resumen legible, una línea por comando.
    pub fn display(&self) -> String {
        self.results
            .iter()
            .map(AtResult::display)
            .collect::<Vec<String>>()
            .join("\n")
    }
}

/// Resultado del modo rápido: la secuencia de activación de ADB
/// mandada en rondas hasta que aparece el ADB o se llega al
/// tope (`MAX_ENABLE_ADB_ROUNDS`). Una ronda es una llamada a
/// `enable_adb()` (los seis comandos en orden); una ronda con
/// comandos en ERROR no corta las rondas — solo el ADB
/// apareciendo, el tope o un fallo de transporte las cortan
/// (las líneas "+CME Error:PACM(AP),PROTECTED_NO_TOK" son
/// notificaciones intercaladas, no fallos: ver `classify_reply`).
#[derive(Debug, Clone)]
pub struct EnableAdbRoundsReport {
    /// Una entrada por ronda completada, en orden. La ronda que
    /// falló por transporte no está aquí: no completó.
    pub rounds: Vec<EnableAdbReport>,
    /// Rondas completadas (igual a `rounds.len()`).
    pub rounds_done: usize,
    /// True si el ADB apareció (el `check_adb` del llamador
    /// devolvió true) tras alguna ronda.
    pub adb_appeared: bool,
    /// True si una ronda se cortó por fallo de transporte
    /// (puerto cerrado, desconexión, re-enumeración). El
    /// llamador puede reabrir el puerto y seguir con las
    /// rondas restantes; la API no reintenta dentro.
    pub transport_failed: bool,
    /// Mensaje del error que cortó las rondas, si lo hubo
    /// (transporte u otro: p. ej. la secuencia sin sondeo
    /// previo, que es un error de protocolo, no de transporte).
    pub error: Option<String>,
}

impl EnableAdbRoundsReport {
    /// El informe de la última ronda completada, si hubo alguna.
    pub fn last_round(&self) -> Option<&EnableAdbReport> {
        self.rounds.last()
    }

    /// Un resumen legible: rondas, si apareció el ADB y el
    /// motivo del corte, más el detalle de la última ronda.
    pub fn display(&self) -> String {
        let mut lines = vec![format!(
            "rounds done: {}/{}; ADB appeared: {}; transport failed: {}",
            self.rounds_done,
            MAX_ENABLE_ADB_ROUNDS,
            if self.adb_appeared { "yes" } else { "no" },
            if self.transport_failed { "yes" } else { "no" },
        )];
        if let Some(error) = &self.error {
            lines.push(format!("stopped by error: {error}"));
        }
        if let Some(last) = self.last_round() {
            lines.push(format!("last round:\n{}", last.display()));
        }
        lines.join("\n")
    }
}

/// Núcleo del modo rápido, sin hardware: repite rondas hasta
/// que aparece el ADB, se llega al tope o una ronda falla. Es
/// una función libre para poder probarlo con un `run_round`
/// y un `check_adb` falsos; `enable_adb_repeated()` es la
/// envoltura que lo conecta con la sesión real.
///
/// - `run_round` manda una ronda y devuelve su informe; un
///   Err corta las rondas (transporte u otro: el llamador
///   decide con `transport_failed` si reabre el puerto).
/// - `check_adb` se llama tras cada ronda completada; si
///   devuelve true, las rondas paran ahí.
/// - `pause` es la pausa entre rondas (no tras la última).
/// - `on_round` se llama antes de cada ronda con su número
///   (1..=max_rounds): el llamador imprime el progreso.
/// - `max_rounds` nunca pasa de `MAX_ENABLE_ADB_ROUNDS`.
fn run_enable_adb_rounds(
    run_round: &mut dyn FnMut() -> Result<EnableAdbReport, ChannelError>,
    check_adb: &mut dyn FnMut() -> bool,
    pause: Duration,
    max_rounds: u8,
    on_round: &mut dyn FnMut(u8),
) -> EnableAdbRoundsReport {
    let max_rounds = max_rounds.min(MAX_ENABLE_ADB_ROUNDS);
    let mut report = EnableAdbRoundsReport {
        rounds: Vec::new(),
        rounds_done: 0,
        adb_appeared: false,
        transport_failed: false,
        error: None,
    };
    for round in 1..=max_rounds {
        on_round(round);
        match run_round() {
            Ok(round_report) => {
                report.rounds.push(round_report);
                report.rounds_done += 1;
                if check_adb() {
                    report.adb_appeared = true;
                    break;
                }
            }
            Err(error) => {
                // Fallo de transporte (puerto cerrado,
                // desconexión): se para y se devuelve lo hecho
                // hasta ahí; el llamador decide si reabre el
                // puerto y sigue. Cualquier otro error también
                // para (no tiene sentido seguir mandando), pero
                // no se marca como transporte.
                report.transport_failed =
                    matches!(error, ChannelError::Usb(_) | ChannelError::Transfer(_));
                report.error = Some(error.to_string());
                break;
            }
        }
        if round < max_rounds && !pause.is_zero() {
            std::thread::sleep(pause);
        }
    }
    report
}

/// Sesión AT sobre el puerto módem de un Samsung. El puerto se
/// cierra solo al soltar la sesión (RAII de serialport).
pub struct FrpAtSession {
    port: Box<dyn serialport::SerialPort>,
    port_name: String,
    /// Estado del sondeo `AT+KSTRINGB=0,3` en esta sesión. El
    /// sondeo puede ser inconcluso en algunos Samsung.
    test_mode_probe: Option<AtStatus>,
    /// Confirmación manual de que el usuario activó `*#0*#`.
    test_mode_confirmed_by_user: bool,
}

// Sesión FRP por AT: sondeo de test mode que se conserva para el flujo de borrado FRP.
#[allow(dead_code)]
impl FrpAtSession {
    /// Abre el puerto a 115200 baudios con 12 s de timeout, como
    /// en el original, y limpia el buffer de entrada (el módem
    /// puede tener bytes viejos de una sesión anterior).
    fn open_port(name: &str) -> Result<Box<dyn serialport::SerialPort>, ChannelError> {
        let port = serialport::new(name, FRP_BAUD_RATE)
            .timeout(FRP_PORT_TIMEOUT)
            .open()
            .map_err(serial_err)?;
        // Limpieza best-effort: si falla no se aborta, el primer
        // comando dirá si el canal está sano.
        let _ = port.clear(serialport::ClearBuffer::Input);
        Ok(port)
    }

    fn new(port: Box<dyn serialport::SerialPort>, port_name: String) -> Self {
        Self {
            port,
            port_name,
            test_mode_probe: None,
            test_mode_confirmed_by_user: false,
        }
    }

    /// Abre el puerto módem Samsung si hay exactamente uno. Con
    /// cero candidatos devuelve NotFound (con los puertos
    /// disponibles listados); con varios devuelve un error que
    /// los lista para elegir por nombre. Nunca toma el primero
    /// de la lista a ciegas.
    pub fn open() -> Result<Self, ChannelError> {
        let candidates = find_samsung_ports()?;
        match candidates.len() {
            0 => {
                let all = serialport::available_ports().map_err(serial_err)?;
                let names: Vec<String> = all
                    .iter()
                    .filter(|info| is_phone_serial_port(info))
                    .map(|info| info.port_name.clone())
                    .collect();
                let available = if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                };
                Err(ChannelError::NotFound(format!(
                    "no Samsung modem/AT serial port found (available: {available}); \
                     the device must already expose its modem port (modem mode)"
                )))
            }
            1 => {
                let port = Self::open_port(&candidates[0].port_name)?;
                Ok(Self::new(port, candidates[0].port_name.clone()))
            }
            _ => {
                let names: Vec<String> = candidates.iter().map(SerialCandidate::display).collect();
                Err(ChannelError::Protocol(format!(
                    "several Samsung serial ports found, choose one by name: {}",
                    names.join("; ")
                )))
            }
        }
    }

    /// Abre el puerto por nombre, pero solo si está entre los
    /// candidatos a módem Samsung. Si el nombre no existe,
    /// NotFound; si existe pero no parece un módem Samsung,
    /// WrongMode (usa `open_named_unchecked` solo si sabes lo
    /// que haces).
    pub fn open_named(name: &str) -> Result<Self, ChannelError> {
        let candidates = find_samsung_ports()?;
        if candidates
            .iter()
            .any(|candidate| candidate.port_name.eq_ignore_ascii_case(name))
        {
            let port = Self::open_port(name)?;
            return Ok(Self::new(port, name.to_string()));
        }
        let all = serialport::available_ports().map_err(serial_err)?;
        if all
            .iter()
            .any(|info| info.port_name.eq_ignore_ascii_case(name))
        {
            Err(ChannelError::WrongMode(format!(
                "serial port {name} exists but does not look like a Samsung modem/AT port; \
                 use open_named_unchecked only if you are sure"
            )))
        } else {
            Err(ChannelError::NotFound(format!(
                "serial port {name} not found"
            )))
        }
    }

    /// Abre el puerto por nombre sin comprobar que sea un módem
    /// Samsung. Solo para drivers que no informan VID ni
    /// descripción: el llamador asume la responsabilidad de no
    /// mandar comandos AT a un puerto que no sea el módem.
    pub fn open_named_unchecked(name: &str) -> Result<Self, ChannelError> {
        let port = Self::open_port(name)?;
        Ok(Self::new(port, name.to_string()))
    }

    /// Nombre del puerto abierto.
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// True si ya se mandó el sondeo de modo de test en esta
    /// sesión.
    pub fn was_test_mode_probed(&self) -> bool {
        self.test_mode_probe.is_some()
    }

    /// Estado de la respuesta al sondeo, si ya se ejecutó.
    pub fn test_mode_probe_status(&self) -> Option<AtStatus> {
        self.test_mode_probe
    }

    /// Manda un comando AT (sin "\r\n": se añade aquí) y devuelve
    /// su resultado con la respuesta. Escribe, espera 0,5 s y
    /// drena lo que haya en el buffer, como el `ATSend` original.
    /// Un fallo de transporte (puerto cerrado, desconexión)
    /// devuelve Err; una respuesta ERROR del módem devuelve
    /// `AtResult` con estado `Failure` o `Indeterminate`.
    pub fn send(&mut self, command: &str) -> Result<AtResult, ChannelError> {
        let full = format!("{command}\r\n");
        self.port.write_all(full.as_bytes()).map_err(io_err)?;
        self.port.flush().map_err(io_err)?;
        std::thread::sleep(FRP_SETTLE_DELAY);
        let reply = self.read_reply()?;
        let reply_text = String::from_utf8_lossy(&reply).into_owned();
        let status = classify_reply(command, &reply_text);
        Ok(AtResult {
            command: command.to_string(),
            reply: reply_text,
            status,
        })
    }

    /// Drena la respuesta del módem: lee en trozos hasta que el
    /// puerto se queda callado tras haber recibido algo (timeout
    /// corto por lectura) o se acaba la ventana de drenaje.
    /// Si aún no llegó nada, la espera sigue hasta la ventana:
    /// un módem lento puede tardar más de 0,8 s en contestar
    /// y salir antes marcaría un FAIL falso. Equivale al
    /// `read_all()` del original, pero con tope: nunca bloquea
    /// más allá de `FRP_DRAIN_DEADLINE`.
    fn read_reply(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.port
            .set_timeout(FRP_DRAIN_TIMEOUT)
            .map_err(serial_err)?;
        let mut out = Vec::new();
        let deadline = Instant::now() + FRP_DRAIN_DEADLINE;
        let mut chunk = [0u8; 256];
        loop {
            match self.port.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    out.extend_from_slice(&chunk[..n]);
                    if out.len() > FRP_MAX_REPLY_BYTES {
                        let _ = self.port.set_timeout(FRP_PORT_TIMEOUT);
                        return Err(ChannelError::Protocol(format!(
                            "AT reply too large: over {FRP_MAX_REPLY_BYTES} bytes"
                        )));
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    // El puerto está callado: si ya tenemos
                    // respuesta, es el final; si no tenemos nada,
                    // seguimos esperando hasta la ventana de
                    // drenaje. Algunos módems tardan más de 0,8 s
                    // en contestar: un Samsung real contestó
                    // AT+ACTIVATE=0,0,0 después de que el drenaje
                    // ya había salido vacío, y su respuesta llegó
                    // dentro de la lectura del comando siguiente
                    // (2026-11-17). Con la espera anterior, ese
                    // comando se marcaba FAIL aunque funcionó.
                    if !out.is_empty() || Instant::now() >= deadline {
                        break;
                    }
                }
                Err(error) => {
                    let _ = self.port.set_timeout(FRP_PORT_TIMEOUT);
                    return Err(io_err(error));
                }
            }
        }
        // Se restaura el timeout largo best-effort: si falla, el
        // puerto está tocado y el siguiente comando lo dirá.
        let _ = self.port.set_timeout(FRP_PORT_TIMEOUT);
        Ok(out)
    }

    /// Sondeo del modo de test (`AT+KSTRINGB=0,3`). El resultado
    /// se informa, pero puede ser inconcluso en algunos Samsung.
    pub fn probe_test_mode(&mut self) -> Result<AtResult, ChannelError> {
        let result = self.send(AT_PROBE_TEST_MODE)?;
        self.test_mode_probe = Some(result.status);
        self.test_mode_confirmed_by_user = false;
        Ok(result)
    }

    /// Registra la confirmación manual que el usuario hizo en la
    /// interfaz antes de iniciar la secuencia AT.
    pub fn confirm_test_mode_by_user(&mut self) -> Result<(), ChannelError> {
        if self.test_mode_probe.is_none() {
            return Err(ChannelError::Protocol(
                "run the test-mode probe before recording the user's confirmation".to_string(),
            ));
        }
        self.test_mode_confirmed_by_user = true;
        Ok(())
    }

    /// Manda la secuencia que activa la depuración USB, en orden,
    /// y devuelve el resultado de cada comando. Exige un sondeo y
    /// una confirmación manual explícita, incluso si el sondeo fue
    /// inconcluso. Un comando con respuesta ERROR se registra como
    /// fallo y la secuencia sigue con el siguiente; solo un fallo
    /// de transporte aborta.
    pub fn enable_adb(&mut self) -> Result<EnableAdbReport, ChannelError> {
        if self.test_mode_probe.is_none() {
            return Err(ChannelError::Protocol(
                "run probe_test_mode() before the enable-ADB sequence".to_string(),
            ));
        }
        if !self.test_mode_confirmed_by_user {
            return Err(ChannelError::Protocol(
                "the user must confirm *#0*# mode before the enable-ADB sequence".to_string(),
            ));
        }
        let mut results = Vec::with_capacity(ENABLE_ADB_COMMANDS.len());
        for command in ENABLE_ADB_COMMANDS {
            results.push(self.send(command)?);
        }
        Ok(EnableAdbReport { results })
    }

    /// Modo rápido: repite la secuencia que activa ADB hasta
    /// que aparece el ADB (`check_adb` devuelve true tras una
    /// ronda) o hasta el tope `MAX_ENABLE_ADB_ROUNDS` (10).
    /// Como el "rapid mode" del log de SamFw: manda la
    /// secuencia una y otra vez sin comprobar el modo de
    /// prueba entre rondas (el sondeo previo lo exige igual
    /// `enable_adb()` en la primera ronda), y para en cuanto
    /// aparece el ADB. `pause` es la pausa entre rondas. Si
    /// una ronda falla por transporte, se para y se devuelve
    /// lo hecho hasta ahí con `transport_failed = true`: el
    /// llamador puede reabrir el puerto y seguir con las
    /// rondas restantes (ver `enable_adb_repeated_up_to`);
    /// esta API nunca reintenta dentro en bucle infinito.
    pub fn enable_adb_repeated(
        &mut self,
        check_adb: &mut dyn FnMut() -> bool,
        pause: Duration,
    ) -> EnableAdbRoundsReport {
        let mut no_progress = |_round: u8| {};
        self.enable_adb_repeated_up_to(MAX_ENABLE_ADB_ROUNDS, check_adb, pause, &mut no_progress)
    }

    /// Como `enable_adb_repeated`, pero con tope propio
    /// (`max_rounds`, nunca más de `MAX_ENABLE_ADB_ROUNDS`) y
    /// un aviso antes de cada ronda (`on_round` recibe el
    /// número de ronda dentro de esta llamada, 1..=max_rounds).
    /// Es la variante para reanudar tras reabrir el puerto:
    /// el llamador pasa las rondas que quedan y suma el
    /// desplazamiento al número que imprime.
    pub fn enable_adb_repeated_up_to(
        &mut self,
        max_rounds: u8,
        check_adb: &mut dyn FnMut() -> bool,
        pause: Duration,
        on_round: &mut dyn FnMut(u8),
    ) -> EnableAdbRoundsReport {
        run_enable_adb_rounds(
            &mut || self.enable_adb(),
            check_adb,
            pause,
            max_rounds,
            on_round,
        )
    }
}

/// Resultado de un paso del bypass manual por ADB.
#[derive(Debug, Clone)]
pub struct ShellStepResult {
    /// El comando shell ejecutado.
    pub command: String,
    /// Salida del comando (vacía es lo normal en estos comandos).
    pub output: String,
    /// True si el comando se entregó y el shell contestó. La
    /// shell v1 no da código de salida: esto no confirma que el
    /// ajuste quedara aplicado, solo que el comando corrió.
    pub success: bool,
}

impl ShellStepResult {
    /// Una línea legible con el comando y su salida recortada.
    pub fn display(&self) -> String {
        let output: String = self.output.chars().take(200).collect();
        format!(
            "{} -> {} ({})",
            self.command,
            if self.success { "OK" } else { "FAIL" },
            output.trim()
        )
    }
}

/// Resultado del bypass manual por ADB.
#[derive(Debug, Clone)]
pub struct ManualFrpReport {
    /// Un resultado por comando de settings (6) más la apertura
    /// de Ajustes.
    pub steps: Vec<ShellStepResult>,
    /// Información del equipo leída por ADB tras el bypass y
    /// antes del reinicio (`read_adb_info`): modelo, build,
    /// parche, IMEI si está disponible. None si la lectura
    /// falló (el fallo queda en `device_info_error` y el
    /// reinicio se intenta igual: la lectura es una captura
    /// oportunista antes de perder el ADB, no una condición
    /// del bypass).
    pub device_info: Option<DeviceInfo>,
    /// Error de la lectura de información, si falló.
    pub device_info_error: Option<String>,
    /// True si se intentó enviar el comando de reinicio.
    pub reboot_requested: bool,
    /// Respuesta del shell al comando `reboot`, si la hubo.
    pub reboot_output: Option<String>,
    /// Error devuelto al enviar el comando `reboot`, si lo hubo.
    pub reboot_error: Option<String>,
}

impl ManualFrpReport {
    /// True si todos los pasos de settings se entregaron.
    pub fn all_steps_ok(&self) -> bool {
        self.steps.iter().all(|step| step.success)
    }

    /// Un resumen legible, una línea por paso, más el recordatorio
    /// del restablecimiento de fábrica manual.
    pub fn display(&self) -> String {
        let mut lines: Vec<String> = self.steps.iter().map(ShellStepResult::display).collect();
        let reboot_status = if !self.reboot_requested {
            "not requested".to_string()
        } else if let Some(error) = &self.reboot_error {
            format!("attempted; not confirmed: {error}")
        } else if let Some(output) = &self.reboot_output {
            let output: String = output.chars().take(200).collect();
            let output = output.trim();
            if output.is_empty() {
                "command sent; device reboot not confirmed (empty response)".to_string()
            } else {
                format!("command sent; device reboot not confirmed; response: {output}")
            }
        } else {
            "command sent; device reboot not confirmed (no response)".to_string()
        };
        if let Some(info) = &self.device_info {
            lines.push("device info (read before reboot):".to_string());
            lines.push(info.display());
        } else if let Some(error) = &self.device_info_error {
            lines.push(format!("device info (before reboot) -> failed: {error}"));
        }
        lines.push(format!("reboot -> {reboot_status}"));
        lines.push(
            "manual next step on the device: FIRST remove the Google account (Settings > Accounts > Google > Remove account), and ONLY AFTER that, Backup and reset > Factory data reset. A reset WITHOUT removing the account first does NOT remove FRP: the reset is exactly what FRP protects."
                .to_string(),
        );
        lines.push(
            "bypass NOT verified: these settings commands only skip the Setup Wizard on this boot. It counts as a bypass only if the setup screen does NOT come back after the reboot. If it comes back, the method did not take on this model (known on SM-G532M, Android 6.0.1: it opened Settings, but the setup screen came back after reboot)."
                .to_string(),
        );
        lines.join("\n")
    }
}

/// Detección de interfaz ADB para el flujo AT: la activación del
/// servicio ADB se confirma por el descriptor USB antes de intentar
/// `adb.exe`. Se consulta la interfaz directamente, porque un equipo
/// compuesto puede clasificarse como MTP aunque también exponga ADB.

/// Terna de la interfaz ADB (la misma que usan `detect_mode` y
/// `BulkChannel::open`).
pub const ADB_INTERFACE_CLASS: u8 = 0xff;
pub const ADB_INTERFACE_SUBCLASS: u8 = 0x42;
pub const ADB_INTERFACE_PROTOCOL: u8 = 0x01;

/// True si alguna interfaz del resumen es la interfaz ADB.
/// Función pura: no toca USB, solo el resumen ya enumerado.
pub fn has_adb_interface(interfaces: &[InterfaceSummary]) -> bool {
    interfaces.iter().any(|iface| {
        iface.class == ADB_INTERFACE_CLASS
            && iface.subclass == ADB_INTERFACE_SUBCLASS
            && iface.protocol == ADB_INTERFACE_PROTOCOL
    })
}

/// True si el equipo expone la interfaz ADB, aunque su `mode`
/// clasificado sea otro (MTP en un Samsung compuesto). El
/// `is_adb()` cubre el caso en que el resumen de interfaces
/// viene vacío pero el modo sí salió ADB.
pub fn device_has_adb_interface(device: &UsbDevice) -> bool {
    device.is_adb() || has_adb_interface(&device.interfaces)
}

/// Filtra una lista ya enumerada quedándose con los equipos que
/// exponen la interfaz ADB. Recibe la lista para no enumerar
/// dos veces cuando el llamador ya la tiene (el panel FRP
/// refresca `app.devices` con la misma enumeración).
pub fn filter_devices_with_adb_interface(devices: Vec<UsbDevice>) -> Vec<UsbDevice> {
    devices
        .into_iter()
        .filter(device_has_adb_interface)
        .collect()
}

/// Equipos conectados ahora mismo que exponen la interfaz ADB,
/// según su resumen de interfaces (sin abrir nada), no según su
/// `mode` clasificado.
pub fn find_devices_with_adb_interface() -> Vec<UsbDevice> {
    filter_devices_with_adb_interface(list_devices())
}

/// Pista legible cuando `adb.exe` no logra abrir una shell.
pub fn adb_connect_hint(error: &ChannelError) -> Option<&'static str> {
    match error {
        ChannelError::NotFound(_) => Some(
            "Check that `adb devices` lists this serial as `device`; accept the USB debugging authorization prompt if needed.",
        ),
        ChannelError::Usb(_) => Some(
            "Check that the platform-tools folder next to the exe has the 4 files and that `adb.exe` can start its server.",
        ),
        _ => None,
    }
}

/// Bypass manual de FRP por ADB, como `manualFRPBypass` del
/// original: ejecuta los comandos de settings por
/// `AdbShell::shell()`, espera 5 s, abre Ajustes, espera 5 s,
/// lee toda la información del equipo por ADB y pide el reinicio.
/// La lectura va antes del reinicio porque el `reboot` corta la
/// conexión ADB: después ya no se puede leer nada.
///
/// Genérico sobre la shell CLI: el llamador abre la shell con
/// transport::open_adb_shell y aquí solo se corre el bypass.
/// Las pausas son interrumpibles por
/// el Stop (ver core/cancel.rs).
///
/// Precondición: ADB ya está activo y `shell` es una shell ADB
/// válida (la que deja el paso AT). No se sube ni se ejecuta
/// ningún binario: solo comandos de settings auditables.
///
/// El `reboot` corta la conexión ADB: se envía con timeout corto;
/// tanto la respuesta como el error se conservan en el informe,
/// sin implicar que el reinicio haya sido confirmado.
///
/// El bypass NO queda verificado aquí: los comandos de settings
/// solo saltan el Setup Wizard en este arranque. Solo cuenta si
/// tras el reinicio NO vuelve la pantalla de configuración; si
/// vuelve, el método no agarró en ese modelo (conocido en
/// SM-G532M, Android 6.0.1, log 2026-12-08 19:37 UTC: entró a
/// Ajustes pero la pantalla de configuración volvió tras
/// reiniciar; se resolvió con Z3X con el modelo exacto).
///
/// El restablecimiento de fábrica completo es un paso manual
/// posterior, en el equipo, y no se hace aquí: PRIMERO hay que
/// quitar la cuenta de Google (Ajustes > Cuentas > Google >
/// Quitar cuenta) y SOLO DESPUÉS "Backup and reset > Factory
/// data reset". Un reseteo SIN quitar antes la cuenta NO quita
/// el FRP: el reseteo es justo lo que el FRP protege.
pub fn run_manual_frp_bypass<S: AdbShell>(shell: &mut S) -> Result<ManualFrpReport, ChannelError> {
    let mut steps = Vec::with_capacity(MANUAL_FRP_SHELL_COMMANDS.len() + 1);
    for command in MANUAL_FRP_SHELL_COMMANDS {
        let output = shell.shell(command)?;
        steps.push(ShellStepResult {
            command: command.to_string(),
            output,
            success: true,
        });
    }
    if crate::core::cancel::sleep_or_cancel(MANUAL_FRP_WAIT_AFTER_COMMANDS) {
        return Err(ChannelError::Protocol("stopped by user".to_string()));
    }
    let output = shell.shell(MANUAL_FRP_OPEN_SETTINGS_COMMAND)?;
    steps.push(ShellStepResult {
        command: MANUAL_FRP_OPEN_SETTINGS_COMMAND.to_string(),
        output,
        success: true,
    });
    if crate::core::cancel::sleep_or_cancel(MANUAL_FRP_WAIT_AFTER_SETTINGS) {
        return Err(ChannelError::Protocol("stopped by user".to_string()));
    }
    Ok(finish_manual_frp_bypass(shell, steps))
}

/// Cola del bypass manual: lee toda la información del equipo
/// por ADB (`read_adb_info`) y después pide el reinicio. La
/// lectura va ANTES del reinicio porque el `reboot` corta la
/// conexión ADB: después ya no se puede leer nada. Si la lectura
/// falla, el fallo queda en el informe y el reinicio se intenta
/// igual (la lectura es una captura oportunista, no una condición
/// del bypass). Separada del cuerpo principal para poder probarla
/// sin las pausas de 5 s del bypass.
fn finish_manual_frp_bypass<S: AdbShell>(
    shell: &mut S,
    steps: Vec<ShellStepResult>,
) -> ManualFrpReport {
    let (device_info, device_info_error) = match read_adb_info(shell) {
        Ok(info) => (Some(info), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let (reboot_output, reboot_error) =
        match shell.shell_with_timeout(MANUAL_FRP_REBOOT_COMMAND, Duration::from_secs(10)) {
            Ok(output) => (Some(output), None),
            Err(error) => (None, Some(error.to_string())),
        };
    ManualFrpReport {
        steps,
        device_info,
        device_info_error,
        reboot_requested: true,
        reboot_output,
        reboot_error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::usb_monitor::InterfaceSummary;

    fn iface(class: u8, subclass: u8, protocol: u8) -> InterfaceSummary {
        InterfaceSummary {
            number: 0,
            class,
            subclass,
            protocol,
        }
    }

    /// Resumen del A505G en AT+MTP+ADB: MTP, módem CDC y ADB,
    /// en el orden en que las enumera el descriptor.
    fn composite_interfaces() -> Vec<InterfaceSummary> {
        vec![
            iface(0x06, 0x01, 0x01),
            iface(0x02, 0x02, 0x01),
            iface(0xff, 0x42, 0x01),
        ]
    }

    #[test]
    fn adb_interface_found_in_composite() {
        assert!(has_adb_interface(&composite_interfaces()));
    }

    #[test]
    fn adb_interface_absent_without_adb() {
        let interfaces = vec![iface(0x06, 0x01, 0x01), iface(0x02, 0x02, 0x01)];
        assert!(!has_adb_interface(&interfaces));
    }

    #[test]
    fn adb_interface_absent_when_empty() {
        assert!(!has_adb_interface(&[]));
    }

    #[test]
    fn fastboot_interface_is_not_adb() {
        let interfaces = vec![iface(0xff, 0x42, 0x03)];
        assert!(!has_adb_interface(&interfaces));
    }

    #[test]
    fn adb_hint_for_missing_cli_device_checks_authorization() {
        let error = ChannelError::NotFound("adb devices did not list serial".to_string());
        let hint = adb_connect_hint(&error).unwrap_or("");
        assert!(
            hint.contains("adb devices"),
            "hint should direct the user to adb devices: {hint}"
        );
    }

    #[test]
    fn adb_hint_for_cli_launch_failure_checks_bundled_files() {
        let error = ChannelError::Usb("could not launch adb.exe".to_string());
        let hint = adb_connect_hint(&error).unwrap_or("");
        assert!(hint.contains("platform-tools"));
    }

    #[test]
    fn adb_hint_none_for_other_errors() {
        assert!(adb_connect_hint(&ChannelError::Auth("denied".to_string())).is_none());
    }

    // Las notificaciones CME no son terminadores AT: con un OK
    // posterior el resultado se confirma como éxito.
    #[test]
    fn cme_line_with_ok_is_success() {
        // Respuesta real del log (last-logs_7_fdbt.txt): la línea
        // "+CME Error:PACM(AP),PROTECTED_NO_TOK" es una
        // notificación intercalada, no el resultado del comando.
        // Lachi comprobó con `adb devices` que el ADB sí se
        // activó tras esta secuencia, así que es éxito.
        let reply = "AT+SWATD=0\r\n+CME Error:PACM(AP),PROTECTED_NO_TOK\r\nOK\r\n";
        assert_eq!(classify_reply("AT+SWATD=0", reply), AtStatus::Success);
        let reply = "AT+ACTIVATE=0,0,0\r\n+CME Error:PACM(AP),PROTECTED_NO_TOK\r\nOK\r\n";
        assert_eq!(
            classify_reply("AT+ACTIVATE=0,0,0", reply),
            AtStatus::Success
        );
    }

    #[test]
    fn probe_error_without_ok_is_failure() {
        // Sondeo real del log: ERROR sin OK. Es lo que alimenta
        // la puerta de la fase 1 en la GUI.
        let reply = "AT+KSTRINGB=0,3\r\n\r\nERROR\r\n";
        assert_eq!(classify_reply("AT+KSTRINGB=0,3", reply), AtStatus::Failure);
        let reply = "AT+DUMPCTRL=1,0\r\nDUMPCTRL:OK\r\nOK\r\n";
        assert_eq!(classify_reply("AT+DUMPCTRL=1,0", reply), AtStatus::Success);
    }

    #[test]
    fn unknown_and_echo_only_at_replies_are_unconfirmed() {
        assert_eq!(
            classify_reply("AT+SWATD=0", "AT+SWATD=0\r\n+CME ERROR: transient\r\n"),
            AtStatus::Indeterminate
        );
        assert_eq!(
            classify_reply("AT+SWATD=0", "AT+SWATD=0\r\n"),
            AtStatus::Indeterminate
        );
    }

    #[test]
    fn at_result_display_explains_uncorrelated_responses() {
        let result = AtResult {
            command: "AT+SWATD=0".to_string(),
            reply: "[DR]: CHANGE TO DDEXEAT+SWATD=0\r\n[ATD]: CHANGE TO DDEXE".to_string(),
            status: AtStatus::Indeterminate,
        };
        assert!(result
            .display()
            .contains("response may be delayed or interleaved"));
    }

    #[test]
    fn enable_adb_report_fails_with_one_failed_command() {
        let report = EnableAdbReport {
            results: vec![
                AtResult {
                    command: "AT+DUMPCTRL=1,0".to_string(),
                    reply: "OK\r\n".to_string(),
                    status: AtStatus::Success,
                },
                AtResult {
                    command: "AT+KSTRINGB=0,3".to_string(),
                    reply: "ERROR\r\n".to_string(),
                    status: AtStatus::Failure,
                },
            ],
        };
        assert!(!report.all_succeeded());
        assert_eq!(report.failed().len(), 1);
    }

    #[test]
    fn manual_report_preserves_reboot_error_and_does_not_claim_reboot() {
        let report = ManualFrpReport {
            steps: Vec::new(),
            device_info: None,
            device_info_error: None,
            reboot_requested: true,
            reboot_output: None,
            reboot_error: Some("ADB connection closed".to_string()),
        };
        let display = report.display();
        assert!(display.contains("attempted; not confirmed: ADB connection closed"));
        assert!(!display.contains("device rebooted"));
    }

    #[test]
    fn manual_report_states_bypass_is_unverified_and_account_removal_comes_first() {
        // Log 2026-12-08 19:37 UTC (SM-G532M): la herramienta
        // cerró con "bypass OK" y el equipo volvió a la pantalla
        // de configuración tras reiniciar. El informe no debe
        // declarar éxito: el bypass solo cuenta si la pantalla
        // no vuelve, y el reseteo sin quitar antes la cuenta de
        // Google no quita el FRP.
        let report = ManualFrpReport {
            steps: Vec::new(),
            device_info: None,
            device_info_error: None,
            reboot_requested: true,
            reboot_output: Some(String::new()),
            reboot_error: None,
        };
        let display = report.display();
        assert!(
            display.contains("NOT verified"),
            "report must not claim success: {display}"
        );
        assert!(
            display.contains("does NOT come back"),
            "report must state the check: {display}"
        );
        assert!(
            display.contains("SM-G532M"),
            "report must record the known model: {display}"
        );
        let remove = display
            .find("Remove account")
            .expect("manual step must start by removing the account");
        let reset = display
            .find("Factory data reset")
            .expect("manual step must end with the reset");
        assert!(
            remove < reset,
            "remove the account BEFORE the reset: {display}"
        );
        assert!(
            !display.contains("bypass OK"),
            "report must not say bypass OK: {display}"
        );
    }

    /// Shell falsa que graba los comandos en orden y contesta
    /// con un getprop mínimo. Sirve para comprobar que la
    /// lectura de información va antes del reinicio sin
    /// esperar las pausas de 5 s del bypass completo.
    struct RecordingShell {
        commands: std::cell::RefCell<Vec<String>>,
        fail_getprop: bool,
    }

    impl RecordingShell {
        fn new(fail_getprop: bool) -> Self {
            Self {
                commands: std::cell::RefCell::new(Vec::new()),
                fail_getprop,
            }
        }

        fn commands(&self) -> Vec<String> {
            self.commands.borrow().clone()
        }
    }

    impl AdbShell for RecordingShell {
        fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
            self.commands.borrow_mut().push(command.to_string());
            if command == "getprop" {
                if self.fail_getprop {
                    return Err(ChannelError::Usb("getprop failed".to_string()));
                }
                return Ok("[ro.product.manufacturer]: [samsung]\n[ro.product.model]: [SM-A125F]\n[ro.serialno]: [R58TEST123]\n[ro.build.version.release]: [11]\n[ro.build.version.security_patch]: [2021-11-01]\n"
                    .to_string());
            }
            Ok(String::new())
        }

        fn shell_with_timeout(
            &mut self,
            command: &str,
            _timeout: Duration,
        ) -> Result<String, ChannelError> {
            self.commands.borrow_mut().push(command.to_string());
            Ok(String::new())
        }
    }

    #[test]
    fn manual_bypass_reads_device_info_before_reboot() {
        let mut shell = RecordingShell::new(false);
        let report = finish_manual_frp_bypass(&mut shell, Vec::new());
        let commands = shell.commands();
        let info_pos = commands.iter().position(|c| c == "getprop").unwrap();
        let reboot_pos = commands.iter().position(|c| c == "reboot").unwrap();
        assert!(
            info_pos < reboot_pos,
            "device info must be read before reboot: {commands:?}"
        );
        let info = report.device_info.as_ref().unwrap();
        assert_eq!(info.model.as_deref(), Some("SM-A125F"));
        assert!(report.device_info_error.is_none());
        assert!(report.reboot_requested);
        let display = report.display();
        assert!(display.contains("SM-A125F"));
        assert!(
            display.find("SM-A125F").unwrap() < display.find("reboot ->").unwrap(),
            "device info must appear before the reboot line in the report"
        );
    }

    #[test]
    fn manual_bypass_still_reboots_when_device_info_read_fails() {
        let mut shell = RecordingShell::new(true);
        let report = finish_manual_frp_bypass(&mut shell, Vec::new());
        let commands = shell.commands();
        assert!(commands.iter().any(|c| c == "reboot"));
        assert!(report.device_info.is_none());
        assert!(report.device_info_error.is_some());
        assert!(report.reboot_requested);
        assert!(report
            .display()
            .contains("device info (before reboot) -> failed"));
    }

    // Modo rápido (run_enable_adb_rounds, sin hardware): la
    // ronda y el check_adb son falsos; la pausa es cero para
    // que los tests no duerman.
    fn ok_round() -> EnableAdbReport {
        EnableAdbReport {
            results: Vec::new(),
        }
    }

    #[test]
    fn rapid_mode_cap_is_10() {
        assert_eq!(MAX_ENABLE_ADB_ROUNDS, 10);
    }

    #[test]
    fn rapid_rounds_stop_when_adb_appears() {
        use std::cell::Cell;
        let calls = Cell::new(0usize);
        let mut run_round = || {
            calls.set(calls.get() + 1);
            Ok(ok_round())
        };
        // El ADB "aparece" tras la tercera ronda.
        let mut check_adb = || calls.get() >= 3;
        let mut seen_rounds = Vec::new();
        let mut on_round = |round: u8| seen_rounds.push(round);
        let report = run_enable_adb_rounds(
            &mut run_round,
            &mut check_adb,
            Duration::from_millis(0),
            MAX_ENABLE_ADB_ROUNDS,
            &mut on_round,
        );
        assert_eq!(report.rounds_done, 3);
        assert_eq!(report.rounds.len(), 3);
        assert!(report.adb_appeared);
        assert!(!report.transport_failed);
        assert_eq!(seen_rounds, vec![1, 2, 3]);
    }

    #[test]
    fn rapid_rounds_stop_at_cap_when_adb_never_appears() {
        let mut run_round = || Ok(ok_round());
        let mut check_adb = || false;
        let mut no_progress = |_round: u8| {};
        let report = run_enable_adb_rounds(
            &mut run_round,
            &mut check_adb,
            Duration::from_millis(0),
            MAX_ENABLE_ADB_ROUNDS,
            &mut no_progress,
        );
        // El tope se respeta: nunca más de 10 rondas.
        assert_eq!(report.rounds_done, MAX_ENABLE_ADB_ROUNDS as usize);
        assert_eq!(report.rounds.len(), MAX_ENABLE_ADB_ROUNDS as usize);
        assert!(!report.adb_appeared);
        assert!(!report.transport_failed);
        assert!(report.error.is_none());
    }

    #[test]
    fn rapid_rounds_stop_on_transport_failure() {
        use std::cell::Cell;
        let calls = Cell::new(0usize);
        let mut run_round = || {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                Err(ChannelError::Usb("Access is denied".to_string()))
            } else {
                Ok(ok_round())
            }
        };
        let mut check_adb = || false;
        let mut no_progress = |_round: u8| {};
        let report = run_enable_adb_rounds(
            &mut run_round,
            &mut check_adb,
            Duration::from_millis(0),
            MAX_ENABLE_ADB_ROUNDS,
            &mut no_progress,
        );
        // Se devuelve lo hecho hasta ahí (1 ronda) y el
        // llamador decide si reabre el puerto; no se sigue.
        assert_eq!(report.rounds_done, 1);
        assert!(!report.adb_appeared);
        assert!(report.transport_failed);
        assert!(report.error.is_some());
    }

    #[test]
    fn rapid_rounds_stop_on_non_transport_error_without_transport_flag() {
        let mut run_round = || {
            Err(ChannelError::Protocol(
                "run probe_test_mode() first".to_string(),
            ))
        };
        let mut check_adb = || false;
        let mut no_progress = |_round: u8| {};
        let report = run_enable_adb_rounds(
            &mut run_round,
            &mut check_adb,
            Duration::from_millis(0),
            MAX_ENABLE_ADB_ROUNDS,
            &mut no_progress,
        );
        assert_eq!(report.rounds_done, 0);
        assert!(!report.transport_failed);
        assert!(report.error.is_some());
    }

    /// El nombre amistoso de Windows manda en la etiqueta:
    /// es el que trae el #N y el COM#, como lo muestra el
    /// Administrador de dispositivos.
    #[test]
    fn candidate_display_prefers_friendly_name() {
        let candidate = SerialCandidate {
            port_name: "COM6".to_string(),
            vid: Some(0x04e8),
            pid: Some(0x685d),
            manufacturer: Some("SAMSUNG".to_string()),
            product: Some("SAMSUNG Mobile USB Modem".to_string()),
            friendly_name: Some("SAMSUNG Mobile USB Modem #4 (COM6)".to_string()),
            score: 4,
        };
        assert_eq!(candidate.display(), "SAMSUNG Mobile USB Modem #4 (COM6)");
    }

    /// Sin nombre amistoso (fuera de Windows o SetupAPI sin
    /// respuesta), la etiqueta es puerto + producto, sin
    /// inventar ningún #N.
    #[test]
    fn candidate_display_falls_back_to_product() {
        let candidate = SerialCandidate {
            port_name: "COM6".to_string(),
            vid: Some(0x04e8),
            pid: Some(0x685d),
            manufacturer: Some("SAMSUNG".to_string()),
            product: Some("SAMSUNG Mobile USB Modem".to_string()),
            friendly_name: None,
            score: 4,
        };
        assert_eq!(candidate.display(), "COM6 · SAMSUNG Mobile USB Modem");
    }

    /// Sin producto ni nombre amistoso queda solo el puerto.
    #[test]
    fn candidate_display_without_product_is_port_only() {
        let candidate = SerialCandidate {
            port_name: "COM6".to_string(),
            vid: None,
            pid: None,
            manufacturer: None,
            product: None,
            friendly_name: None,
            score: 4,
        };
        assert_eq!(candidate.display(), "COM6");
    }

    /// El COM se saca del sufijo "(COMn)" del nombre amistoso.
    #[test]
    fn com_from_friendly_name_parses_com_number() {
        assert_eq!(
            com_from_friendly_name("SAMSUNG Mobile USB Modem #4 (COM6)"),
            Some("COM6".to_string())
        );
        assert_eq!(
            com_from_friendly_name("Some Device (COM10)"),
            Some("COM10".to_string())
        );
        assert_eq!(com_from_friendly_name("No port here"), None);
        assert_eq!(com_from_friendly_name("Weird (COM)"), None);
    }
}
