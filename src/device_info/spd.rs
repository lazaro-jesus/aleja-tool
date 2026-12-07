use super::DeviceInfo;
use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::DeviceMode;
use crate::spreadtrum::SpdSession;

/// Información por Spreadtrum: versión, fase y transcode, todo
/// leído de la sesión sin mandar nada nuevo (el `version` viene
/// del handshake: "SPRD3" en BootROM, la versión del boot block
/// en FDL1). Devuelve Result por uniformidad con los demás
/// lectores; en la práctica nunca falla.
pub fn read_spd_info(session: &SpdSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Spreadtrum);
    if let Some(version) = session.version() {
        info.extra
            .push(("version".to_string(), version.to_string()));
    }
    info.extra
        .push(("stage".to_string(), format!("{:?}", session.stage())));
    info.extra.push((
        "transcode".to_string(),
        if session.transcode() {
            "on".to_string()
        } else {
            "off".to_string()
        },
    ));
    Ok(info)
}
