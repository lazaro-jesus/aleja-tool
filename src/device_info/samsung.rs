use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::samsung::frp::FrpAtSession;
use crate::samsung::{MtpSession, OdinOpener, OdinSession};
use super::at::read_at_info;
use crate::core::device::{finish, warn_on_close_error};
use super::mtp::{merge_device_info, read_mtp_info};
use super::DeviceInfo;

/// Información de un Samsung en modo MTP/normal: intenta
/// PRIMERO el puerto módem AT y fusiona con lo básico de MTP.
///
/// El GetDeviceInfo de MTP (0x1001) ya se leyó al abrir la
/// sesión, así que no manda nada nuevo por MTP; lo que se
/// intenta primero es el módem, porque es la única fuente del
/// IMEI y de la revisión de firmware. La fusión da prioridad
/// al AT en cada campo y MTP rellena lo que el AT no trajo
/// (sobre todo el número de serie, que el AT solo da si el
/// módem contesta AT+DEVCONINFO).
///
/// Retroceso sin romper nada: si no hay puerto módem, si hay
/// varios y no se puede elegir solo, o si está ocupado (otro
/// programa lo tiene abierto, p. ej. SamFw), queda un aviso y
/// se devuelve solo la información MTP. Si el módem abre pero
/// la lectura AT falla entera, lo mismo: aviso y solo MTP.
/// Cada comando AT que falla por separado ya deja su propio
/// aviso dentro de `read_at_info` (p. ej. AT+CGSN sin
/// respuesta: IMEI en None, resto intacto).
///
/// No toca el listado MTP de archivos ni el flujo FRP AT: solo
/// abre el puerto, lee cuatro comandos de información y lo
/// cierra al soltar la sesión.
pub fn read_samsung_mtp_info(session: &MtpSession) -> Result<DeviceInfo, ChannelError> {
    let mut mtp_info = read_mtp_info(session)?;
    match FrpAtSession::open() {
        Ok(mut at_session) => match read_at_info(&mut at_session) {
            Ok(at_info) => {
                let mut merged = merge_device_info(at_info, mtp_info);
                // El equipo está en modo MTP: el AT solo enriquece
                // la lectura, no cambia el modo que se muestra.
                merged.mode = DeviceMode::Mtp;
                Ok(merged)
            }
            Err(error) => {
                mtp_info
                    .warnings
                    .push(format!("modem AT info failed ({error}); MTP info only"));
                Ok(mtp_info)
            }
        },
        Err(error) => {
            mtp_info.warnings.push(format!(
                "Samsung modem port not available ({error}); MTP info only"
            ));
            Ok(mtp_info)
        }
    }
}

/// Combina las dos fuentes de información de un Samsung en modo
/// normal/MTP, cada una opcional con su error si falló:
///
/// - Ambas: fusión con `merge_device_info` (AT manda, MTP rellena
///   huecos), modo Mtp.
/// - Solo AT (el MTP no abrió: driver incompatible, sin WinUSB):
///   Ok con la info AT, modo Mtp y un aviso con el motivo del MTP.
/// - Solo MTP (sin módem o ocupado): Ok con la info MTP y un aviso
///   con el motivo del módem.
/// - Ninguna: Err con el motivo de ambos.
///
/// Función pura (sin hardware) para poder probarla sin equipo: los
/// lectores reales solo rellenan los cuatro argumentos.
pub fn combine_samsung_info(
    at: Option<DeviceInfo>,
    at_error: Option<ChannelError>,
    mtp: Option<DeviceInfo>,
    mtp_error: Option<ChannelError>,
) -> Result<DeviceInfo, ChannelError> {
    match (at, mtp) {
        (Some(at_info), Some(mtp_info)) => {
            let mut merged = merge_device_info(at_info, mtp_info);
            merged.mode = DeviceMode::Mtp;
            Ok(merged)
        }
        (Some(mut at_info), None) => {
            if let Some(error) = mtp_error {
                at_info
                    .warnings
                    .push(format!("MTP info not available ({error}); AT info only"));
            }
            // El equipo está en modo MTP: el AT solo da la
            // lectura, no cambia el modo que se muestra.
            at_info.mode = DeviceMode::Mtp;
            Ok(at_info)
        }
        (None, Some(mut mtp_info)) => {
            if let Some(error) = at_error {
                mtp_info.warnings.push(format!(
                    "Samsung modem port not available ({error}); MTP info only"
                ));
            }
            Ok(mtp_info)
        }
        (None, None) => Err(ChannelError::NotFound(format!(
            "no device info: modem AT failed ({}) and MTP failed ({})",
            at_error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no modem info".to_string()),
            mtp_error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no MTP info".to_string()),
        ))),
    }
}

