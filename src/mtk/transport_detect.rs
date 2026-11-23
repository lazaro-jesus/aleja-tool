// mtk/transport_detect.rs — Reconocimiento del driver MTK antes de abrir.
//
// Decisión del usuario (2026-11-22): la herramienta RECONOCE qué
// transporte usar ANTES de abrir el dispositivo — nada de probar
// nusb y, si falla, reintentar con rusb:
//   driver WinUSB        -> nusb (BulkChannel)
//   puerto COM (VCOM)    -> serie (BromSerialSession)
//   filtro libusb-win32  -> rusb (RusbChannel)
// Si la detección no puede determinar el driver, se informa claro
// lo que se encontró (VID/PID, servicio, filtros, COM) en vez de
// ciclar transportes.
//
// Cómo se detecta (Windows, SetupAPI — la misma API que el proyecto
// ya usa para los nombres amistosos de los puertos Samsung en
// samsung/frp/mod.rs): libusb identifica el driver en este orden
// (windows_winusb.c): SPDRP_SERVICE, luego SPDRP_UPPERFILTERS,
// luego SPDRP_LOWERFILTERS. El filtro libusb-win32 se instala como
// UpperFilters con el servicio "libusb0" (libusb0.sys); WinUSB se
// ve como servicio "WinUSB". El puerto COM se busca en
// serialport::available_ports() por VID/PID.
//
// Fuera de Windows no hay SetupAPI: la detección devuelve WinUSB
// (nusb), que es el comportamiento de antes (la herramienta es
// solo para Windows; en Linux solo se compila y se prueba).

use std::time::Duration;

use serialport::SerialPortInfo;

use crate::core::bulk_channel::ChannelError;
use crate::core::port_wait::{
    wait_for_usb_or_serial_port, PortAppearance, DEFAULT_PORT_WAIT_TIMEOUT,
};
use crate::core::usb_monitor::UsbDevice;

use super::{MTK_BROM_PIDS, MTK_PRELOADER_PIDS, MTK_VENDOR_ID};

/// Transporte USB/serie que le toca a un equipo MTK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MtkTransport {
    /// Driver WinUSB: nusb.
    Nusb,
    /// Filtro libusb-win32: rusb.
    Rusb,
    /// Puerto COM (driver VCOM de MediaTek): serie.
    Serial,
}

impl MtkTransport {
    /// Nombre legible para el log (qué transporte se eligió y por qué).
    pub fn label(self) -> &'static str {
        match self {
            MtkTransport::Nusb => "WinUSB (nusb)",
            MtkTransport::Rusb => "libusb-win32 filter (rusb)",
            MtkTransport::Serial => "serial COM (VCOM)",
        }
    }
}

/// Lo que SetupAPI (y la enumeración serie) encontró de un
/// dispositivo: servicio instalado y filtros, y su puerto COM si
/// lo expone.
#[derive(Debug, Default, Clone)]
pub struct DriverFacts {
    /// Servicio del driver (SPDRP_SERVICE): "WinUSB",
    /// "libusb0", el del VCOM de MediaTek, u otro.
    pub service: Option<String>,
    /// Filtros superiores (SPDRP_UPPERFILTERS): el filtro
    /// libusb-win32 se instala aquí como "libusb0".
    pub upper_filters: Vec<String>,
    /// Filtros inferiores (SPDRP_LOWERFILTERS).
    pub lower_filters: Vec<String>,
    /// Puerto COM del dispositivo, si lo expone (p. ej. "COM23").
    pub com_port: Option<String>,
}

/// Clasifica el transporte por los hechos del driver (puro, sin
/// hardware; testeable). Precedencia: servicio WinUSB > puerto COM
/// > filtro libusb0 (superior o inferior). None si no se puede
/// determinar. El COM va antes que el filtro porque un puerto COM
/// demuestra que el driver VCOM está ligado y es dueño del equipo,
/// mientras que el filtro no garantiza que libusb pueda abrirlo
/// (verificado en hardware 2026-11-22: A125U1 con VCOM + filtro,
/// rusb daba "Access denied" y el serie funcionaba).
pub fn classify_driver(facts: &DriverFacts) -> Option<MtkTransport> {
    if matches!(facts.service.as_deref(), Some(service) if service.eq_ignore_ascii_case("WinUSB"))
    {
        return Some(MtkTransport::Nusb);
    }
    if facts.com_port.is_some() {
        return Some(MtkTransport::Serial);
    }
    let has_libusb_filter = facts
        .upper_filters
        .iter()
        .chain(facts.lower_filters.iter())
        .any(|filter| filter.eq_ignore_ascii_case("libusb0"));
    if has_libusb_filter {
        return Some(MtkTransport::Rusb);
    }
    None
}

