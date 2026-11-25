//! Información del equipo (solo lectura): un lector por modo, todos
//! sobre las sesiones que ya existen en el proyecto. Este módulo no
//! abre equipos, no escribe nada, no cambia ningún estado y no
//! flashea: solo pregunta y anota lo que el equipo contesta. Es el
//! módulo más seguro del proyecto.
//!
//! Un lector por modo (fuente entre paréntesis):
//! - ADB (`adb.exe shell getprop` y parseo de las
//!   líneas `[clave]: [valor]`, `service call iphonesubinfo 1`
//!   para el IMEI y `which su` para la detección de root).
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
//!   abre (`device_model_code`: versión del protocolo y código
//!   de modelo). Leer información no reinicia el equipo y no
//!   lee el PIT: el PIT es otra acción (respaldo del PIT), no
//!   parte de la información.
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
//!   protocolo negociada y el código de modelo (si el equipo lo
//!   da). La familia 0x66 se usa para escribir y este módulo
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
//!   `which su` y ro.build.tags (test-keys). No ejecuta nada
//!   como root ni intenta elevar privilegios.
//! - En EDL, el chip id (`SaharaSession::chip_id`) necesita el
//!   modo comando de Sahara y queda fuera de este lector: el HELLO
//!   no lo anuncia.
//!
//! `DeviceInfo` (este módulo) no es `nusb::DeviceInfo` (los datos
//! de enumeración USB: VID/PID, interfaces): este es la identidad
//! leída del equipo por su propio protocolo.

//! Layout: el tipo `DeviceInfo` vive aquí; los lectores por
//! modo viven en submódulos (adb, fastboot, mtp, samsung, at,
//! mtk, edl, spd), los ayudantes comunes en `common`, y los
//! tests en `tests.rs`. Las rutas públicas no cambian:
//! `crate::core::device_info::read_adb_info`, etc.

mod adb;
mod at;
mod common;
mod edl;
mod fastboot;
mod mtk;
mod mtp;
mod samsung;
mod spd;

#[cfg(test)]
mod tests;

use crate::core::usb_monitor::DeviceMode;

#[allow(unused_imports)]
pub use self::adb::read_adb_info;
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

/// Información leída de un equipo en un modo. Los campos que no se
/// pudieron leer quedan en None y el motivo en `warnings`; `extra`
/// lleva los detalles propios de cada modo como pares clave/valor.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    /// Modo en el que se leyó la información.
    pub mode: DeviceMode,
    /// Fabricante (ADB: ro.product.manufacturer; MTP/AT: el equipo).
    pub manufacturer: Option<String>,
    /// Modelo (ADB: ro.product.model; MTP/AT: el equipo).
    pub model: Option<String>,
    /// Número de serie (ADB: ro.serialno; MTP: serial_number).
    pub serial: Option<String>,
    /// IMEI (AT: AT+CGSN; ADB: service call iphonesubinfo 1,
    /// restringido en Android 10+).
    pub imei: Option<String>,
    /// Versión de Android (ADB: ro.build.version.release).
    pub android_version: Option<String>,
    /// Nivel de API (ADB: ro.build.version.sdk).
    pub sdk: Option<u32>,
    /// Versión del bootloader (ADB: ro.bootloader; Fastboot:
    /// version-bootloader).
    pub bootloader_version: Option<String>,
    /// Versión de la banda base (ADB: gsm.version.baseband;
    /// Fastboot: version-baseband).
    pub baseband_version: Option<String>,
    /// Código del chip (MediaTek: hw_code, p. ej. 0x6789).
    pub hw_code: Option<u16>,
    /// Nombre del chip/hardware, si se conoce (ADB: ro.hardware,
    /// p. ej. exynos7885; MediaTek: MT6789...).
    pub chip: Option<String>,
    /// Detalles propios del modo, como pares clave/valor.
    pub extra: Vec<(String, String)>,
    /// Avisos: un campo que no se pudo leer o una llamada que falló.
    pub warnings: Vec<String>,
}

impl DeviceInfo {
    /// Información vacía para un modo; los lectores la rellenan.
    pub fn new(mode: DeviceMode) -> Self {
        Self {
            mode,
            manufacturer: None,
            model: None,
            serial: None,
            imei: None,
            android_version: None,
            sdk: None,
            bootloader_version: None,
            baseband_version: None,
            hw_code: None,
            chip: None,
            extra: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// True si no se leyó ningún campo ni detalle: la lectura no
    /// sacó nada del equipo.
    pub fn is_empty(&self) -> bool {
        self.manufacturer.is_none()
            && self.model.is_none()
            && self.serial.is_none()
            && self.imei.is_none()
            && self.android_version.is_none()
            && self.sdk.is_none()
            && self.bootloader_version.is_none()
            && self.baseband_version.is_none()
            && self.hw_code.is_none()
            && self.chip.is_none()
            && self.extra.is_empty()
    }

    /// Solo lo que se pudo leer: cada campo con valor sale en
    /// su línea; los que no se pudieron leer NO aparecen (ni
    /// "-" ni fila vacía). Luego los detalles de `extra` y al
    /// final los avisos, si los hay. Si no se leyó nada, un
    /// aviso corto en vez de una lista vacía.
    pub fn display(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("mode: {}\n", self.mode.label()));
        if let Some(value) = &self.manufacturer {
            out.push_str(&format!("manufacturer: {value}\n"));
        }
        if let Some(value) = &self.model {
            out.push_str(&format!("model: {value}\n"));
        }
        if let Some(value) = &self.serial {
            out.push_str(&format!("serial: {value}\n"));
        }
        if let Some(value) = &self.imei {
            out.push_str(&format!("imei: {value}\n"));
        }
        if let Some(value) = &self.android_version {
            out.push_str(&format!("android: {value}\n"));
        }
        if let Some(value) = self.sdk {
            out.push_str(&format!("sdk: {value}\n"));
        }
        if let Some(value) = &self.bootloader_version {
            out.push_str(&format!("bootloader: {value}\n"));
        }
        if let Some(value) = &self.baseband_version {
            out.push_str(&format!("baseband: {value}\n"));
        }
        if let Some(value) = self.hw_code {
            out.push_str(&format!("hw code: 0x{value:04x}\n"));
        }
        if let Some(value) = &self.chip {
            out.push_str(&format!("chip: {value}\n"));
        }
        for (key, value) in &self.extra {
            out.push_str(&format!("{key}: {value}\n"));
        }
        if self.is_empty() {
            out.push_str("no se pudo leer información del equipo\n");
        }
        if !self.warnings.is_empty() {
            out.push_str("warnings:\n");
            for warning in &self.warnings {
                out.push_str(&format!("  ! {warning}\n"));
            }
        }
        out.trim_end().to_string()
    }
}