/// Combina las dos fuentes de información de un Samsung en modo
/// Download, cada una opcional con su error si falló (espejo de
/// `combine_samsung_info`, pero con el Odin como fuente
/// secundaria en vez del MTP):
///
/// - Ambas: fusión con `merge_device_info` (AT manda, Odin
///   enriquece con sus detalles), modo DownloadMode.
/// - Solo AT (el Odin no abre: ni el COM serie ni el USB bulk):
///   Ok con la info AT, modo DownloadMode y un aviso con el
///   motivo del Odin.
/// - Solo Odin (sin módem o ocupado): Ok con la info Odin y un
///   aviso con el motivo del módem.
/// - Ninguna: Err con el motivo de ambos.
///
/// Función pura (sin hardware) para poder probarla sin equipo.
pub fn combine_download_info(
    at: Option<DeviceInfo>,
    at_error: Option<ChannelError>,
    odin: Option<DeviceInfo>,
    odin_error: Option<ChannelError>,
) -> Result<DeviceInfo, ChannelError> {
    match (at, odin) {
        (Some(at_info), Some(odin_info)) => {
            let mut merged = merge_device_info(at_info, odin_info);
            merged.mode = DeviceMode::DownloadMode;
            Ok(merged)
        }
        (Some(mut at_info), None) => {
            if let Some(error) = odin_error {
                at_info
                    .warnings
                    .push(format!("Odin info not available ({error}); AT info only"));
            }
            // El equipo está en modo Download: el AT solo da la
            // lectura, no cambia el modo que se muestra.
            at_info.mode = DeviceMode::DownloadMode;
            Ok(at_info)
        }
        (None, Some(mut odin_info)) => {
            if let Some(error) = at_error {
                odin_info.warnings.push(format!(
                    "Samsung modem port not available ({error}); Odin info only"
                ));
            }
            Ok(odin_info)
        }
        (None, None) => Err(ChannelError::NotFound(format!(
            "no device info: modem AT failed ({}) and Odin failed ({})",
            at_error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no modem info".to_string()),
            odin_error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no Odin info".to_string()),
        ))),
    }
}

/// Información de un Samsung en modo normal/MTP: intenta PRIMERO
/// el puerto módem AT y luego el MTP como relleno, sin necesitar
/// ninguna sesión abierta de antemano.
///
/// Orden y retrocesos (lo que el log real pedía: 13 "No se pudo
/// abrir MTP" con el módem COM229 disponible en la misma sesión):
/// 1. Módem AT (`FrpAtSession::open` + `read_at_info`): la única
///    fuente del IMEI y de la revisión de firmware.
/// 2. MTP (`MtpSession::open_by_id` + `read_mtp_info`): rellena
///    lo que el AT no trajo, sobre todo el número de serie.
/// Si el MTP no abre (driver incompatible, sin WinUSB), se
/// devuelve la info AT con un aviso, NO un error. Si no hay
/// módem o está ocupado, se devuelve solo MTP con un aviso
/// (comportamiento anterior). Si AMBOS fallan, Err con el motivo
/// de ambos. El modo del resultado es siempre Mtp.
///
/// No toca el listado MTP de archivos ni el flujo FRP AT: solo
/// abre el puerto, lee cuatro comandos de información y lo
/// cierra al soltar la sesión; la sesión MTP se cierra tras leer
/// su GetDeviceInfo.
pub fn read_samsung_device_info(device: &UsbDevice) -> Result<DeviceInfo, ChannelError> {
    let (at, at_error) = match FrpAtSession::open() {
        Ok(mut session) => match read_at_info(&mut session) {
            Ok(info) => (Some(info), None),
            Err(error) => (None, Some(error)),
        },
        Err(error) => (None, Some(error)),
    };
    let (mtp, mtp_error) = match MtpSession::open_by_id(device.id, 1) {
        Ok(mut session) => {
            let info = read_mtp_info(&session);
            let _ = session.close();
            match info {
                Ok(info) => (Some(info), None),
                Err(error) => (None, Some(error)),
            }
        }
        Err(error) => (None, Some(error)),
    };
    combine_samsung_info(at, at_error, mtp, mtp_error)
}