/// True si el VID/PID es un MediaTek en BROM/Preloader (misma
/// tabla que detect_mode en core/usb_monitor.rs). Puro, testeable.
pub fn is_mtk_brom_or_preloader_ids(vendor_id: u16, product_id: u16) -> bool {
    vendor_id == MTK_VENDOR_ID
        && (MTK_BROM_PIDS.contains(&product_id) || MTK_PRELOADER_PIDS.contains(&product_id))
}

/// True si el dispositivo USB es un MediaTek en BROM/Preloader.
pub fn is_mtk_brom_or_preloader(device: &UsbDevice) -> bool {
    is_mtk_brom_or_preloader_ids(device.vendor_id, device.product_id)
}

/// True si el puerto serie es de un MediaTek (VID 0x0e8d): el
/// driver VCOM expone el mismo VID que el USB.
pub fn is_mtk_serial_port(port: &SerialPortInfo) -> bool {
    match &port.port_type {
        serialport::SerialPortType::UsbPort(info) => info.vid == MTK_VENDOR_ID,
        _ => false,
    }
}

/// Tiempo de espera por defecto para que aparezca el puerto MTK
/// al arrancar un procedimiento COM (el de port_wait).
pub const MTK_PORT_WAIT_TIMEOUT: Duration = DEFAULT_PORT_WAIT_TIMEOUT;

/// Espera a que aparezca el puerto MTK (USB o serie). Devuelve lo
/// primero que aparezca. None si se agota el timeout o se cancela
/// (botón Stop en GUI; Ctrl+C en consola).
pub fn wait_for_mtk_port(timeout: Duration) -> Option<PortAppearance> {
    wait_for_usb_or_serial_port(is_mtk_brom_or_preloader, is_mtk_serial_port, timeout)
}

/// Primer puerto serie MTK presente ahora mismo (p. ej. "COM23"),
/// si lo hay. Para el aviso tras una espera sin resultado: si el
/// equipo está como COM, toca el flujo BROM por serie.
pub fn find_mtk_serial_port() -> Option<String> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .find(|port| is_mtk_serial_port(port))
        .map(|port| port.port_name)
}

/// Reconoce el transporte de un equipo MTK por su VID/PID antes
/// de abrirlo. En Windows consulta SetupAPI; fuera de Windows
/// devuelve WinUSB (nusb), el comportamiento de antes. Si la
/// detección no determina el driver, el error dice lo que se
/// encontró (servicio, filtros, COM) en vez de probar otro
/// transporte.
pub fn detect_mtk_transport(vendor_id: u16, product_id: u16) -> Result<MtkTransport, ChannelError> {
    #[cfg(windows)]
    {
        let facts = gather_driver_facts(vendor_id, product_id);
        match classify_driver(&facts) {
            Some(transport) => Ok(transport),
            None => Err(ChannelError::Usb(describe_undetermined(
                vendor_id, product_id, &facts,
            ))),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (vendor_id, product_id);
        Ok(MtkTransport::Nusb)
    }
}

/// Hechos del driver de un equipo MTK por VID/PID (Windows:
/// SetupAPI + enumeración serie; fuera de Windows: vacío).
/// La usa open_mtk_brom para abrir por serie el equipo USB con
/// driver VCOM (qué puerto COM es) además de detect_mtk_transport.
pub(crate) fn gather_driver_facts(vendor_id: u16, product_id: u16) -> DriverFacts {
    #[cfg(windows)]
    {
        let mut facts = DriverFacts::default();
        gather_driver_facts_windows(vendor_id, product_id, &mut facts);
        if facts.com_port.is_none() {
            facts.com_port = find_serial_port_for(vendor_id, product_id);
        }
        facts
    }
    #[cfg(not(windows))]
    {
        let _ = (vendor_id, product_id);
        DriverFacts::default()
    }
}

/// Puerto serie de un equipo MTK concreto (VID/PID exactos), si
/// lo expone ahora mismo.
fn find_serial_port_for(vendor_id: u16, product_id: u16) -> Option<String> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .find(|port| match &port.port_type {
            serialport::SerialPortType::UsbPort(info) => {
                info.vid == vendor_id && info.pid == product_id
            }
            _ => false,
        })
        .map(|port| port.port_name)
}

