#![allow(dead_code)]
// Fases 0-3: superficie pública sin cablear todavía a la
// GUI/consola (fase 4); los tests de cada módulo la ejercitan.
// xiaomi/miassistant/actions.rs — Acciones de Mi Assistant.
//
// Protocolo, endpoint y claves: MiForge / MiAssistantTool
// (Apache 2.0, https://github.com/MiForge/MiAssistantTool).
// Implementación propia en Rust, escrita desde cero a partir
// del protocolo; no se copió código ni comentarios de Python.
//
// Fases 0-1: solo Read Info (solo lectura, nada escribe en
// el teléfono). Fase 3: formats, reboots, shutdown, Get
// Minidump y Format FRP, todos vía `adb_cmd` sobre la
// conexión. Los formats destructivos (todos menos
// Format Cache) exigen confirmación explícita con un
// callback inyectable (la consola/GUI pedirá teclear YES
// en la fase 4; en tests se simula): sin confirmación no
// se envía nada al teléfono.
//
// Los reboots y el shutdown cierran la conexión como es
// de esperar: solo un error que solo puede aparecer
// DESPUÉS de enviar el comando (el canal se cerró sin
// respuesta, o no llegó ninguna tras los reintentos) se
// trata como éxito ("command sent, connection closed as
// expected"), no como fallo — igual que hace miasst. Un
// fallo ANTES de enviar (al abrir el servicio: timeout o
// error USB del OPEN) se propaga como error: no demuestra
// que el teléfono recibiera el comando. La cancelación
// del usuario sí se propaga como error.
//
// Format FRP: primero lee el MiToken del equipo con
// `getmitoken:` y luego envía
// `format-frp:<signedMiToken>` con el token que TECLEA EL
// USUARIO, recortado (sin espacios alrededor). El token
// firmado viene del servidor de Xiaomi y ALEJA no lo
// genera: la función solo lo pasa tal cual (recortado).
// Un token con un byte NUL es error antes de enviar nada:
// el NUL cortaría el nombre del servicio ADB al enviarlo
// y el teléfono vería otro servicio.
//
// Wipe EFS va en la última fase (confirmado por Lachi
// 2026-12-09, con confirmación YES y aviso de daño
// permanente); implementado abajo (`wipe_efs`).
//
// Testeabilidad: las acciones nuevas son genéricas sobre
// el trait mínimo `AdbCommand` (un solo método, el
// `adb_cmd`), que implementa `AdbConnection` y un fake en
// los tests con respuestas guionizadas. `get_info` /
// `read_info` siguen con la firma concreta de las fases
// 0-1.

use std::collections::HashMap;

use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;

use super::adb::AdbConnection;
use super::types::{DeviceInfo, MiAssistantError};

/// Aviso de Format Data: borra userdata.
pub const FORMAT_DATA_WARNING: &str = "This will erase all user data on the device.";
/// Aviso de Format Storage: borra el almacenamiento interno.
pub const FORMAT_STORAGE_WARNING: &str = "This will erase the internal storage (photos, files).";
/// Aviso de Format Data + Storage: borra userdata y el interno.
pub const FORMAT_DATA_STORAGE_WARNING: &str = "This will erase user data AND internal storage.";
/// Aviso de Wipe Data Storage: borra userdata y el interno.
pub const WIPE_DATA_STORAGE_WARNING: &str = "This will wipe user data and internal storage.";
/// Aviso de Wipe EFS: destruye el IMEI y la red de forma
/// permanente y sin vuelta atrás. No hay backup posible
/// desde este modo: una vez borrado el EFS, el teléfono
/// pierde su identidad de red para siempre.
pub const WIPE_EFS_WARNING: &str = "WARNING: This will permanently destroy the EFS partition: the IMEI and all mobile network identity are lost forever. The phone will never connect to a mobile network again, and there is no backup and no way back from this mode.";

