//! Información del equipo (solo lectura): un lector por modo, todos
//! sobre las sesiones que ya existen en el proyecto. Este módulo no
//! abre equipos, no escribe nada, no cambia ningún estado y no
//! flashea: solo pregunta y anota lo que el equipo contesta. Es el
//! módulo más seguro del proyecto.
//!
//! Este módulo es de nivel superior (no vive en `core/`): cada
//! lector importa el protocolo que le toca (`samsung`, `mtk`,
//! `qualcomm`, `spreadtrum`, `fastboot`), así que no puede vivir
//! en la capa compartida. El tipo `DeviceInfo` vive en
//! `core::device` (solo datos, sin dependencias de protocolos) y
//! el lector de ADB vive en `adb::device_info` (su única
//! dependencia de protocolo es `AdbShell`); ambos se re-exportan
//! aquí para que las rutas públicas no cambien. Sin ese reparto,
//! `samsung::frp` importaría este módulo (usa `read_adb_info`)
//! mientras este módulo importa `samsung::frp` (sesión AT), y el
//! ciclo `device_info` ↔ `samsung::frp` seguiría vivo: ahora los
//! arcos van en un solo sentido (`device_info` → protocolos,
//! `frp` → `adb`/`core`).
//!
//! Un lector por modo (fuente entre paréntesis):
//! - ADB (`adb::device_info::read_adb_info`, re-exportado aquí:
//!   `adb.exe shell getprop` y parseo de las
//!   líneas `[clave]: [valor]`, `service call iphonesubinfo 1`
//!   para el IMEI y `command -v su` para la detección de root).
//! - Fastboot (`fastboot.exe getvar`, un getvar por variable).
//! - MTP (campo `MtpSession.device_info`, ya leído al abrir la
//!   sesión; aquí no se manda nada nuevo).
//! - Samsung en modo MTP/normal (`read_samsung_device_info`):
//!   el módem AT primero (`FrpAtSession::open` + `read_at_info`)
//!   y fusión con lo básico de MTP GetDeviceInfo; si el MTP no
//!   abre (driver incompatible, sin WinUSB), aviso y solo AT; si
//!   no hay módem o está ocupado, aviso y solo MTP. La variante
//!   `read_samsung_mtp_info` es la misma fusión pero con la
//!   sesión MTP ya abierta (la usa el modo automático, que ya la
//!   abrió para listar archivos). El listado MTP de archivos no
//!   pasa por aquí: eso sigue siendo solo MTP.
//! - Serial/Unknown (`read_at_only_info`): el equipo no se
//!   detecta en un modo con lector propio (p. ej. un Samsung que
//!   solo expone el módem, o sin interfaces legibles); se intenta
//!   la lectura por AT del módem y, si no hay módem, Err con el
//!   motivo. MassStorage e HID siguen sin lector: no hay fuente
//!   de datos para ellos.
//! - Download/Odin (`read_samsung_download_info`): el módem AT
//!   primero (como SamFw: en Download la info sale del módem,
//!   no de la interfaz USB) y el Odin como enriquecimiento si
//!   abre (versión del protocolo y modelo por DVIF). Leer
//!   información no reinicia el equipo y no lee el PIT: el PIT
//!   es otra acción (respaldo del PIT), no parte de la
//!   información.
//! - EDL (`SaharaSession::hello_handshake`: versión, modo y
//!   tamaño máximo de paquete del HELLO).
//! - Spreadtrum (`SpdSession::version`, `stage` y `transcode`,
//!   todo leído de la sesión, sin mandar nada nuevo).
//! - MediaTek BROM/Preloader (`MtkInfoSession`: `BromSession` por
//!   USB o `BromSerialSession` por serie; `chip_info` y `me_id`,
//!   con llamadas individuales de reserva si `chip_info` falla).
//! - AT por serie (`FrpAtSession::send`: AT+CGMI, AT+CGMM, AT+CGMR,
//!   AT+SWVER, AT+CGSN y las sondas AT+IMEINUM, AT+DEVCONINFO,
//!   AT+VERSNAME=3,2,3, AT+SVCIFPGM=1,4 y AT+SYSSCOPE=1,0;
//!   es el único modo que da el IMEI).
//!
//! Regla de resultados parciales: cada campo que no se puede leer
//! queda en None y suma un aviso; la lectura entera solo falla
//! (Err) si no se pudo leer nada y el error es de transporte.
//! Cada llamada que falla (un getvar, un comando AT, un comando
//! Odin) deja su propio aviso con el error. Los campos de `extra`
//! son detalles opcionales: si no vienen, se omiten sin aviso.
//!
//! Límites conocidos:
//! - Odin no tiene consulta de información del equipo: no hay
//!   modelo, serie ni versión por protocolo; solo la versión del
//!   protocolo negociada y el modelo por DVIF (campo MODEL, si el
//!   equipo contesta al probe). La familia 0x66 se usa para escribir y este módulo
//!   no implementa una lectura de contenido de particiones. El
//!   PIT no es información del equipo: se lee aparte, con su
//!   propia acción de respaldo. Por eso en modo Download la fuente principal de
//!   info es el módem AT (`read_samsung_download_info`): el
//!   Odin solo enriquece si abre. Los campos que SamFw muestra
//!   en Download y no tienen equivalente AT conocido (CSC, AP,
//!   Bit, FWVER 0003, Unique number, DID, storage, disk) quedan
//!   como investigación abierta: no se inventa ningún comando
//!   para ellos.
//! - La información del modo DA de MediaTek vive en
//!   `mtk/da` (`DaSession.info: Option<DaInfo>`, con la
//!   versión del DA y el BBID) y no se duplica aquí: el DA es una
//!   sesión distinta que se abre tras `jump_da`.
//! - La shell de ADB es v1: no devuelve código de salida. Una
//!   respuesta vacía de `getprop` es un aviso, no un fallo.
//! - El IMEI por ADB se intenta con el método clásico
//!   `service call iphonesubinfo 1` (parseo defensivo del
//!   Parcel: solo se aceptan 14-16 dígitos). En Android 10+ la
//!   shell ADB normalmente no puede leerlo y queda en None con
//!   aviso; la fuente fiable sigue siendo AT (AT+CGSN). Y aun
//!   por AT puede no contestar: en un SM-A505G real el módem
//!   contestó AT+CGMI/CGMM/CGMR pero no AT+CGSN; en ese caso el
//!   IMEI queda en None con su aviso y el resto se lee igual.
//! - La detección de root por ADB es solo eso, detección:
//!   `command -v su` y ro.build.tags (test-keys). No ejecuta nada
//!   como root ni intenta elevar privilegios.
//! - En EDL, el chip id (`SaharaSession::chip_id`) necesita el
//!   modo comando de Sahara y queda fuera de este lector: el HELLO
//!   no lo anuncia.
//!
//! `DeviceInfo` (este módulo) no es `nusb::DeviceInfo` (los datos
//! de enumeración USB: VID/PID, interfaces): este es la identidad
//! leída del equipo por su propio protocolo.