/// Informe legible de una detección sin resultado: VID/PID y todo
/// lo que se encontró (servicio, filtros, COM).
pub fn describe_undetermined(vendor_id: u16, product_id: u16, facts: &DriverFacts) -> String {
    let service = facts.service.clone().unwrap_or_else(|| "unknown".to_string());
    let upper = if facts.upper_filters.is_empty() {
        "none".to_string()
    } else {
        facts.upper_filters.join(", ")
    };
    let lower = if facts.lower_filters.is_empty() {
        "none".to_string()
    } else {
        facts.lower_filters.join(", ")
    };
    let com = facts
        .com_port
        .clone()
        .unwrap_or_else(|| "none".to_string());
    format!(
        "could not determine the driver for the MTK device [{vendor_id:04x}:{product_id:04x}]: \
         service '{service}', upper filters [{upper}], lower filters [{lower}], COM port {com}. \
         Install WinUSB (nusb), the libusb-win32 filter (rusb), or use the MTK BROM over COM flow if the device shows as a COM port"
    )
}

/// Lee servicio y filtros de un dispositivo por su hardware ID
/// (Windows, SetupAPI). Misma forma de enumerar que
/// friendly_names_by_port_windows en samsung/frp/mod.rs, pero
/// sobre todas las clases (DIGCF_ALLCLASSES) y comparando el
/// hardware ID USB\VID_xxxx&PID_yyyy.
#[cfg(windows)]
fn gather_driver_facts_windows(vendor_id: u16, product_id: u16, facts: &mut DriverFacts) {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        DIGCF_ALLCLASSES, DIGCF_PRESENT, SPDRP_HARDWAREID, SPDRP_LOWERFILTERS, SPDRP_SERVICE,
        SPDRP_UPPERFILTERS, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    // El hardware ID trae el VID/PID así: "USB\VID_0E8D&PID_0003"
    // (a veces con "&REV_xxxx" detrás): basta el prefijo.
    let wanted = format!("usb\\vid_{vendor_id:04x}&pid_{product_id:04x}");
    let hdev = unsafe {
        SetupDiGetClassDevsW(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        )
    };
    if hdev == INVALID_HANDLE_VALUE as isize {
        return;
    }
    let mut index = 0u32;
    loop {
        let mut devinfo: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
        devinfo.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInfo(hdev, index, &mut devinfo) } == 0 {
            // Fin de la lista (ERROR_NO_MORE_ITEMS) u otro error:
            // se corta con lo que haya.
            break;
        }
        index += 1;
        let hardware_ids = registry_multi_string(hdev, &mut devinfo, SPDRP_HARDWAREID);
        let matches = hardware_ids
            .iter()
            .any(|id| id.to_lowercase().starts_with(&wanted));
        if !matches {
            continue;
        }
        facts.service = registry_string(hdev, &mut devinfo, SPDRP_SERVICE);
        facts.upper_filters = registry_multi_string(hdev, &mut devinfo, SPDRP_UPPERFILTERS);
        facts.lower_filters = registry_multi_string(hdev, &mut devinfo, SPDRP_LOWERFILTERS);
        break;
    }
    unsafe { SetupDiDestroyDeviceInfoList(hdev) };
}

/// Una propiedad de registro REG_SZ como String. None si no
/// existe, está vacía o no se pudo leer.
#[cfg(windows)]
fn registry_string(
    hdev: windows_sys::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    devinfo: &mut windows_sys::Win32::Devices::DeviceAndDriverInstallation::SP_DEVINFO_DATA,
    property: u32,
) -> Option<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::SetupDiGetDeviceRegistryPropertyW;

    let mut buffer = [0u16; 512];
    let mut reg_type = 0u32;
    let ok = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            hdev,
            devinfo,
            property,
            &mut reg_type,
            buffer.as_mut_ptr() as *mut u8,
            (buffer.len() * 2) as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..end]);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Una propiedad de registro REG_MULTI_SZ como lista de String
