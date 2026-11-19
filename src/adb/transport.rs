// transport.rs — transporte ADB enchufable (CLI vs USB propio).
//
// Los consumidores de ADB (bypass FRP, info por ADB, shell,
// listar, consola) no hablan con un transporte concreto: hablan
// con el trait `AdbShell` a través del enum `AdbTransport`.
// El camino PRINCIPAL es el CLI (adb.exe, embebido o instalado):
// en el PC de Lachi el USB propio no puede reclamar la interfaz
// ADB (driver de Samsung, "incompatible driver"), mientras que
// adb.exe funciona por AdbWinApi.dll → AdbWinUsbApi.dll. El USB
// propio queda como RESPALDO detrás de la misma interfaz: es el
// único camino sin adb.exe, y el módulo de test lo necesita para
// comparar. Si el testeo demuestra que el USB no funciona en
// ningún lado, borrarlo es una eliminación limpia: se quitan
// adb/mod.rs (conexión), adb/auth.rs, adb/sync.rs, adb/sync2.rs,
// la variante `AdbTransport::Usb` y la rama de respaldo de
// `open_adb_shell`; el resto no cambia.
//
// Cadena de apertura (`open_adb_shell`, con registro en `log`):
//   1. CLI: adb.exe (embebido, si no instalado) + `adb devices`
//      buscando la serie; sonda con `shell echo`.
//   2. USB propio: connect_with_auth_by_id (con la clave RSA).
//   3. Recuperación AUTOMÁTICA (sin paso manual): si hay
//      adb.exe, `adb kill-server` + `adb start-server` y se
//      reintenta el CLI una vez y el USB una vez.
// Si todo falla, Err con el motivo combinado.

use std::time::Duration;

use nusb::DeviceId;

use crate::adb::auth::AdbKey;
use crate::adb::cli::{self, AdbLocation, CliDeviceState, CliShell};
use crate::adb::{AdbAuthOptions, AdbConnection};
use crate::core::bulk_channel::ChannelError;

/// Lo mínimo que necesita un consumidor de ADB: correr un
/// comando shell y leer su salida. La shell v1 no da exit
/// code: salida vacía es lo normal en los comandos de settings.
pub trait AdbShell {
    fn shell(&mut self, command: &str) -> Result<String, ChannelError>;

    /// Shell con timeout: por defecto ignora el timeout y llama
    /// a shell() (el CLI ya tiene su propio timeout por
    /// llamada); el USB propio lo implementa con su timeout.
    fn shell_with_timeout(
        &mut self,
        command: &str,
        _timeout: Duration,
    ) -> Result<String, ChannelError> {
        self.shell(command)
    }
}

impl AdbShell for AdbConnection {
    fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
        AdbConnection::shell(self, command)
    }

    fn shell_with_timeout(
        &mut self,
        command: &str,
        timeout: Duration,
    ) -> Result<String, ChannelError> {
        AdbConnection::shell_with_timeout(self, command, timeout)
    }
}

/// Transporte ADB concreto, detrás del trait AdbShell. El
/// consumidor no sabe (ni le importa) cuál está usando; el
/// registro dice cuál funcionó (`AdbVia`).
pub enum AdbTransport {
    /// adb.exe por subprocess (camino principal).
    Cli(CliShell),
    /// USB propio en Rust por nusb (respaldo).
    Usb(AdbConnection),
}

impl AdbShell for AdbTransport {
    fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
        match self {
            AdbTransport::Cli(shell) => shell.shell(command),
            AdbTransport::Usb(connection) => connection.shell(command),
        }
    }

    fn shell_with_timeout(
        &mut self,
        command: &str,
        timeout: Duration,
    ) -> Result<String, ChannelError> {
        match self {
            AdbTransport::Cli(shell) => shell.shell_with_timeout(command, timeout),
            AdbTransport::Usb(connection) => {
                connection.shell_with_timeout(command, timeout)
            }
        }
    }
}

