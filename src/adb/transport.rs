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