/// (las vacías se descartan). Vacío si no existe o no se pudo leer.
#[cfg(windows)]
fn registry_multi_string(
    hdev: windows_sys::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    devinfo: &mut windows_sys::Win32::Devices::DeviceAndDriverInstallation::SP_DEVINFO_DATA,
    property: u32,
) -> Vec<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::SetupDiGetDeviceRegistryPropertyW;

    let mut buffer = [0u16; 1024];
    let mut reg_type = 0u32;
    let ok = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            hdev,
            devinfo,
            property,
            &mut reg_type,
            buffer.as_mut_ptr() as *mut u8,
            (buffer.len() * 2) as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Vec::new();
    }
    // REG_MULTI_SZ: cadenas separadas por \0, terminadas en \0\0;
    // el resto del búfer son ceros que se descartan como vacíos.
    String::from_utf16_lossy(&buffer)
        .split('\0')
        .filter(|part| !part.is_empty())
        .map(|part| part.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serialport::{SerialPortType, UsbPortInfo};

    fn facts(service: Option<&str>, upper: &[&str], lower: &[&str], com: Option<&str>) -> DriverFacts {
        DriverFacts {
            service: service.map(|s| s.to_string()),
            upper_filters: upper.iter().map(|s| s.to_string()).collect(),
            lower_filters: lower.iter().map(|s| s.to_string()).collect(),
            com_port: com.map(|s| s.to_string()),
        }
    }

    #[test]
    fn classify_winusb_service_is_nusb() {
        assert_eq!(
            classify_driver(&facts(Some("WinUSB"), &[], &[], None)),
            Some(MtkTransport::Nusb)
        );
    }

    #[test]
    fn classify_libusb0_upper_filter_is_rusb() {
        assert_eq!(
            classify_driver(&facts(None, &["libusb0"], &[], None)),
            Some(MtkTransport::Rusb)
        );
    }

    #[test]
    fn classify_libusb0_lower_filter_is_rusb() {
        assert_eq!(
            classify_driver(&facts(None, &[], &["libusb0"], None)),
            Some(MtkTransport::Rusb)
        );
    }

    #[test]
    fn classify_com_only_is_serial() {
        assert_eq!(
            classify_driver(&facts(None, &[], &[], Some("COM23"))),
            Some(MtkTransport::Serial)
        );
    }

    #[test]
    fn classify_winusb_wins_over_filter_and_com() {
        // Servicio WinUSB con filtro y COM presentes: manda el
        // servicio (el filtro no cambia que el driver sea WinUSB).
        assert_eq!(
            classify_driver(&facts(
                Some("WinUSB"),
                &["libusb0"],
                &[],
                Some("COM23")
            )),
            Some(MtkTransport::Nusb)
        );
    }

    #[test]
    fn classify_com_wins_over_filter() {
        // Puerto COM + filtro libusb0 superior: manda el COM (el
        // VCOM es dueño del equipo; el filtro no garantiza que
        // libusb pueda abrirlo — A125U1, 2026-11-22).
        assert_eq!(
            classify_driver(&facts(None, &["libusb0"], &[], Some("COM23"))),
            Some(MtkTransport::Serial)
        );
    }

    #[test]
    fn classify_com_wins_over_lower_filter() {
        assert_eq!(
            classify_driver(&facts(None, &[], &["libusb0"], Some("COM23"))),
            Some(MtkTransport::Serial)
        );
    }

    #[test]
    fn classify_empty_is_undetermined() {
        assert_eq!(classify_driver(&DriverFacts::default()), None);
    }

    #[test]
    fn classify_service_match_is_case_insensitive() {
        assert_eq!(
            classify_driver(&facts(Some("winusb"), &[], &[], None)),
            Some(MtkTransport::Nusb)
        );
        assert_eq!(
            classify_driver(&facts(None, &["LibUsb0"], &[], None)),
            Some(MtkTransport::Rusb)
        );
    }

    #[test]
    fn describe_undetermined_names_what_was_found() {
        let report = describe_undetermined(
            0x0e8d,
            0x0003,
            &facts(Some("usbser"), &[], &[], Some("COM23")),
        );
        assert!(report.contains("0e8d:0003"));
        assert!(report.contains("usbser"));
        assert!(report.contains("COM23"));
    }

    #[test]
    fn mtk_brom_or_preloader_ids_match_the_known_table() {
        assert!(is_mtk_brom_or_preloader_ids(0x0e8d, 0x0003));
        assert!(is_mtk_brom_or_preloader_ids(0x0e8d, 0x2000));
        assert!(is_mtk_brom_or_preloader_ids(0x0e8d, 0x2001));
        assert!(is_mtk_brom_or_preloader_ids(0x0e8d, 0xD1E9));
        assert!(!is_mtk_brom_or_preloader_ids(0x0e8d, 0x6860));
        assert!(!is_mtk_brom_or_preloader_ids(0x04e8, 0x0003));
    }

    #[test]
    fn mtk_serial_port_matches_mediatek_vid() {
        let port = SerialPortInfo {
            port_name: "COM23".to_string(),
            port_type: SerialPortType::UsbPort(UsbPortInfo {
                vid: 0x0e8d,
                pid: 0x0003,
                serial_number: None,
                manufacturer: None,
                product: None,
            }),
        };
        assert!(is_mtk_serial_port(&port));
        let other = SerialPortInfo {
            port_name: "COM4".to_string(),
            port_type: SerialPortType::UsbPort(UsbPortInfo {
                vid: 0x04e8,
                pid: 0x6860,
                serial_number: None,
                manufacturer: None,
                product: None,
            }),
        };
        assert!(!is_mtk_serial_port(&other));
    }
}
