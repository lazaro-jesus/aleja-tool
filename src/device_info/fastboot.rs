use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::DeviceMode;
use crate::fastboot::FastbootCli;
use crate::core::device::{finish, note_error};
use super::DeviceInfo;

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
/// unlocked, secure). Cada getvar que falla queda en aviso y se
/// sigue con la siguiente; solo si no se leyó nada y hubo un error
/// de transporte devuelve Err.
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
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "unlocked") {
        info.extra.push(("unlocked".to_string(), value));
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "secure") {
        info.extra.push(("secure".to_string(), value));
    }
    finish(info, first_error)
}