/// Canal mínimo que necesita una acción: ejecutar un
/// servicio ADB (`adb_cmd`) y devolver su respuesta como
/// texto. Lo implementa `AdbConnection` (el canal real) y
/// un fake en los tests.
pub trait AdbCommand {
    /// Ejecuta un servicio ADB y devuelve su respuesta.
    fn run_adb_cmd(&mut self, service: &str) -> Result<String, MiAssistantError>;
}

impl AdbCommand for AdbConnection {
    fn run_adb_cmd(&mut self, service: &str) -> Result<String, MiAssistantError> {
        self.adb_cmd(service)
    }
}

/// Lee la información completa del equipo: los 11 campos
/// con `get<campo>:` más las propiedades del banner.
pub fn get_info(conn: &mut AdbConnection) -> Result<DeviceInfo, MiAssistantError> {
    let mut fields = HashMap::new();
    for field in DeviceInfo::FIELDS {
        let service = format!("get{field}:");
        let value = conn.adb_cmd(&service)?;
        fields.insert(field.to_string(), value);
    }
    Ok(DeviceInfo::from_fields(&fields, conn.banner()))
}

/// Read Info: lo mismo que `get_info` (nombre público de
/// la acción 1 de miasst).
pub fn read_info(conn: &mut AdbConnection) -> Result<DeviceInfo, MiAssistantError> {
    get_info(conn)
}

