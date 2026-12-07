use super::DeviceInfo;
use crate::core::bulk_channel::ChannelError;
use crate::core::device::{finish, note_error};
use crate::core::usb_monitor::DeviceMode;
use crate::fastboot::FastbootCli;

/// Lee una variable Fastboot con getvar: el valor si viene, None
/// con aviso si viene vacío o el getvar falla.
fn fastboot_var(
    conn: &mut FastbootCli,
    first_error: &mut Option<ChannelError>,
    warnings: &mut Vec<String>,
    name: &str,
) -> Option<String> {
    match conn.get_var(name) {
        Ok(value) if !value.trim().is_empty() => Some(value.trim().to_string()),
        Ok(_) => {
            warnings.push(format!("fastboot getvar:{name} returned an empty value"));
            None
        }
        Err(error) => {
            note_error(
                first_error,
                warnings,
                &format!("fastboot getvar:{name}"),
                error,
            );
            None
        }
    }
}

/// Información por Fastboot: un getvar por variable (product,
/// serialno, version, version-bootloader, version-baseband,
/// unlocked, securestate, secure). Cada getvar que falla queda en
/// aviso y se sigue con la siguiente; solo si no se leyó nada y
/// hubo un error de transporte devuelve Err.
///
/// El `unlocked` directo no existe en todos los bootloaders: en
/// el MTK de Motorola (`fastboot getvar unlocked` contesta
/// `not found`) el estado se lee de `securestate` y se deriva
/// `unlocked` de ahí (ver `unlocked_from_securestate`).
pub fn read_fastboot_info(conn: &mut FastbootCli) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Fastboot);
    let mut first_error: Option<ChannelError> = None;
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "product") {
        info.model = Some(value);
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "serialno") {
        info.serial = Some(value);
    }
    if let Some(value) = fastboot_var(
        conn,
        &mut first_error,
        &mut info.warnings,
        "version-bootloader",
    ) {
        info.bootloader_version = Some(value);
    }
    if let Some(value) = fastboot_var(
        conn,
        &mut first_error,
        &mut info.warnings,
        "version-baseband",
    ) {
        info.baseband_version = Some(value);
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "version") {
        info.extra.push(("fastboot version".to_string(), value));
    }
    // El `unlocked` directo no existe en bootloaders MTK
    // (Motorola): `getvar unlocked` contesta `not found` y queda
    // como aviso; el estado real se lee de `securestate`.
    let unlocked_value = fastboot_var(conn, &mut first_error, &mut info.warnings, "unlocked");
    let securestate_value = fastboot_var(conn, &mut first_error, &mut info.warnings, "securestate");
    if let Some(value) = &securestate_value {
        info.extra.push(("securestate".to_string(), value.clone()));
    }
    match unlocked_value {
        Some(value) => info.extra.push(("unlocked".to_string(), value)),
        // Sin `unlocked` directo: derivarlo de `securestate`
        // solo si este respondió; si tampoco responde, no se
        // inventa el valor.
        None => {
            if let Some(derived) = securestate_value
                .as_deref()
                .and_then(unlocked_from_securestate)
            {
                info.extra
                    .push(("unlocked".to_string(), derived.to_string()));
            }
        }
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "secure") {
        info.extra.push(("secure".to_string(), value));
    }
    finish(info, first_error)
}

/// Deriva el estado de desbloqueo desde `securestate` cuando el
/// getvar directo `unlocked` no devolvió nada: en bootloaders MTK
/// (Motorola) `getvar unlocked` no existe y el estado solo se lee
/// con `securestate` (`flashing_unlocked` / `flashing_locked`).
/// Cualquier otro valor no se interpreta: None, sin inventar.
pub(crate) fn unlocked_from_securestate(securestate: &str) -> Option<&'static str> {
    if securestate.trim().eq_ignore_ascii_case("flashing_unlocked") {
        Some("yes")
    } else if securestate.trim().eq_ignore_ascii_case("flashing_locked") {
        Some("no")
    } else {
        None
    }
}
