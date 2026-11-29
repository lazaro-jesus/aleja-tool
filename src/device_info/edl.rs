use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::DeviceMode;
use crate::qualcomm::SaharaSession;
use super::DeviceInfo;

/// Información por EDL: lo que anunció el equipo en el HELLO de
/// Sahara (versión, compatible, tamaño máximo de paquete y modo).
/// El HELLO no trae chip id: para eso hace falta el modo comando
/// (`SaharaSession::chip_id`), fuera de este lector. Si el equipo
/// ya corre un programmer Firehose, el handshake devuelve un error
/// de protocolo y la lectura falla.
pub fn read_edl_info(session: &mut SaharaSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Edl);
    let hello = session.hello_handshake()?;
    info.extra
        .push(("sahara version".to_string(), hello.version.to_string()));
    info.extra.push((
        "sahara compatible".to_string(),
        hello.compatible.to_string(),
    ));
    info.extra.push((
        "sahara max packet".to_string(),
        hello.max_length.to_string(),
    ));
    info.extra
        .push(("sahara mode".to_string(), format!("{:?}", hello.mode)));
    Ok(info)
}