//! Layout: el tipo `DeviceInfo` vive en `core::device` y el lector
//! de ADB en `adb::device_info` (ambos re-exportados aquí); los
//! demás lectores por modo viven en submódulos (fastboot, mtp,
//! samsung, at, mtk, edl, spd), los ayudantes comunes en
//! `core::device`, y los tests en `tests.rs`. Las rutas públicas
//! no cambian: `crate::device_info::read_adb_info`, etc.

mod at;
mod edl;
mod fastboot;
mod mtk;
mod mtp;
mod samsung;
mod spd;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use self::at::read_at_info;
#[allow(unused_imports)]
pub use self::edl::read_edl_info;
#[allow(unused_imports)]
pub use self::fastboot::read_fastboot_info;
#[allow(unused_imports)]
pub use self::mtk::read_mtk_info;
#[allow(unused_imports)]
pub use self::mtp::{merge_device_info, read_mtp_info};
#[allow(unused_imports)]
pub use self::samsung::{
    combine_download_info, combine_samsung_info, read_at_only_info, read_odin_info,
    read_samsung_device_info, read_samsung_download_info, read_samsung_mtp_info,
};
#[allow(unused_imports)]
pub use self::spd::read_spd_info;
/// El lector de ADB vive en `adb::device_info` (ver su cabecera);
/// se re-exporta para que `crate::device_info::read_adb_info`
/// siga siendo la ruta pública.
#[allow(unused_imports)]
pub use crate::adb::device_info::read_adb_info;
/// El tipo de datos vive en `core::device` (sin dependencias de
/// protocolos); se re-exporta para que `crate::device_info::
/// DeviceInfo` siga siendo la ruta pública.
#[allow(unused_imports)]
pub use crate::core::device::DeviceInfo;
