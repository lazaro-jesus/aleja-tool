//! Shell ADB ejecutada exclusivamente mediante `adb.exe`.

use crate::adb::cli::{self, CliShell};
use crate::core::bulk_channel::ChannelError;

/// Interfaz compartida por los flujos que ejecutan comandos shell ADB.
pub trait AdbShell {
    fn shell(&mut self, command: &str) -> Result<String, ChannelError>;
    fn shell_with_timeout(
        &mut self,
        command: &str,
        timeout: std::time::Duration,
    ) -> Result<String, ChannelError>;
}

/// Shell CLI abierta para un dispositivo y su serie ADB.
pub struct OpenedAdbShell {
    pub shell: CliShell,
    pub serial: String,
}

/// Abre una shell con `adb.exe`, reiniciando el servidor y reintentando
/// una vez si la primera conexión falla.
pub fn open_adb_shell(
    serial_hint: &str,
    log: &mut dyn FnMut(&str),
) -> Result<OpenedAdbShell, ChannelError> {
    match try_cli(serial_hint, log) {
        Ok(opened) => return Ok(opened),
        Err(error) => log(&format!("ADB por adb.exe falló: {error}")),
    }

    let location = cli::find_adb().ok_or_else(|| {
        ChannelError::NotFound("no hay adb.exe incluido ni instalado".to_string())
    })?;
    // Un equipo en estado offline o connecting se recupera
    // con `adb reconnect offline`, sin reiniciar el servidor
    // (descubrimiento de Lachi, 2026-12-02 para offline y
    // 2026-12-10 para connecting). Solo se intenta si
    // `adb devices` lista algún equipo en uno de esos estados;
    // a veces hace falta más de una vez, así que se reintenta
    // hasta 5 veces y solo entonces se pasa a kill-server +
    // start-server.
    if let Ok(devices) = cli::devices(&location.adb) {
        if cli::has_reconnectable_device(&devices) {
            log("ADB: hay equipo(s) offline o connecting, probando adb reconnect offline (hasta 5 intentos)...");
            for attempt in 1..=5 {
                if let Err(error) = cli::reconnect_offline(&location.adb, serial_hint) {
                    log(&format!("adb reconnect offline falló: {error}"));
                    break;
                }
                // El equipo tarda un momento en re-enumerar.
                std::thread::sleep(std::time::Duration::from_secs(1));
                // ¿Sigue offline o connecting el equipo que buscamos?
                let still_offline = cli::devices(&location.adb)
                    .map(|listed| {
                        listed.iter().any(|device| {
                            device.state.is_reconnectable()
                                && (serial_hint.is_empty() || device.serial == serial_hint)
                        })
                    })
                    .unwrap_or(true);
                if !still_offline {
                    if let Ok(opened) = try_cli(serial_hint, log) {
                        return Ok(opened);
                    }
                    break;
                }
                if attempt < 5 {
                    log(&format!(
                        "ADB: el equipo sigue offline o connecting tras el intento {attempt}/5, reintentando..."
                    ));
                }
            }
            log("ADB: el equipo sigue offline o connecting tras 5 intentos, pasando a kill-server...");
        }
    }
    log("recuperación automática de ADB: adb kill-server + start-server y reintento...");
    if let Err(error) = cli::kill_server(&location.adb) {
        log(&format!("adb kill-server falló: {error}"));
    }
    cli::start_server(&location.adb)?;
    try_cli(serial_hint, log)
}

fn try_cli(serial_hint: &str, log: &mut dyn FnMut(&str)) -> Result<OpenedAdbShell, ChannelError> {
    let location = cli::find_adb().ok_or_else(|| {
        ChannelError::NotFound("no hay adb.exe incluido ni instalado".to_string())
    })?;
    log(&format!(
        "ADB por adb.exe ({}) ...",
        location.source.label()
    ));
    let devices = cli::devices(&location.adb)?;
    let serial = cli::pick_device_serial(&devices, serial_hint).map_err(|error| match error {
        cli::DevicePickError::Ambiguous { count } => ChannelError::NotFound(format!(
            "hay {count} equipos ADB autorizados y no se indicó serie: selecciona el equipo antes de continuar"
        )),
        cli::DevicePickError::NotFound => ChannelError::NotFound(format!(
            "adb devices no lista '{}' en estado device ({} equipo(s) listado(s))",
            if serial_hint.is_empty() {
                "(sin serie)"
            } else {
                serial_hint
            },
            devices.len()
        )),
    })?;
    let mut shell = CliShell::new(location.adb, serial.clone());
    let probe = shell.shell("echo aleja-ok")?;
    if !probe.contains("aleja-ok") {
        return Err(ChannelError::Protocol(format!(
            "adb shell echo no devolvió lo esperado en {serial}"
        )));
    }
    Ok(OpenedAdbShell { shell, serial })
}
