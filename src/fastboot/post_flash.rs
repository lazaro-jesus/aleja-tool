//! Diagnóstico post-flash por Fastboot (opt-in, fail-soft).
//!
//! Tras flashear (p. ej. un boot parcheado), lo único que
//! confirma qué arrancó es el propio teléfono ya en sistema:
//! la compilación (`ro.build.display.id`), el slot activo
//! (`ro.boot.slot_suffix`, que además dice si hubo fallback
//! al otro slot) y el kernel real (`uname -r`).
//!
//! El diagnóstico reinicia a sistema, espera al equipo por
//! ADB (hasta 120 s) y lee los tres valores por `adb shell`.
//! NUNCA convierte un flash bueno en un fallo: si ADB no
//! aparece, el equipo no está autorizado o una lectura falla,
//! solo deja un aviso en el log y el job termina como flash
//! completado.
//!
//! Reutiliza los helpers de `adb::cli` (`devices`,
//! `pick_device_serial`, `reconnect_offline`,
//! `shell_with_timeout`): aquí solo está la espera con
//! sondeo, el parseo de las salidas y la orquestación.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::adb::cli::{self, CliDevice, CliDeviceState};
use crate::core::cancel::cancel_requested;
use crate::fastboot::FastbootCli;
use crate::fastboot::FastbootRebootMode;

/// Espera máxima al equipo por ADB tras el reinicio a
/// sistema (el arranque completo suele tardar 30-90 s).
pub const POST_FLASH_ADB_WAIT: Duration = Duration::from_secs(120);

/// Pausa entre sondeos de `adb devices` durante la espera.
const POST_FLASH_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Tiempo máximo de cada lectura por ADB (`getprop`/`uname`).
const POST_FLASH_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Los tres valores que confirman qué arrancó tras el flash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostFlashDiagnosis {
    /// `ro.build.display.id` (p. ej. W1VKS36H.9-12-12-2-1).
    pub display_id: Option<String>,
    /// `ro.boot.slot_suffix` (`_a` / `_b`).
    pub slot_suffix: Option<String>,
    /// `uname -r` (versión del kernel que corre).
    pub kernel_release: Option<String>,
}

impl PostFlashDiagnosis {
    /// Líneas para el log del job: los tres valores, o
    /// "no se pudo leer" donde falte uno.
    pub fn describe(&self) -> Vec<String> {
        vec![
            format!(
                "Build: {}",
                self.display_id.as_deref().unwrap_or("no se pudo leer")
            ),
            format!(
                "Slot: {}",
                self.slot_suffix.as_deref().unwrap_or("no se pudo leer")
            ),
            format!(
                "Kernel: {}",
                self.kernel_release.as_deref().unwrap_or("no se pudo leer")
            ),
        ]
    }

    /// ¿Se leyeron los tres valores?
    pub fn is_complete(&self) -> bool {
        self.display_id.is_some() && self.slot_suffix.is_some() && self.kernel_release.is_some()
    }
}

/// Por qué no se pudo correr el diagnóstico. Cada motivo
/// lleva su aviso para el log (ver `warning()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostFlashSkipReason {
    /// No hay adb.exe (ni incluido ni instalado).
    NoAdb,
    /// Stop pedido durante la espera.
    Cancelled,
    /// El equipo no apareció por ADB en el tiempo de espera.
    NotSeen,
    /// Apareció como `unauthorized`: falta aceptar el diálogo
    /// "Allow USB debugging" en el teléfono.
    Unauthorized,
    /// Apareció como `offline` o `connecting` y no respondió
    /// ni con `adb reconnect offline`.
    Offline,
}

impl PostFlashSkipReason {
    /// Aviso para el log: dice qué pasó, qué hacer y que el
    /// flash sigue siendo válido (el diagnóstico nunca lo
    /// invalida).
    pub fn warning(&self) -> String {
        match self {
            PostFlashSkipReason::NoAdb => "AVISO: no hay adb.exe (ni incluido ni instalado): el diagnóstico post-flash no puede correr. El flash sigue siendo válido.".to_string(),
            PostFlashSkipReason::Cancelled => "AVISO: diagnóstico post-flash cancelado (Stop). El flash sigue siendo válido.".to_string(),
            PostFlashSkipReason::NotSeen => "AVISO: el equipo no apareció por ADB en 120 s: el diagnóstico no se pudo correr. Si la depuración USB no está activada en el equipo, ADB no puede conectar. El flash sigue siendo válido.".to_string(),
            PostFlashSkipReason::Unauthorized => "AVISO: el equipo apareció por ADB como unauthorized: falta aceptar \"Allow USB debugging\" en el teléfono. El diagnóstico no se pudo correr. El flash sigue siendo válido.".to_string(),
            PostFlashSkipReason::Offline => "AVISO: el equipo apareció por ADB como offline o connecting y no respondió (se probó adb reconnect offline). El diagnóstico no se pudo correr. El flash sigue siendo válido.".to_string(),
        }
    }
}