/// Por qué vía se abrió la shell (para el registro).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdbVia {
    Cli,
    Usb,
}

impl AdbVia {
    pub fn label(self) -> &'static str {
        match self {
            AdbVia::Cli => "adb.exe",
            AdbVia::Usb => "USB propio",
        }
    }
}

/// Una shell ADB abierta por alguna vía, con su serie.
pub struct OpenedAdbShell {
    pub shell: AdbTransport,
    pub via: AdbVia,
    pub serial: String,
}

/// Abre una shell ADB para el equipo dado, con la cadena
/// completa (CLI primero, USB de respaldo, recuperación
/// automática con kill-server/start-server + reintento).
/// `serial_hint` es la serie del equipo (del listado USB), si
/// se conoce: el CLI la usa para elegir el equipo en
/// `adb devices`. `key` es la clave RSA del host (solo la usa
/// el USB propio; el CLI no la necesita). Cada intento queda
/// registrado en `log` (el llamador pasa su logger: el canal
/// del job en la GUI, clog! en consola).
pub fn open_adb_shell(
    device_id: DeviceId,
    serial_hint: &str,
    key: Option<&AdbKey>,
    log: &mut dyn FnMut(&str),
) -> Result<OpenedAdbShell, ChannelError> {
    // 1. CLI primero.
    match try_cli(serial_hint, log) {
        Ok(opened) => return Ok(opened),
        Err(error) => log(&format!("ADB por adb.exe falló: {error}")),
    }
    // 2. USB propio de respaldo.
    match try_usb(device_id, key, log) {
        Ok(opened) => return Ok(opened),
        Err(error) => log(&format!("ADB por USB propio falló: {error}")),
    }
    // 3. Recuperación automática: reiniciar el servidor adb y
    // reintentar una vez por vía. Sin adb.exe no hay nada que
    // reiniciar: el fallo queda como está.
    let Some(location) = cli::find_adb() else {
        return Err(ChannelError::NotFound(
            "sin ADB: ni adb.exe (embebido o instalado) ni USB propio pudieron conectar"
                .to_string(),
        ));
    };
    log("recuperación automática de ADB: adb kill-server + start-server y reintento...");
    if let Err(error) = cli::kill_server(&location.adb) {
        log(&format!("adb kill-server falló: {error}"));
    }
    if let Err(error) = cli::start_server(&location.adb) {
        log(&format!("adb start-server falló: {error}"));
        return Err(ChannelError::Usb(format!(
            "sin ADB tras reiniciar el servidor: {error}"
        )));
    }
    match try_cli(serial_hint, log) {
        Ok(opened) => return Ok(opened),
        Err(error) => log(&format!("ADB por adb.exe tras reinicio falló: {error}")),
    }
    match try_usb(device_id, key, log) {
        Ok(opened) => return Ok(opened),
        Err(error) => log(&format!("ADB por USB propio tras reinicio falló: {error}")),
    }
    Err(ChannelError::NotFound(
        "sin ADB: ni adb.exe ni USB propio conectaron, ni tras reiniciar el servidor"
            .to_string(),
    ))
}

/// Intento por CLI: localiza adb.exe, lista equipos y sonda la
/// serie con un `shell echo`. La serie debe estar en estado
/// `device`; `unauthorized`/`offline` se informan como tal.
fn try_cli(serial_hint: &str, log: &mut dyn FnMut(&str)) -> Result<OpenedAdbShell, ChannelError> {
    let location = cli::find_adb().ok_or_else(|| {
        ChannelError::NotFound("no hay adb.exe (ni embebido ni instalado)".to_string())
    })?;
    log(&format!(
        "ADB por adb.exe ({}) ...",
        location.source.label()
    ));
    try_cli_with(&location, serial_hint)
}

