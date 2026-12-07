//! Tipo de datos de la información del equipo y ayudantes para
//! rellenarlo.
//!
//! `DeviceInfo` es solo datos: no abre equipos, no importa ningún
//! protocolo y su única dependencia es `DeviceMode`
//! (`core::usb_monitor`). Por eso vive en `core` y no en
//! `device_info/`: los lectores por modo (`crate::device_info`)
//! importan protocolos, y si el tipo viviera con ellos,
//! `samsung::frp` no podría usarlo sin reintroducir el ciclo
//! `device_info` ↔ `samsung::frp` (el FRP guarda la info leída
//! por ADB en su informe). Los ayudantes (`take_field`,
//! `take_extra`, `finish`…) son igual de puros: solo rellenan
//! campos de `DeviceInfo` y van con el tipo.

use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::DeviceMode;

/// Información leída de un equipo en un modo. Los campos que no se
/// pudieron leer quedan en None y el motivo en `warnings`; `extra`
/// lleva los detalles propios de cada modo como pares clave/valor.
///
/// `DeviceInfo` (este módulo) no es `nusb::DeviceInfo` (los datos
/// de enumeración USB: VID/PID, interfaces): este es la identidad
/// leída del equipo por su propio protocolo.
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

/// Registra un fallo de lectura: aviso con el error, y guarda el
/// primer error de transporte por si al final no se leyó nada.
pub(crate) fn note_error(
    first_error: &mut Option<ChannelError>,
    warnings: &mut Vec<String>,
    label: &str,
    error: ChannelError,
) {
    warnings.push(format!("{label}: {error}"));
    if first_error.is_none() {
        *first_error = Some(error);
    }
}

/// Añade el fallo de cierre de la sesión Odin como aviso a la
/// info leída (si la hubo): un cierre que falla no debe dejar
/// un resultado aparentemente limpio.
pub(crate) fn warn_on_close_error(
    mut info: DeviceInfo,
    close: Result<(), ChannelError>,
) -> DeviceInfo {
    if let Err(error) = close {
        info.warnings.push(format!("Odin end_session: {error}"));
    }
    info
}

/// Cierre común de los lectores: si no se leyó nada y hay un error
/// de transporte guardado, la lectura entera falla con ese error;
/// en cualquier otro caso se devuelve lo leído, con sus avisos.
pub(crate) fn finish(
    info: DeviceInfo,
    first_error: Option<ChannelError>,
) -> Result<DeviceInfo, ChannelError> {
    if info.is_empty() {
        if let Some(error) = first_error {
            return Err(error);
        }
    }
    Ok(info)
}

/// Guarda el valor en el campo si no viene vacío; si no, aviso.
/// Para los campos obligatorios de la estructura.
pub(crate) fn take_field(
    field: &mut Option<String>,
    warnings: &mut Vec<String>,
    label: &str,
    value: Option<&str>,
) {
    match value {
        Some(value) if !value.trim().is_empty() => {
            *field = Some(value.trim().to_string());
        }
        _ => warnings.push(format!("{label} not available")),
    }
}

/// Guarda el valor en `extra` si no viene vacío; si no, nada.
/// Los extras son detalles opcionales, no campos obligatorios.
pub(crate) fn take_extra(extra: &mut Vec<(String, String)>, label: &str, value: Option<&str>) {
    if let Some(value) = value {
        let value = value.trim();
        if !value.is_empty() {
            extra.push((label.to_string(), value.to_string()));
        }
    }
}

/// Guarda el valor en `extra` si no viene vacío; si no, aviso.
/// Para los detalles pedidos (build id, marca, SIM, operadora,
/// flavor, parche, bloqueo, arranque verificado): si faltan se
/// avisa, igual que los campos obligatorios.
pub(crate) fn take_extra_or_warn(
    extra: &mut Vec<(String, String)>,
    warnings: &mut Vec<String>,
    label: &str,
    value: Option<&str>,
) {
    match value {
        Some(value) if !value.trim().is_empty() => {
            extra.push((label.to_string(), value.trim().to_string()));
        }
        _ => warnings.push(format!("{label} not available")),
    }
}