/// Resultado de un sondeo de `adb devices` para el equipo
/// que se espera tras el reinicio.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Probe {
    /// El equipo está en estado `device`: serie efectiva
    /// (la pedida, o la única autorizada si no se dio pista).
    Ready(String),
    /// El equipo se ve pero no está usable todavía (offline,
    /// unauthorized, recovery...): se sigue esperando.
    Seen(CliDeviceState),
    /// El equipo no aparece en la lista.
    NotSeen,
}

/// Decide qué dice un sondeo de `adb devices` sobre el
/// equipo esperado. Función pura: sin adb, testeable.
fn probe_devices(listed: &[CliDevice], serial_hint: &str) -> Probe {
    if !serial_hint.is_empty() {
        return match listed.iter().find(|device| device.serial == serial_hint) {
            Some(device) if device.state == CliDeviceState::Device => {
                Probe::Ready(device.serial.clone())
            }
            Some(device) => Probe::Seen(device.state.clone()),
            None => Probe::NotSeen,
        };
    }
    // Sin pista de serie: solo vale si hay exactamente un
    // equipo autorizado (con varios, no se adivina cuál es
    // el que se acaba de flashear).
    let authorized: Vec<&CliDevice> = listed
        .iter()
        .filter(|device| device.state == CliDeviceState::Device)
        .collect();
    match authorized.as_slice() {
        [only] => Probe::Ready(only.serial.clone()),
        [] => {
            // ¿Se ve algo (aunque no usable)? Sirve para el
            // aviso final (offline/unauthorized).
            match listed.first() {
                Some(device) => Probe::Seen(device.state.clone()),
                None => Probe::NotSeen,
            }
        }
        _ => Probe::NotSeen,
    }
}

/// Espera a que el equipo aparezca por ADB en estado
/// `device`. Sondea `adb devices` cada 2 s hasta el plazo;
/// si el equipo se ve `offline` o `connecting`, prueba
/// `adb reconnect offline` en cada sondeo (patrón de transport.rs). Si se
/// pide Stop, se aborta la espera. Devuelve la serie
/// efectiva o el motivo por el que no se pudo esperar más.
pub fn wait_for_adb_device(
    adb: &Path,
    serial_hint: &str,
    timeout: Duration,
) -> Result<String, PostFlashSkipReason> {
    let deadline = Instant::now() + timeout;
    let mut last_seen: Option<CliDeviceState> = None;
    loop {
        if cancel_requested() {
            return Err(PostFlashSkipReason::Cancelled);
        }
        if let Ok(listed) = cli::devices(adb) {
            match probe_devices(&listed, serial_hint) {
                Probe::Ready(serial) => return Ok(serial),
                Probe::Seen(state) => {
                    if state.is_reconnectable() {
                        let _ = cli::reconnect_offline(adb, serial_hint);
                    }
                    last_seen = Some(state);
                }
                Probe::NotSeen => {}
            }
        }
        // `adb devices` puede tardar hasta su propio límite
        // si el servidor no responde: el plazo manda igual.
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(POST_FLASH_POLL_INTERVAL);
    }
    Err(skip_reason_for_last_seen(last_seen))
}

/// Motivo de salto por el último estado visto del equipo:
/// unauthorized y offline/connecting (con reconnect probado)
/// tienen aviso propio; cualquier otro estado visto (o
/// ninguno) es NotSeen.
fn skip_reason_for_last_seen(last_seen: Option<CliDeviceState>) -> PostFlashSkipReason {
    match last_seen {
        Some(CliDeviceState::Unauthorized) => PostFlashSkipReason::Unauthorized,
        Some(state) if state.is_reconnectable() => PostFlashSkipReason::Offline,
        _ => PostFlashSkipReason::NotSeen,
    }
}