/// Información de un Samsung en modo Download: intenta PRIMERO
/// el puerto módem AT y luego el Odin como enriquecimiento, sin
/// necesitar ninguna sesión abierta de antemano.
///
/// Es la misma lección que con el MTP: SamFw lee la info en
/// Download por el puerto módem (COM6, "SAMSUNG Mobile USB
/// Modem #4" en el A505G) y saca modelo, CSC, AP, Bit, FWVER,
/// Unique number, storage y DID; la interfaz USB de Download no
/// da esa información. El Odin por protocolo (dump PIT, flasheo,
/// reboot) prefiere ahora el COM serie de Download (sin WinUSB)
/// y solo cae al USB bulk si no hay un único COM Samsung; la
/// LECTURA de info sigue yendo por el módem, como antes.
///
/// Orden y retrocesos:
/// 1. Módem AT (`FrpAtSession::open` + `read_at_info`): la única
///    fuente del IMEI y de la revisión de firmware (y de la
///    versión de software con AT+SWVER, si el módem contesta).
/// 2. Odin (`OdinOpener` + `read_odin_info`):
///    enriquece con la versión del protocolo y el modelo DVIF,
///    si abre. Si no abre (ni el COM serie ni el USB
///    bulk), se devuelve la info AT con un aviso, NO un
///    error. Si no hay módem o está ocupado, se devuelve solo
///    Odin con un aviso. Si AMBOS fallan, Err con el motivo de
///    ambos. El modo del resultado es siempre DownloadMode.
///
/// Leer información NO reinicia el equipo: la lectura termina
/// la sesión con `end_session()`, sin reboot; el equipo sigue
/// en Download. El PIT es otra acción (respaldo del PIT), no
/// parte de la información: `read_odin_info` no lo lee.
///
/// Los campos de SamFw sin equivalente AT conocido (CSC, AP,
/// Bit, FWVER 0003, Unique number, DID, storage, disk) no se
/// intentan: no hay comando AT documentado para ellos y no se
/// inventa ninguno.
pub fn read_samsung_download_info(device: &UsbDevice) -> Result<DeviceInfo, ChannelError> {
    let (at, at_error) = match FrpAtSession::open() {
        Ok(mut session) => match read_at_info(&mut session) {
            Ok(info) => (Some(info), None),
            Err(error) => (None, Some(error)),
        },
        Err(error) => (None, Some(error)),
    };
    let (odin, odin_error) = match OdinOpener::new().by_id(device.id).open() {
        Ok(mut session) => {
            let info = read_odin_info(&mut session);
            // Leer información no reinicia el equipo: solo se
            // termina la sesión, sin reboot (antes se llamaba
            // a finish_to_download() y el equipo se reiniciaba
            // tras cada lectura). El equipo sigue en Download.
            // Si el cierre falla, queda como aviso en la info
            // (no se devuelve un resultado aparentemente limpio).
            let close = session.end_session();
            match info {
                Ok(info) => (Some(warn_on_close_error(info, close)), None),
                Err(error) => (None, Some(error)),
            }
        }
        Err(error) => (None, Some(error)),
    };
    combine_download_info(at, at_error, odin, odin_error)
}

