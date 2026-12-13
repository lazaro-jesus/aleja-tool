// huawei/detect.rs — Detección del equipo Huawei en sus dos
// modos: COM 1.0 (DOWNLOAD_VCOM por serie) y fastboot por USB.
//
// COM 1.0 se detecta por VID/PID del puerto serie
// (0x12D1/0x3609, verificado en PotatoNV/UsbController.cs y
// en hisi-idt: IDT_VID/IDT_PID) con la espera de puerto de
// ALEJA (port_wait): el procedimiento arranca y espera a que
// aparezca el puerto, no falla de inmediato.
// Fastboot es el USB estándar 0x18D1/0xD00D (el mismo VID/PID
// que usa Potato.Fastboot).

use std::time::Duration;

use nusb::{DeviceInfo, MaybeFuture};
use serialport::SerialPortInfo;

use crate::core::port_wait::{wait_for_usb_or_serial_port, PortAppearance};

use super::vcom::{VCOM_PRODUCT_ID, VCOM_VENDOR_ID};

/// VID/PID del fastboot estándar (Google, también Huawei).
pub const FASTBOOT_VENDOR_ID: u16 = 0x18D1;
pub const FASTBOOT_PRODUCT_ID: u16 = 0xD00D;

/// True si el puerto serie es un HUAWEI USB COM 1.0
/// (VID/PID de descarga HiSilicon).
pub fn is_com1_port(info: &SerialPortInfo) -> bool {
    match &info.port_type {
        serialport::SerialPortType::UsbPort(usb) => {
            usb.vid == VCOM_VENDOR_ID && usb.pid == VCOM_PRODUCT_ID
        }
        _ => false,
    }
}

/// Puertos COM 1.0 visibles ahora mismo.
pub fn list_com1_ports() -> Vec<String> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .filter(is_com1_port)
        .map(|info| info.port_name)
        .collect()
}

/// Espera a que aparezca un COM 1.0 (el usuario hace el
/// testpoint y conecta el cable mientras se espera). None si
/// se agota el timeout o se cancela con Stop.
pub fn wait_for_com1(timeout: Duration) -> Option<String> {
    match wait_for_usb_or_serial_port(|_| false, is_com1_port, timeout) {
        Some(PortAppearance::Serial(name)) => Some(name),
        _ => None,
    }
}

/// True si el DeviceInfo es un fastboot (VID/PID estándar).
pub fn is_fastboot_device(info: &DeviceInfo) -> bool {
    info.vendor_id() == FASTBOOT_VENDOR_ID && info.product_id() == FASTBOOT_PRODUCT_ID
}

/// Primer fastboot visible ahora mismo, si hay alguno.
pub fn find_fastboot_device() -> Option<DeviceInfo> {
    nusb::list_devices()
        .wait()
        .ok()?
        .into_iter()
        .find(is_fastboot_device)
}

/// Espera a que aparezca un fastboot por USB (tras subir el
/// bootloader a RAM el equipo re-enumera en fastboot). None
/// si se agota el timeout.
pub fn wait_for_fastboot(timeout: Duration) -> Option<DeviceInfo> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(info) = find_fastboot_device() {
            return Some(info);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        if crate::core::cancel::cancel_requested() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serialport::UsbPortInfo;

    fn com1_port(name: &str) -> SerialPortInfo {
        SerialPortInfo {
            port_name: name.to_string(),
            port_type: serialport::SerialPortType::UsbPort(UsbPortInfo {
                vid: VCOM_VENDOR_ID,
                pid: VCOM_PRODUCT_ID,
                serial_number: None,
                manufacturer: None,
                product: None,
            }),
        }
    }

    #[test]
    fn is_com1_port_matches_vid_pid() {
        assert!(is_com1_port(&com1_port("COM3")));
        let other = SerialPortInfo {
            port_name: "COM4".to_string(),
            port_type: serialport::SerialPortType::UsbPort(UsbPortInfo {
                vid: 0x12D1,
                pid: 0x3608,
                serial_number: None,
                manufacturer: None,
                product: None,
            }),
        };
        assert!(!is_com1_port(&other));
        let unknown = SerialPortInfo {
            port_name: "COM5".to_string(),
            port_type: serialport::SerialPortType::Unknown,
        };
        assert!(!is_com1_port(&unknown));
    }
}
