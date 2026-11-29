use crate::core::bulk_channel::ChannelError;
use crate::mtk::{chip_name, MtkInfoSession};
use crate::core::device::{finish, note_error};
use super::DeviceInfo;

/// Rellena lo que `chip_info` ya trae (hw code, sub code, versiones
/// hw/sw, target config y versiones del BROM/Preloader) en la
/// información. La config objetivo va como detalle y, si exige
/// SLA/DAA, suma un aviso: hará falta un DA firmado por el OEM.
fn fill_from_chip_info(info: &mut DeviceInfo, chip: &crate::mtk::ChipInfo) {
    info.hw_code = Some(chip.hw_code);
    info.chip = chip.chip_name().map(|name| name.to_string());
    if let Some(details) = crate::mtk::chip_details(chip.hw_code) {
        info.extra
            .push(("chip pid".to_string(), details.pid.to_string()));
        info.extra
            .push(("chip uid".to_string(), details.uid.to_string()));
        info.extra
            .push(("chip version".to_string(), details.ver.to_string()));
    }
    info.extra.push((
        "hw sub code".to_string(),
        format!("0x{:04x}", chip.hw_sub_code),
    ));
    info.extra
        .push(("hw version".to_string(), format!("0x{:04x}", chip.hw_ver)));
    info.extra
        .push(("sw version".to_string(), format!("0x{:04x}", chip.sw_ver)));
    info.extra.push((
        "hw_sw_ver sub code".to_string(),
        format!("0x{:04x}", chip.hw_sw_sub_code),
    ));
    if let Some(config) = chip.target_config {
        info.extra
            .push(("target config".to_string(), config.display()));
        if config.sla || config.daa {
            info.warnings
                .push("device requires SLA/DAA (OEM-signed DA needed)".to_string());
        }
    }
    if let Some(version) = chip.brom_version {
        info.extra
            .push(("brom version".to_string(), format!("0x{version:02x}")));
    }
    if let Some(version) = chip.preloader_version {
        info.extra
            .push(("preloader version".to_string(), format!("0x{version:02x}")));
    }
}

/// Información por MediaTek BROM/Preloader: `chip_info` (hw code,
/// versiones hw/sw, target config con los bits de secure boot, SLA
/// y DAA, y versiones del BROM/Preloader) y el ME ID y el SOC ID
/// como detalles en hexadecimal. Si `chip_info` falla se intentan
/// las llamadas individuales (hw_code, hw_sw_ver, target_config,
/// versiones); cada una que falla deja un aviso. Solo si no se leyó
/// nada y hubo un error de transporte devuelve Err.
pub fn read_mtk_info(session: &mut impl MtkInfoSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(session.device_mode());
    let mut first_error: Option<ChannelError> = None;
    match session.chip_info() {
        Ok(chip) => fill_from_chip_info(&mut info, &chip),
        Err(error) => {
            note_error(&mut first_error, &mut info.warnings, "chip_info", error);
            match session.hw_code() {
                Ok(code) => {
                    info.hw_code = Some(code);
                    info.chip = chip_name(code).map(|name| name.to_string());
                    if let Some(details) = crate::mtk::chip_details(code) {
                        info.extra
                            .push(("chip pid".to_string(), details.pid.to_string()));
                        info.extra
                            .push(("chip uid".to_string(), details.uid.to_string()));
                        info.extra.push((
                            "chip version".to_string(),
                            details.ver.to_string(),
                        ));
                    }
                }
                Err(error) => note_error(&mut first_error, &mut info.warnings, "hw_code", error),
            }
            match session.hw_sw_ver() {
                Ok((sub, ver, sw)) => {
                    info.extra.push((
                        "hw_sw_ver sub code".to_string(),
                        format!("0x{sub:04x}"),
                    ));
                    info.extra
                        .push(("hw version".to_string(), format!("0x{ver:04x}")));
                    info.extra
                        .push(("sw version".to_string(), format!("0x{sw:04x}")));
                }
                Err(error) => note_error(&mut first_error, &mut info.warnings, "hw_sw_ver", error),
            }
            match session.target_config() {
                Ok(config) => {
                    info.extra
                        .push(("target config".to_string(), config.display()));
                    if config.sla || config.daa {
                        info.warnings
                            .push("device requires SLA/DAA (OEM-signed DA needed)".to_string());
                    }
                }
                Err(error) => {
                    note_error(&mut first_error, &mut info.warnings, "target_config", error)
                }
            }
            match session.brom_version() {
                Ok(version) => info
                    .extra
                    .push(("brom version".to_string(), format!("0x{version:02x}"))),
                Err(error) => {
                    note_error(&mut first_error, &mut info.warnings, "brom_version", error)
                }
            }
            match session.preloader_version() {
                Ok(version) => info
                    .extra
                    .push(("preloader version".to_string(), format!("0x{version:02x}"))),
                Err(error) => note_error(
                    &mut first_error,
                    &mut info.warnings,
                    "preloader_version",
                    error,
                ),
            }
        }
    }
    match session.me_id() {
        Ok(id) => {
            let hex: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
            info.extra.push(("me id".to_string(), hex));
        }
        Err(error) => note_error(&mut first_error, &mut info.warnings, "me_id", error),
    }
    match session.soc_id() {
        Ok(id) => {
            let hex: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
            info.extra.push(("soc id".to_string(), hex));
        }
        Err(error) => note_error(&mut first_error, &mut info.warnings, "soc_id", error),
    }
    finish(info, first_error)
}