/// Información solo por el módem AT, para equipos que no se
/// detectan en un modo con lector propio: Serial (CDC), cuando
/// el equipo solo expone el módem (un Samsung en modo módem
/// aparece así), y Unknown, cuando no se pudo clasificar (sin
/// interfaces legibles, p. ej. durante un cambio de modo o con
/// el driver a medias). Intenta abrir el puerto módem Samsung
/// y leer por AT; si no hay módem o falla la lectura, Err con
/// el motivo y el llamador mantiene su mensaje con una pista
/// accionable. El modo del resultado es Serial: la lectura salió
/// por el puerto serie, aunque la detección USB dijera otra
/// cosa. No inventa lectores para modos sin fuente de datos:
/// MassStorage e HID siguen sin lector.
pub fn read_at_only_info() -> Result<DeviceInfo, ChannelError> {
    let mut session = FrpAtSession::open()?;
    read_at_info(&mut session)
}

/// Información por Download/Odin: versión del protocolo negociada,
/// soporte LZ4 y tamaño de paquete (campos de la sesión) y modelo
/// por DVIF (campo MODEL de la cadena @#...@#, ya parseado antes
/// del handshake). El modelo NO se pide por 0x64/0x01: ese
/// subcomando no existe en samloader-rs y odin4 se contradice
/// sobre él (§4.1.2 dice que pregunta el modelo, §6.7 que
/// resetea el contador de flasheos), así que no se manda nunca.
/// Download no tiene getvar.
///
/// Leer información NO es leer el PIT: son dos funciones
/// diferentes. Esta no lee el PIT (ni el número de particiones
/// ni sus nombres): eso es el respaldo del PIT, acción aparte.
/// Tampoco reinicia el equipo: solo lee y el llamador termina
/// la sesión sin reboot.
pub fn read_odin_info(session: &mut OdinSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::DownloadMode);
    info.extra.push((
        "odin protocol version".to_string(),
        session.protocol_version.to_string(),
    ));
    info.extra.push((
        "lz4".to_string(),
        if session.lz4_supported {
            "supported".to_string()
        } else {
            "not supported".to_string()
        },
    ));
    info.extra.push((
        "packet size".to_string(),
        format!("{} bytes", session.packet_size),
    ));
    // Información DVIF (si el equipo la dio antes del handshake):
    // modelo y detalles. El AT manda en la fusión
    // (merge_device_info deduplica los extras por clave), así
    // que estas claves usan los mismos nombres que el AT donde
    // coinciden ("software version"). RAND no se incluye: es un
    // nonce por sesión, no información del equipo.
    if let Some(download) = &session.download_info {
        if let Some(model) = &download.model {
            info.model = Some(model.clone());
        }
        if let Some(ver) = &download.ver {
            info.extra
                .push(("software version".to_string(), ver.clone()));
        }
        if let Some(un) = &download.un {
            info.extra.push(("unique number".to_string(), un.clone()));
        }
        if let Some(capa) = &download.capa {
            info.extra.push(("capacity".to_string(), capa.clone()));
        }
        if let Some(vendor) = &download.vendor {
            info.extra.push(("vendor".to_string(), vendor.clone()));
        }
        if let Some(fwver) = &download.fwver {
            info.extra
                .push(("firmware version".to_string(), fwver.clone()));
        }
        if let Some(product) = &download.product {
            info.extra.push(("product".to_string(), product.clone()));
        }
        if let Some(sales) = &download.sales {
            info.extra.push(("sales code".to_string(), sales.clone()));
        }
        if let Some(did) = &download.did {
            info.extra.push(("device id".to_string(), did.clone()));
        }
    }
    // Sin DVIF no hay modelo por Odin: no se manda 0x64/0x01
    // (ver doc de read_odin_info) ni se lee el PIT aquí.
    finish(info, None)
}
