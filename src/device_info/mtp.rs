use super::DeviceInfo;
use crate::core::bulk_channel::ChannelError;
use crate::core::device::{take_extra, take_field};
use crate::core::usb_monitor::DeviceMode;
use crate::samsung::MtpSession;

/// Información por MTP: envuelve el `device_info` que la sesión
/// ya trae (leído al abrirla con GetDeviceInfo). No manda nada
/// nuevo al equipo. Devuelve Result por uniformidad con los demás
/// lectores; en la práctica nunca falla.
pub fn read_mtp_info(session: &MtpSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Mtp);
    let device = &session.device_info;
    take_field(
        &mut info.manufacturer,
        &mut info.warnings,
        "manufacturer",
        (!device.manufacturer.is_empty()).then_some(device.manufacturer.as_str()),
    );
    take_field(
        &mut info.model,
        &mut info.warnings,
        "model",
        (!device.model.is_empty()).then_some(device.model.as_str()),
    );
    take_field(
        &mut info.serial,
        &mut info.warnings,
        "serial",
        (!device.serial_number.is_empty()).then_some(device.serial_number.as_str()),
    );
    take_extra(
        &mut info.extra,
        "device version",
        (!device.device_version.is_empty()).then_some(device.device_version.as_str()),
    );
    info.extra.push((
        "mtp version".to_string(),
        format!(
            "{}.{:02}",
            device.standard_version / 100,
            device.standard_version % 100
        ),
    ));
    take_extra(
        &mut info.extra,
        "vendor extension",
        (!device.vendor_extension_desc.is_empty()).then_some(device.vendor_extension_desc.as_str()),
    );
    info.extra.push((
        "functional mode".to_string(),
        format!("0x{:04x}", device.functional_mode),
    ));
    Ok(info)
}

/// Fusiona dos lecturas del mismo equipo: `primary` manda en
/// cada campo y `fallback` rellena lo que `primary` no trajo.
/// Los detalles de `extra` se juntan (primero los de `primary`;
/// si una clave ya existe, la de `fallback` no se duplica) y los
/// avisos se concatenan en el mismo orden. El `mode` lo decide
/// el llamador: esta fusión no lo toca.
///
/// Función pura (sin hardware) para poder probarla sin equipo:
/// el caso real es AT (primary) + MTP (fallback) en un Samsung
/// en modo normal.
pub fn merge_device_info(primary: DeviceInfo, fallback: DeviceInfo) -> DeviceInfo {
    let mut merged = DeviceInfo::new(fallback.mode);
    merged.manufacturer = primary.manufacturer.or(fallback.manufacturer);
    merged.model = primary.model.or(fallback.model);
    merged.serial = primary.serial.or(fallback.serial);
    merged.imei = primary.imei.or(fallback.imei);
    merged.android_version = primary.android_version.or(fallback.android_version);
    merged.sdk = primary.sdk.or(fallback.sdk);
    merged.bootloader_version = primary.bootloader_version.or(fallback.bootloader_version);
    merged.baseband_version = primary.baseband_version.or(fallback.baseband_version);
    merged.hw_code = primary.hw_code.or(fallback.hw_code);
    merged.chip = primary.chip.or(fallback.chip);
    merged.extra = primary.extra;
    for (key, value) in fallback.extra {
        if !merged.extra.iter().any(|(name, _)| name == &key) {
            merged.extra.push((key, value));
        }
    }
    merged.warnings = primary.warnings;
    merged.warnings.extend(fallback.warnings);
    merged
}