/// Un format destructivo: pide confirmación con el aviso
/// y, solo si el usuario confirma, envía el servicio.
/// Sin confirmación no se envía nada al teléfono.
fn confirmed_format<C: AdbCommand>(
    channel: &mut C,
    service: &str,
    warning: &str,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<String, MiAssistantError> {
    if !confirm(warning) {
        return Err(MiAssistantError::Cancelled(format!(
            "{service} cancelled by user: confirmation declined, nothing was sent to the phone."
        )));
    }
    channel.run_adb_cmd(service)
}

/// Format Data (acción 4 de miasst): borra userdata.
/// Exige confirmación explícita.
pub fn format_data<C: AdbCommand>(
    channel: &mut C,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<String, MiAssistantError> {
    confirmed_format(channel, "format-data:", FORMAT_DATA_WARNING, confirm)
}

/// Format Cache (acción 5 de miasst): borra la caché.
/// No es destructivo: no pide confirmación.
pub fn format_cache<C: AdbCommand>(channel: &mut C) -> Result<String, MiAssistantError> {
    channel.run_adb_cmd("format-cache:")
}

/// Format Storage (acción 6 de miasst): borra el
/// almacenamiento interno. Exige confirmación explícita.
pub fn format_storage<C: AdbCommand>(
    channel: &mut C,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<String, MiAssistantError> {
    confirmed_format(channel, "format-storage:", FORMAT_STORAGE_WARNING, confirm)
}

/// Format Data + Storage (acción 7 de miasst): borra
/// userdata Y el almacenamiento interno. Exige
/// confirmación explícita.
pub fn format_data_storage<C: AdbCommand>(
    channel: &mut C,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<String, MiAssistantError> {
    confirmed_format(
        channel,
        "format-data-storage:",
        FORMAT_DATA_STORAGE_WARNING,
        confirm,
    )
}

/// Wipe Data Storage (acción 9 de miasst): borra userdata
/// y el almacenamiento interno. Exige confirmación
/// explícita.
pub fn wipe_data_storage<C: AdbCommand>(
    channel: &mut C,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<String, MiAssistantError> {
    confirmed_format(
        channel,
        "wipe-data-storage:",
        WIPE_DATA_STORAGE_WARNING,
        confirm,
    )
}

/// Wipe EFS (acción 10 de miasst): borra la partición EFS.
/// Exige confirmación explícita.
///
/// RIESGO PERMANENTE: destruye el IMEI y la identidad de
/// red del teléfono de forma irreversible. El equipo no
/// volverá a conectarse nunca a ninguna red móvil, y desde
/// este modo no hay forma de hacer backup del EFS antes de
/// borrarlo. Solo se envía con confirmación explícita del
/// usuario (teclear YES en la consola/GUI); sin ella no se
/// envía nada al teléfono.
pub fn wipe_efs<C: AdbCommand>(
    channel: &mut C,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<String, MiAssistantError> {
    confirmed_format(channel, "wipe-efs:", WIPE_EFS_WARNING, confirm)
}

/// Un reboot o shutdown: el equipo cierra la conexión al
/// reiniciarse/apagarse, así que un error que solo puede
/// aparecer DESPUÉS de enviar el comando es éxito
/// ("command sent, connection closed as expected"), no un
/// fallo. En `adb_cmd` solo hay dos: el canal se cerró sin
/// respuesta y no llegó ninguna respuesta tras los
/// reintentos (ambos se construyen en el bucle de lectura,
/// después de que el OPEN con el comando saliera bien).
/// Cualquier otro error se propaga: un fallo al abrir o
/// enviar (p. ej. timeout o error USB del OPEN) no
/// demuestra que el teléfono recibiera el comando, así que
/// convertirlo en éxito mentiría ("Command sent" sin haber
/// enviado nada). Un error de transferencia al leer
/// tampoco se traga como éxito por lo mismo: en `adb_cmd`
/// no se distingue de un fallo del OPEN. La cancelación
/// del usuario sí se propaga como error. Si el teléfono
/// responde antes de cerrar, se devuelve su respuesta tal
/// cual.
fn reboot_command<C: AdbCommand>(
    channel: &mut C,
    service: &str,
) -> Result<String, MiAssistantError> {
    match channel.run_adb_cmd(service) {
        Ok(text) => Ok(text),
        Err(error) => {
            if cancel_requested() {
                return Err(MiAssistantError::Channel(ChannelError::Cancelled));
            }
            if matches!(error, MiAssistantError::Channel(ChannelError::Cancelled)) {
                return Err(error);
            }
            if is_post_send_close(&error) {
                return Ok(format!(
                    "Command sent: {service} (connection closed as expected)."
                ));
            }
            Err(error)
        }
    }
}

/// True si el error solo puede venir del bucle de lectura
/// de `adb_cmd`, es decir, después de que el OPEN con el
/// comando saliera bien: el canal se cerró sin respuesta
/// ("channel closed before receiving response for: ...")
/// o no llegó ninguna respuesta tras los reintentos ("no
/// response received for command: ..."). Cualquier otro
/// error (USB, transferencia, protocolo distinto) puede
/// ser un fallo ANTES de enviar y no se trata como éxito.
fn is_post_send_close(error: &MiAssistantError) -> bool {
    match error {
        MiAssistantError::Protocol(message) => {
            message.starts_with("channel closed before receiving response for:")
                || message.starts_with("no response received for command:")
        }
        _ => false,
    }
}

/// Reboot (acción 11 de miasst).
pub fn reboot<C: AdbCommand>(channel: &mut C) -> Result<String, MiAssistantError> {
    reboot_command(channel, "reboot:")
}

/// Reboot to recovery (acción 12 de miasst).
pub fn reboot_recovery<C: AdbCommand>(channel: &mut C) -> Result<String, MiAssistantError> {
    reboot_command(channel, "reboot:recovery")
}

/// Reboot to fastboot (acción 13 de miasst).
pub fn reboot_fastboot<C: AdbCommand>(channel: &mut C) -> Result<String, MiAssistantError> {
    reboot_command(channel, "reboot:fastboot")
}

/// Reboot to bootloader (acción 14 de miasst).
pub fn reboot_bootloader<C: AdbCommand>(channel: &mut C) -> Result<String, MiAssistantError> {
    reboot_command(channel, "reboot:bootloader")
}

/// Shutdown (acción 15 de miasst).
pub fn shutdown<C: AdbCommand>(channel: &mut C) -> Result<String, MiAssistantError> {
    reboot_command(channel, "shutdown:")
}

/// Get Minidump (acción 16 de miasst): vuelca el minidump
/// del kernel y devuelve la respuesta del equipo como texto.
pub fn get_minidump<C: AdbCommand>(channel: &mut C) -> Result<String, MiAssistantError> {
    channel.run_adb_cmd("getminidump:")
}

/// Resultado de Format FRP: el MiToken leído del equipo
/// (para mostrarlo) y la respuesta del equipo al format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatFrpOutcome {
    /// MiToken del equipo (`getmitoken:`), para mostrarlo.
    pub mitoken: String,
    /// Respuesta del equipo a `format-frp:<signedMiToken>`.
    pub response: String,
}

/// Format FRP (acción 8 de miasst): primero lee el
/// MiToken del equipo con `getmitoken:` y lo devuelve en
/// el resultado, y luego envía
/// `format-frp:<signedMiToken>` con el token que TECLEA
/// EL USUARIO (`signed_mi_token`), recortado (sin espacios
/// alrededor).
///
/// El token firmado viene del servidor de Xiaomi y ALEJA
/// NO lo genera: esta función solo lo pasa tal cual
/// (recortado) al teléfono. Sin token no funciona (un
/// token vacío es error antes de enviar nada), y un token
/// con un byte NUL también es error antes de enviar nada:
/// el NUL cortaría el nombre del servicio ADB y el
/// teléfono vería otro servicio.
pub fn format_frp<C: AdbCommand>(
    channel: &mut C,
    signed_mi_token: &str,
) -> Result<FormatFrpOutcome, MiAssistantError> {
    let token = signed_mi_token.trim();
    if token.is_empty() {
        return Err(MiAssistantError::Validation(
            "no signed MiToken provided: ALEJA does not generate the signed MiToken, it comes from Xiaomi's server and the user must paste it."
                .to_string(),
        ));
    }
    if token.contains('\0') {
        return Err(MiAssistantError::Validation(
            "signed MiToken contains a NUL byte: the token would be cut at the NUL when sent as an ADB service name, so the phone would see a different service. Paste the token exactly as Xiaomi's server gave it, without extra bytes."
                .to_string(),
        ));
    }
    let mitoken = channel.run_adb_cmd("getmitoken:")?;
    let service = format!("format-frp:{token}");
    let response = channel.run_adb_cmd(&service)?;
    Ok(FormatFrpOutcome { mitoken, response })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nusb::transfer::TransferError;

    /// Canal falso: respuestas guionizadas por servicio y
    /// registro de todo lo enviado, para probar las
    /// acciones sin hardware.
    struct FakeAdb {
        sent: Vec<String>,
        replies: HashMap<String, String>,
        fail: Option<FakeFail>,
    }

    /// Cómo falla el fake: error USB (p. ej. el OPEN no
    /// salió: fallo ANTES de enviar), error de protocolo,
    /// error de transferencia (p. ej. timeout del OPEN:
    /// también ANTES de enviar) o cancelación del usuario.
    /// El reboot solo trata como éxito los errores de
    /// protocolo que solo pueden venir del bucle de lectura
    /// (canal cerrado / sin respuesta tras enviar).
    #[derive(Clone, Debug)]
    enum FakeFail {
        Usb(String),
        Protocol(String),
        Transfer(TransferError),
        Cancelled,
    }

    impl FakeAdb {
        fn new() -> Self {
            Self {
                sent: Vec::new(),
                replies: HashMap::new(),
                fail: None,
            }
        }

        fn reply(mut self, service: &str, text: &str) -> Self {
            self.replies.insert(service.to_string(), text.to_string());
            self
        }

        fn failing(mut self, fail: FakeFail) -> Self {
            self.fail = Some(fail);
            self
        }
    }

    impl AdbCommand for FakeAdb {
        fn run_adb_cmd(&mut self, service: &str) -> Result<String, MiAssistantError> {
            self.sent.push(service.to_string());
            if let Some(fail) = &self.fail {
                return Err(match fail {
                    FakeFail::Usb(message) => {
                        MiAssistantError::Channel(ChannelError::Usb(message.clone()))
                    }
                    FakeFail::Protocol(message) => MiAssistantError::Protocol(message.clone()),
                    FakeFail::Transfer(error) => {
                        MiAssistantError::Channel(ChannelError::Transfer(*error))
                    }
                    FakeFail::Cancelled => MiAssistantError::Channel(ChannelError::Cancelled),
                });
            }
            Ok(self.replies.get(service).cloned().unwrap_or_default())
        }
    }

    /// Confirmación que registra el aviso recibido y
    /// responde lo que se le diga.
    struct Confirm {
        warnings: Vec<String>,
        answer: bool,
    }

    impl Confirm {
        fn new(answer: bool) -> Self {
            Self {
                warnings: Vec::new(),
                answer,
            }
        }

        fn callback(&mut self) -> impl FnMut(&str) -> bool + '_ {
            |warning: &str| {
                self.warnings.push(warning.to_string());
                self.answer
            }
        }
    }

    #[test]
    fn info_fields_are_the_eleven_from_miasst() {
        assert_eq!(
            DeviceInfo::FIELDS,
            [
                "sn",
                "region",
                "device",
                "branch",
                "version",
                "romzone",
                "language",
                "codebase",
                "carrier",
                "mitoken",
                "recoveryversion",
            ]
        );
        // Cada campo se pide como `get<campo>:`.
        for field in DeviceInfo::FIELDS {
            assert!(format!("get{field}:").starts_with("get"));
            assert!(format!("get{field}:").ends_with(':'));
        }
    }

    #[test]
    fn format_data_requires_confirmation_and_sends_exact_service() {
        let mut channel = FakeAdb::new().reply("format-data:", "data formatted");
        let mut confirm = Confirm::new(true);
        let response = format_data(&mut channel, &mut confirm.callback()).unwrap();
        assert_eq!(response, "data formatted");
        assert_eq!(channel.sent, vec!["format-data:"]);
        assert_eq!(confirm.warnings, vec![FORMAT_DATA_WARNING]);
        assert!(FORMAT_DATA_WARNING.contains("user data"));
    }

    #[test]
    fn format_data_without_confirmation_sends_nothing() {
        let mut channel = FakeAdb::new();
        let mut confirm = Confirm::new(false);
        let error = format_data(&mut channel, &mut confirm.callback()).unwrap_err();
        assert!(matches!(error, MiAssistantError::Cancelled(_)));
        assert!(channel.sent.is_empty());
        assert_eq!(confirm.warnings, vec![FORMAT_DATA_WARNING]);
    }

    #[test]
    fn format_storage_requires_confirmation_and_sends_exact_service() {
        let mut channel = FakeAdb::new().reply("format-storage:", "storage formatted");
        let mut confirm = Confirm::new(true);
        let response = format_storage(&mut channel, &mut confirm.callback()).unwrap();
        assert_eq!(response, "storage formatted");
        assert_eq!(channel.sent, vec!["format-storage:"]);
        assert_eq!(confirm.warnings, vec![FORMAT_STORAGE_WARNING]);
        assert!(FORMAT_STORAGE_WARNING.contains("internal storage"));

        let mut channel = FakeAdb::new();
        let mut confirm = Confirm::new(false);
        let error = format_storage(&mut channel, &mut confirm.callback()).unwrap_err();
        assert!(matches!(error, MiAssistantError::Cancelled(_)));
        assert!(channel.sent.is_empty());
    }

    #[test]
    fn format_data_storage_requires_confirmation_and_sends_exact_service() {
        let mut channel = FakeAdb::new().reply("format-data-storage:", "all formatted");
        let mut confirm = Confirm::new(true);
        let response = format_data_storage(&mut channel, &mut confirm.callback()).unwrap();
        assert_eq!(response, "all formatted");
        assert_eq!(channel.sent, vec!["format-data-storage:"]);
        assert_eq!(confirm.warnings, vec![FORMAT_DATA_STORAGE_WARNING]);
        assert!(FORMAT_DATA_STORAGE_WARNING.contains("user data AND internal storage"));

        let mut channel = FakeAdb::new();
        let mut confirm = Confirm::new(false);
        let error = format_data_storage(&mut channel, &mut confirm.callback()).unwrap_err();
        assert!(matches!(error, MiAssistantError::Cancelled(_)));
        assert!(channel.sent.is_empty());
    }

    #[test]
    fn wipe_data_storage_requires_confirmation_and_sends_exact_service() {
        let mut channel = FakeAdb::new().reply("wipe-data-storage:", "wiped");
        let mut confirm = Confirm::new(true);
        let response = wipe_data_storage(&mut channel, &mut confirm.callback()).unwrap();
        assert_eq!(response, "wiped");
        assert_eq!(channel.sent, vec!["wipe-data-storage:"]);
        assert_eq!(confirm.warnings, vec![WIPE_DATA_STORAGE_WARNING]);
        assert!(WIPE_DATA_STORAGE_WARNING.contains("user data and internal storage"));

        let mut channel = FakeAdb::new();
        let mut confirm = Confirm::new(false);
        let error = wipe_data_storage(&mut channel, &mut confirm.callback()).unwrap_err();
        assert!(matches!(error, MiAssistantError::Cancelled(_)));
        assert!(channel.sent.is_empty());
    }

    #[test]
    fn wipe_efs_requires_confirmation_and_sends_exact_service() {
        let mut channel = FakeAdb::new().reply("wipe-efs:", "efs wiped");
        let mut confirm = Confirm::new(true);
        let response = wipe_efs(&mut channel, &mut confirm.callback()).unwrap();
        assert_eq!(response, "efs wiped");
        assert_eq!(channel.sent, vec!["wipe-efs:"]);
        assert_eq!(confirm.warnings, vec![WIPE_EFS_WARNING]);
    }

    #[test]
    fn wipe_efs_warning_says_imei_and_network_are_lost_forever() {
        assert!(WIPE_EFS_WARNING.contains("IMEI"));
        assert!(WIPE_EFS_WARNING.contains("mobile network"));
        assert!(WIPE_EFS_WARNING.contains("forever"));
        assert!(WIPE_EFS_WARNING.contains("no backup"));
        assert!(WIPE_EFS_WARNING.contains("no way back"));
    }

    #[test]
    fn wipe_efs_without_confirmation_sends_nothing() {
        let mut channel = FakeAdb::new();
        let mut confirm = Confirm::new(false);
        let error = wipe_efs(&mut channel, &mut confirm.callback()).unwrap_err();
        assert!(matches!(error, MiAssistantError::Cancelled(_)));
        assert!(channel.sent.is_empty());
        assert_eq!(confirm.warnings, vec![WIPE_EFS_WARNING]);
    }

    #[test]
    fn format_cache_needs_no_confirmation() {
        let mut channel = FakeAdb::new().reply("format-cache:", "cache formatted");
        let response = format_cache(&mut channel).unwrap();
        assert_eq!(response, "cache formatted");
        assert_eq!(channel.sent, vec!["format-cache:"]);
    }

    #[test]
    fn reboot_returns_phone_reply_when_it_answers() {
        let mut channel = FakeAdb::new().reply("reboot:", "rebooting");
        assert_eq!(reboot(&mut channel).unwrap(), "rebooting");
        assert_eq!(channel.sent, vec!["reboot:"]);
    }

    #[test]
    fn reboot_with_closed_connection_is_success() {
        // El equipo cierra la conexión al reiniciar: el
        // canal se cerró sin respuesta DESPUÉS de enviar
        // el comando (mensaje que construye `adb_cmd` en
        // su bucle de lectura) es éxito.
        let mut channel = FakeAdb::new().failing(FakeFail::Protocol(
            "channel closed before receiving response for: reboot:".to_string(),
        ));
        let response = reboot(&mut channel).unwrap();
        assert_eq!(channel.sent, vec!["reboot:"]);
        assert!(response.contains("Command sent: reboot:"));
        assert!(response.contains("connection closed as expected"));

        // Lo mismo si no llegó ninguna respuesta tras los
        // reintentos (el equipo se fue sin contestar).
        let mut channel = FakeAdb::new().failing(FakeFail::Protocol(
            "no response received for command: reboot:".to_string(),
        ));
        let response = reboot(&mut channel).unwrap();
        assert!(response.contains("connection closed as expected"));
    }

    #[test]
    fn reboot_with_failure_before_sending_is_error() {
        // Fallo ANTES de enviar (el OPEN no salió: error
        // USB, p. ej. Access denied con otro programa con
        // el equipo): NO es éxito, se propaga el error.
        // Antes se tragaba como "Command sent".
        let mut channel =
            FakeAdb::new().failing(FakeFail::Usb("write failed: Access is denied".to_string()));
        let error = reboot(&mut channel).unwrap_err();
        assert_eq!(channel.sent, vec!["reboot:"]);
        assert!(matches!(
            error,
            MiAssistantError::Channel(ChannelError::Usb(_))
        ));
        assert!(!error.to_string().contains("Command sent"));

        // Timeout del OPEN (transferencia cancelada al
        // enviar): también ANTES de enviar, también error.
        let mut channel = FakeAdb::new().failing(FakeFail::Transfer(TransferError::Cancelled));
        let error = reboot(&mut channel).unwrap_err();
        assert!(matches!(
            error,
            MiAssistantError::Channel(ChannelError::Transfer(TransferError::Cancelled))
        ));

        // Otro error de protocolo (p. ej. paquete
        // malformado al leer) tampoco es "canal cerrado
        // tras enviar": se propaga.
        let mut channel = FakeAdb::new().failing(FakeFail::Protocol(
            "ADB packet data length too large: 999999".to_string(),
        ));
        let error = reboot(&mut channel).unwrap_err();
        assert!(matches!(error, MiAssistantError::Protocol(_)));

        // La cancelación del usuario se propaga, no es éxito.
        let mut channel = FakeAdb::new().failing(FakeFail::Cancelled);
        let error = reboot(&mut channel).unwrap_err();
        assert!(matches!(
            error,
            MiAssistantError::Channel(ChannelError::Cancelled)
        ));
    }

    #[test]
    fn reboot_variants_send_the_exact_service() {
        for (service, run) in [
            (
                "reboot:recovery",
                reboot_recovery as fn(&mut FakeAdb) -> Result<String, MiAssistantError>,
            ),
            (
                "reboot:fastboot",
                reboot_fastboot as fn(&mut FakeAdb) -> Result<String, MiAssistantError>,
            ),
            (
                "reboot:bootloader",
                reboot_bootloader as fn(&mut FakeAdb) -> Result<String, MiAssistantError>,
            ),
            (
                "shutdown:",
                shutdown as fn(&mut FakeAdb) -> Result<String, MiAssistantError>,
            ),
        ] {
            let mut channel = FakeAdb::new().reply(service, "ok");
            let response = run(&mut channel).unwrap();
            assert_eq!(response, "ok");
            assert_eq!(channel.sent, vec![service]);
        }
    }

    #[test]
    fn shutdown_with_closed_connection_is_success() {
        let mut channel = FakeAdb::new().failing(FakeFail::Protocol(
            "channel closed before receiving response for: shutdown:".to_string(),
        ));
        let response = shutdown(&mut channel).unwrap();
        assert_eq!(channel.sent, vec!["shutdown:"]);
        assert!(response.contains("Command sent: shutdown:"));
        assert!(response.contains("connection closed as expected"));
    }

    #[test]
    fn shutdown_with_failure_before_sending_is_error() {
        let mut channel =
            FakeAdb::new().failing(FakeFail::Usb("write failed: Access is denied".to_string()));
        let error = shutdown(&mut channel).unwrap_err();
        assert!(matches!(
            error,
            MiAssistantError::Channel(ChannelError::Usb(_))
        ));
    }

    #[test]
    fn get_minidump_returns_phone_text() {
        let mut channel = FakeAdb::new().reply("getminidump:", "minidump: 1234 bytes");
        assert_eq!(get_minidump(&mut channel).unwrap(), "minidump: 1234 bytes");
        assert_eq!(channel.sent, vec!["getminidump:"]);
    }

    #[test]
    fn format_frp_reads_mitoken_and_passes_user_token_verbatim() {
        let mut channel = FakeAdb::new()
            .reply("getmitoken:", "MITOKEN-123")
            .reply("format-frp:SIGNED-TOKEN-xyz", "FRP formatted");
        let outcome = format_frp(&mut channel, "SIGNED-TOKEN-xyz").unwrap();
        assert_eq!(outcome.mitoken, "MITOKEN-123");
        assert_eq!(outcome.response, "FRP formatted");
        assert_eq!(
            channel.sent,
            vec!["getmitoken:", "format-frp:SIGNED-TOKEN-xyz"]
        );
    }

    #[test]
    fn format_frp_with_empty_token_sends_nothing() {
        let mut channel = FakeAdb::new().reply("getmitoken:", "MITOKEN-123");
        let error = format_frp(&mut channel, "").unwrap_err();
        assert!(matches!(error, MiAssistantError::Validation(_)));
        assert!(error.to_string().contains("does not generate"));
        assert!(channel.sent.is_empty());
        let error = format_frp(&mut channel, "   ").unwrap_err();
        assert!(matches!(error, MiAssistantError::Validation(_)));
        assert!(channel.sent.is_empty());
    }

    #[test]
    fn format_frp_trims_surrounding_whitespace() {
        // Pegar el token con espacios o saltos alrededor
        // (típico al copiarlo) no debe enviarlos: el
        // servicio es `format-frp:<token>` exacto.
        let mut channel = FakeAdb::new()
            .reply("getmitoken:", "MITOKEN-123")
            .reply("format-frp:SIGNED-TOKEN-xyz", "FRP formatted");
        let outcome = format_frp(&mut channel, "  SIGNED-TOKEN-xyz\n").unwrap();
        assert_eq!(outcome.mitoken, "MITOKEN-123");
        assert_eq!(outcome.response, "FRP formatted");
        assert_eq!(
            channel.sent,
            vec!["getmitoken:", "format-frp:SIGNED-TOKEN-xyz"]
        );
    }

    #[test]
    fn format_frp_with_nul_token_sends_nothing() {
        // Un NUL cortaría el nombre del servicio ADB al
        // enviarlo: es error de validación antes de enviar
        // nada (ni siquiera se lee el MiToken).
        for token in ["SIG\0NED", "  SIG\0NED  ", "\0", "SIGNED-TOKEN-xyz\0"] {
            let mut channel = FakeAdb::new().reply("getmitoken:", "MITOKEN-123");
            let error = format_frp(&mut channel, token).unwrap_err();
            assert!(
                matches!(error, MiAssistantError::Validation(_)),
                "token {token:?} debe ser error de validación, fue: {error}"
            );
            assert!(
                error.to_string().contains("NUL"),
                "el error debe mencionar el NUL: {error}"
            );
            assert!(
                channel.sent.is_empty(),
                "token {token:?} no debe enviar nada"
            );
        }
    }
}