/// Intento por CLI con un adb.exe ya localizado (lo usa el
/// módulo de test para probar el embebido y el instalado por
/// separado).
pub fn try_cli_with(
    location: &AdbLocation,
    serial_hint: &str,
) -> Result<OpenedAdbShell, ChannelError> {
    let devices = cli::devices(&location.adb)?;
    let serial = pick_cli_serial(&devices, serial_hint).ok_or_else(|| {
        ChannelError::NotFound(format!(
            "adb devices no lista '{}' en estado device ({} equipo(s) listado(s))",
            if serial_hint.is_empty() {
                "(sin serie)"
            } else {
                serial_hint
            },
            devices.len()
        ))
    })?;
    let mut shell = CliShell::new(location.adb.clone(), serial.clone());
    // Sonda: si el shell no responde, no es una shell usable.
    let probe = shell.shell("echo aleja-ok")?;
    if !probe.contains("aleja-ok") {
        return Err(ChannelError::Protocol(format!(
            "adb shell echo no devolvió lo esperado en {serial}"
        )));
    }
    Ok(OpenedAdbShell {
        shell: AdbTransport::Cli(shell),
        via: AdbVia::Cli,
        serial,
    })
}

/// Elige la serie en `adb devices`: la pista si está en estado
/// `device`; si no hay pista, la primera en estado `device`.
/// Si la pista existe pero no está en `device` (unauthorized /
/// offline), se informa el estado en el error del llamador:
/// aquí se devuelve None y el llamador registra el listado.
fn pick_cli_serial(
    devices: &[cli::CliDevice],
    serial_hint: &str,
) -> Option<String> {
    if !serial_hint.is_empty() {
        if devices.iter().any(|device| {
            device.serial == serial_hint && device.state == CliDeviceState::Device
        }) {
            return Some(serial_hint.to_string());
        }
        return None;
    }
    devices
        .iter()
        .find(|device| device.state == CliDeviceState::Device)
        .map(|device| device.serial.clone())
}

/// Intento por USB propio, con autenticación RSA si hay clave.
fn try_usb(
    device_id: DeviceId,
    key: Option<&AdbKey>,
    log: &mut dyn FnMut(&str),
) -> Result<OpenedAdbShell, ChannelError> {
    let Some(key) = key else {
        return Err(ChannelError::Auth(
            "sin clave RSA del host para el USB propio".to_string(),
        ));
    };
    log("ADB por USB propio (nusb) ...");
    let connection = AdbConnection::connect_with_auth_by_id(
        device_id,
        key,
        AdbAuthOptions::default(),
    )?;
    let serial = connection.device.serial_number.clone().unwrap_or_default();
    Ok(OpenedAdbShell {
        shell: AdbTransport::Usb(connection),
        via: AdbVia::Usb,
        serial,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adb::cli::CliDevice;

    fn device(serial: &str, state: CliDeviceState) -> CliDevice {
        CliDevice {
            serial: serial.to_string(),
            state,
        }
    }

    #[test]
    fn pick_cli_serial_prefers_hint_when_connected() {
        let devices = vec![
            device("AAA", CliDeviceState::Device),
            device("BBB", CliDeviceState::Device),
        ];
        assert_eq!(
            pick_cli_serial(&devices, "BBB").as_deref(),
            Some("BBB")
        );
    }

    #[test]
    fn pick_cli_serial_rejects_hint_when_unauthorized() {
        let devices = vec![device("AAA", CliDeviceState::Unauthorized)];
        assert_eq!(pick_cli_serial(&devices, "AAA"), None);
    }

    #[test]
    fn pick_cli_serial_first_connected_without_hint() {
        let devices = vec![
            device("AAA", CliDeviceState::Offline),
            device("BBB", CliDeviceState::Device),
        ];
        assert_eq!(
            pick_cli_serial(&devices, "").as_deref(),
            Some("BBB")
        );
    }

    #[test]
    fn pick_cli_serial_none_when_nothing_connected() {
        let devices = vec![device("AAA", CliDeviceState::Unauthorized)];
        assert_eq!(pick_cli_serial(&devices, ""), None);
        assert!(pick_cli_serial(&[], "").is_none());
    }
}
