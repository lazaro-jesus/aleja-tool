// driver.rs — estado del driver ligado a una interfaz USB
// (diagnóstico, solo Windows).
//
// El módulo de test lo usa para decir POR QUÉ el USB propio
// no abre la interfaz ADB: nusb solo acepta interfaces cuyo
// servicio sea WinUSB (o el compuesto genérico usbccgp); el
// driver de Samsung liga otro servicio y el claim falla con
// "incompatible driver". Aquí se lee el servicio real
// (SPDRP_SERVICE) del hijo MI_xx de la interfaz ADB con
// SetupAPI, sin tocar el driver ni el equipo.
//
// En Linux no hay SetupAPI: devuelve None ("no aplica").

use crate::core::usb_monitor::UsbDevice;

/// ¿El hardware ID es el hijo MI_xx de la interfaz indicada?
/// Los IDs son del tipo `USB\VID_04E8&PID_6860&MI_04` (a veces
/// con `&REV_...` detrás). Función pura: sin hardware.
pub fn hardware_id_matches(hwid: &str, vid: u16, pid: u16, mi: u8) -> bool {
    let want = format!("VID_{vid:04X}&PID_{pid:04X}&MI_{mi:02X}");
    hwid.to_uppercase().contains(&want)
}

/// ¿Este servicio deja a nusb abrir la interfaz? WinUSB es el
/// caso bueno; usbccgp es el compuesto genérico que nusb
/// también acepta (ver nusb claim_interface). Cualquier otro
/// servicio (driver de Samsung, etc.) es el bloqueador.
pub fn service_is_winusb(service: &str) -> bool {
    service.eq_ignore_ascii_case("WinUSB") || service.eq_ignore_ascii_case("usbccgp")
}

/// Número de la interfaz ADB (ff:42:01) en el resumen del
/// equipo, si la expone.
pub fn adb_interface_number(device: &UsbDevice) -> Option<u8> {
    device
        .interfaces
        .iter()
        .find(|iface| iface.class == 0xff && iface.subclass == 0x42 && iface.protocol == 0x01)
        .map(|iface| iface.number)
}

/// Servicio (SPDRP_SERVICE) ligado al hijo MI_xx de la
/// interfaz ADB del equipo (VID/PID + número de interfaz).
/// None si no se encuentra el dispositivo, si no hay interfaz
/// ADB o si la plataforma no es Windows.
pub fn adb_interface_service(vid: u16, pid: u16, interface_number: u8) -> Option<String> {
    #[cfg(windows)]
    {
        windows_service(vid, pid, interface_number)
    }
    #[cfg(not(windows))]
    {
        let _ = (vid, pid, interface_number);
        None
    }
}

#[cfg(windows)]
fn windows_service(vid: u16, pid: u16, interface_number: u8) -> Option<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_ALLCLASSES, DIGCF_PRESENT, SPDRP_HARDWAREID, SPDRP_SERVICE,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
        SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    unsafe {
        let enumerator: Vec<u16> = "USB".encode_utf16().chain(std::iter::once(0)).collect();
        let hdev = SetupDiGetClassDevsW(
            std::ptr::null(),
            enumerator.as_ptr(),
            std::ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        );
        // HDEVINFO es isize en windows-sys 0.61; el valor
        // inválido es INVALID_HANDLE_VALUE (-1) como isize.
        if hdev == INVALID_HANDLE_VALUE as isize {
            return None;
        }
        let mut index: u32 = 0;
        let mut found: Option<String> = None;
        loop {
            let mut info: SP_DEVINFO_DATA = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(hdev, index, &mut info) == 0 {
                break;
            }
            index += 1;
            let hwids = device_property_strings(hdev, &info, SPDRP_HARDWAREID);
            let matches = hwids
                .iter()
                .any(|hwid| hardware_id_matches(hwid, vid, pid, interface_number));
            if matches {
                found = device_property_string(hdev, &info, SPDRP_SERVICE);
                break;
            }
        }
        SetupDiDestroyDeviceInfoList(hdev);
        found
    }
}

/// Lee una propiedad de registro multi-cadena (REG_MULTI_SZ,
/// como los hardware IDs) y la devuelve como lista.
#[cfg(windows)]
unsafe fn device_property_strings(
    hdev: isize,
    info: &windows_sys::Win32::Devices::DeviceAndDriverInstallation::SP_DEVINFO_DATA,
    property: u32,
) -> Vec<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::SetupDiGetDeviceRegistryPropertyW;
    unsafe {
        let mut required: u32 = 0;
        let mut reg_type: u32 = 0;
        // Primera llamada: solo para saber el tamaño necesario.
        SetupDiGetDeviceRegistryPropertyW(
            hdev,
            info,
            property,
            &mut reg_type,
            std::ptr::null_mut(),
            0,
            &mut required,
        );
        if required == 0 {
            return Vec::new();
        }
        let mut buffer = vec![0u8; required as usize];
        let ok = SetupDiGetDeviceRegistryPropertyW(
            hdev,
            info,
            property,
            &mut reg_type,
            buffer.as_mut_ptr(),
            required,
            &mut required,
        );
        if ok == 0 {
            return Vec::new();
        }
        // UTF-16 multi-sz: cadenas separadas por NUL, doble NUL
        // al final.
        let units = required as usize / 2;
        let wide: &[u16] = std::slice::from_raw_parts(buffer.as_ptr() as *const u16, units);
        let text = String::from_utf16_lossy(wide);
        text.split('\0')
            .filter(|part| !part.is_empty())
            .map(|part| part.to_string())
            .collect()
    }
}

/// Lee una propiedad de registro de una sola cadena (REG_SZ,
/// como el servicio) y la devuelve.
#[cfg(windows)]
unsafe fn device_property_string(
    hdev: isize,
    info: &windows_sys::Win32::Devices::DeviceAndDriverInstallation::SP_DEVINFO_DATA,
    property: u32,
) -> Option<String> {
    device_property_strings(hdev, info, property)
        .into_iter()
        .next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_id_matches_mi_child() {
        assert!(hardware_id_matches(
            "USB\\VID_04E8&PID_6860&MI_04",
            0x04e8,
            0x6860,
            4
        ));
        assert!(hardware_id_matches(
            "USB\\VID_04E8&PID_6860&MI_04&REV_0100",
            0x04e8,
            0x6860,
            4
        ));
        // El padre (sin MI) no es el hijo de la interfaz.
        assert!(!hardware_id_matches(
            "USB\\VID_04E8&PID_6860",
            0x04e8,
            0x6860,
            4
        ));
        // Otra interfaz u otro equipo no coinciden.
        assert!(!hardware_id_matches(
            "USB\\VID_04E8&PID_6860&MI_01",
            0x04e8,
            0x6860,
            4
        ));
        assert!(!hardware_id_matches(
            "USB\\VID_2717&PID_6860&MI_04",
            0x04e8,
            0x6860,
            4
        ));
    }

    #[test]
    fn service_is_winusb_accepts_both_names() {
        assert!(service_is_winusb("WinUSB"));
        assert!(service_is_winusb("winusb"));
        assert!(service_is_winusb("usbccgp"));
        assert!(!service_is_winusb("ssudbus"));
        assert!(!service_is_winusb(""));
    }
}