/// Parseo de la salida de un `getprop` o de `uname -r`:
/// trim; vacío = ausente. Las salidas de adb terminan en
/// salto de línea (y a veces en \r\n).
pub fn parse_post_flash_value(output: &str) -> Option<String> {
    let value = output.trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Lee un valor por `adb shell` con límite de tiempo. Un
/// fallo (salida no cero, timeout, equipo desconectado) es
/// None: el llamador lo registra como aviso y sigue con los
/// demás valores.
fn read_value(adb: &Path, serial: &str, command: &str) -> Option<String> {
    cli::shell_with_timeout(adb, serial, command, POST_FLASH_READ_TIMEOUT)
        .ok()
        .and_then(|output| parse_post_flash_value(&output))
}

/// Lee los tres valores del diagnóstico por `adb shell`.
/// Cada lectura es independiente: si una falla, las demás
/// se intentan igual.
fn read_diagnosis(adb: &Path, serial: &str, log: &mut dyn FnMut(&str)) -> PostFlashDiagnosis {
    let mut diagnosis = PostFlashDiagnosis::default();
    diagnosis.display_id = read_value(adb, serial, "getprop ro.build.display.id");
    if diagnosis.display_id.is_none() {
        log("AVISO: no se pudo leer ro.build.display.id por ADB.");
    }
    diagnosis.slot_suffix = read_value(adb, serial, "getprop ro.boot.slot_suffix");
    if diagnosis.slot_suffix.is_none() {
        log("AVISO: no se pudo leer ro.boot.slot_suffix por ADB.");
    }
    diagnosis.kernel_release = read_value(adb, serial, "uname -r");
    if diagnosis.kernel_release.is_none() {
        log("AVISO: no se pudo leer uname -r por ADB.");
    }
    diagnosis
}

/// Diagnóstico completo tras un flash: reinicia a sistema,
/// espera al equipo por ADB (hasta 120 s) y lee build, slot
/// y kernel. Escribe todo en el log y NUNCA devuelve Err:
/// el flash ya está hecho y el diagnóstico no lo invalida.
/// `serial` es la serie Fastboot del equipo flasheado (la
/// serie ADB tras el reinicio suele ser la misma).
pub fn diagnose_after_flash(connection: &mut FastbootCli, serial: &str, log: &mut dyn FnMut(&str)) {
    log("Diagnóstico post-flash: reiniciando a sistema...");
    if let Err(error) = connection.reboot(FastbootRebootMode::System) {
        log(&format!(
            "AVISO: no se pudo reiniciar a sistema ({error}): el diagnóstico no puede correr. El flash sigue siendo válido."
        ));
        return;
    }
    let Some(location) = cli::find_adb() else {
        log(&PostFlashSkipReason::NoAdb.warning());
        return;
    };
    log(&format!(
        "Diagnóstico post-flash: esperando al equipo por ADB (hasta {} s)...",
        POST_FLASH_ADB_WAIT.as_secs()
    ));
    let effective_serial = match wait_for_adb_device(&location.adb, serial, POST_FLASH_ADB_WAIT) {
        Ok(effective_serial) => effective_serial,
        Err(reason) => {
            log(&reason.warning());
            return;
        }
    };
    log("Diagnóstico post-flash: equipo por ADB, leyendo build, slot y kernel...");
    let diagnosis = read_diagnosis(&location.adb, &effective_serial, log);
    log("Diagnóstico post-flash:");
    for line in diagnosis.describe() {
        log(&line);
    }
    if !diagnosis.is_complete() {
        log("AVISO: el diagnóstico quedó incompleto (algún valor no se pudo leer). El flash sigue siendo válido.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli_device(serial: &str, state: CliDeviceState) -> CliDevice {
        CliDevice {
            serial: serial.to_string(),
            state,
        }
    }

    #[test]
    fn parse_post_flash_value_trims_and_empty_is_absent() {
        assert_eq!(
            parse_post_flash_value("W1VKS36H.9-12-12-2-1\n"),
            Some("W1VKS36H.9-12-12-2-1".to_string())
        );
        assert_eq!(parse_post_flash_value("_b\r\n"), Some("_b".to_string()));
        assert_eq!(
            parse_post_flash_value("5.15.189-android13-8-00018-g9c82b71884fd-ab14885418\n"),
            Some("5.15.189-android13-8-00018-g9c82b71884fd-ab14885418".to_string())
        );
        assert_eq!(parse_post_flash_value(""), None);
        assert_eq!(parse_post_flash_value("\n"), None);
        assert_eq!(parse_post_flash_value("   \r\n"), None);
        // Espacios internos se conservan.
        assert_eq!(
            parse_post_flash_value("  W1VKS36H.9-12-12-2-1  \n"),
            Some("W1VKS36H.9-12-12-2-1".to_string())
        );
    }

    #[test]
    fn diagnosis_describe_shows_values_or_missing() {
        let full = PostFlashDiagnosis {
            display_id: Some("W1VKS36H.9-12-12-2-1".to_string()),
            slot_suffix: Some("_b".to_string()),
            kernel_release: Some("5.15.189-android13-8".to_string()),
        };
        assert!(full.is_complete());
        assert_eq!(
            full.describe(),
            vec![
                "Build: W1VKS36H.9-12-12-2-1".to_string(),
                "Slot: _b".to_string(),
                "Kernel: 5.15.189-android13-8".to_string(),
            ]
        );
        let partial = PostFlashDiagnosis {
            display_id: None,
            slot_suffix: Some("_a".to_string()),
            kernel_release: None,
        };
        assert!(!partial.is_complete());
        assert_eq!(
            partial.describe(),
            vec![
                "Build: no se pudo leer".to_string(),
                "Slot: _a".to_string(),
                "Kernel: no se pudo leer".to_string(),
            ]
        );
        assert!(!PostFlashDiagnosis::default().is_complete());
    }

    #[test]
    fn skip_reason_warnings_say_what_to_do_and_flash_stays_valid() {
        for reason in [
            PostFlashSkipReason::NoAdb,
            PostFlashSkipReason::Cancelled,
            PostFlashSkipReason::NotSeen,
            PostFlashSkipReason::Unauthorized,
            PostFlashSkipReason::Offline,
        ] {
            let warning = reason.warning();
            assert!(
                warning.contains("El flash sigue siendo válido"),
                "falta la garantía fail-soft en: {warning}"
            );
        }
        assert!(PostFlashSkipReason::NotSeen
            .warning()
            .contains("depuración USB"));
        assert!(PostFlashSkipReason::Unauthorized
            .warning()
            .contains("Allow USB debugging"));
        assert!(PostFlashSkipReason::Offline
            .warning()
            .contains("reconnect offline"));
    }

    #[test]
    fn probe_devices_with_serial_hint() {
        let listed = vec![
            cli_device("ABC123", CliDeviceState::Device),
            cli_device("XYZ999", CliDeviceState::Offline),
        ];
        assert_eq!(
            probe_devices(&listed, "ABC123"),
            Probe::Ready("ABC123".to_string())
        );
        assert_eq!(
            probe_devices(&listed, "XYZ999"),
            Probe::Seen(CliDeviceState::Offline)
        );
        assert_eq!(probe_devices(&listed, "NOPE"), Probe::NotSeen);
        assert_eq!(probe_devices(&[], "ABC123"), Probe::NotSeen);
        let unauthorized = vec![cli_device("ABC123", CliDeviceState::Unauthorized)];
        assert_eq!(
            probe_devices(&unauthorized, "ABC123"),
            Probe::Seen(CliDeviceState::Unauthorized)
        );
    }

    #[test]
    fn probe_devices_without_hint_needs_exactly_one_authorized() {
        let single = vec![cli_device("ABC123", CliDeviceState::Device)];
        assert_eq!(
            probe_devices(&single, ""),
            Probe::Ready("ABC123".to_string())
        );
        let two = vec![
            cli_device("ABC123", CliDeviceState::Device),
            cli_device("DEF456", CliDeviceState::Device),
        ];
        assert_eq!(probe_devices(&two, ""), Probe::NotSeen);
        assert_eq!(probe_devices(&[], ""), Probe::NotSeen);
        let only_offline = vec![cli_device("ABC123", CliDeviceState::Offline)];
        assert_eq!(
            probe_devices(&only_offline, ""),
            Probe::Seen(CliDeviceState::Offline)
        );
    }

    #[test]
    fn connecting_device_is_seen_and_maps_to_offline_skip_reason() {
        // Descubrimiento de Lachi, 2026-12-10: un equipo en
        // `connecting` se recupera con `adb reconnect offline`,
        // igual que uno offline.
        let connecting = CliDeviceState::Other("connecting".to_string());
        let listed = vec![cli_device("LMK4104TIJR4IVYD79", connecting.clone())];
        assert_eq!(
            probe_devices(&listed, "LMK4104TIJR4IVYD79"),
            Probe::Seen(connecting.clone())
        );
        assert_eq!(
            skip_reason_for_last_seen(Some(connecting)),
            PostFlashSkipReason::Offline
        );
        assert_eq!(
            skip_reason_for_last_seen(Some(CliDeviceState::Offline)),
            PostFlashSkipReason::Offline
        );
        assert_eq!(
            skip_reason_for_last_seen(Some(CliDeviceState::Unauthorized)),
            PostFlashSkipReason::Unauthorized
        );
        assert_eq!(
            skip_reason_for_last_seen(Some(CliDeviceState::Other("sideload".to_string()))),
            PostFlashSkipReason::NotSeen
        );
        assert_eq!(
            skip_reason_for_last_seen(None),
            PostFlashSkipReason::NotSeen
        );
    }
}
