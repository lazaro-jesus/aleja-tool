// modes.rs — modos USB de un iPhone/iPad (Apple VID 0x05ac).
//
// Detección por VID/PID, sin abrir el dispositivo: la misma
// idea que detect_mode() en core/usb_monitor.rs, pero con la
// tabla de Apple. Los PIDs de Recovery (0x1281) y DFU
// (0x1227) son los de libimobiledevice/usbmuxd; el modo
// normal no tiene un PID único (cada modelo expone el suyo,
// p. ej. 0x12a8), así que cualquier otro PID de Apple se
// clasifica como Normal: es una heurística documentada, no
// una certeza — la confirmación autoritativa del modo normal
// es idevice_id (cli.rs), que solo responde si el driver
// Apple Mobile Device y usbmuxd están activos.
//
// El modo normal también se puede detectar por USB sin
// idevice_id: un iPhone encendido expone la interfaz
// usbmux (clase 0xff, subclase 0xfe, protocolo 0x02), pero
// en Windows esa interfaz solo se ve con el driver Apple
// Mobile Device instalado; sin él, nusb no lista el
// dispositivo como teléfono y la detección por PID es lo
// que queda.

/// VID de Apple.
pub const APPLE_VENDOR_ID: u16 = 0x05ac;

/// PID del modo Recovery (iBoot en recovery).
pub const RECOVERY_PRODUCT_ID: u16 = 0x1281;

/// Segundo PID de Recovery: The Apple Wiki también lista
/// 0x1280 como equipo iOS en modo recovery; se acepta
/// igual que 0x1281.
pub const RECOVERY_PRODUCT_ID_ALT: u16 = 0x1280;

/// PID del modo DFU (Device Firmware Upgrade).
pub const DFU_PRODUCT_ID: u16 = 0x1227;

/// Modo de un equipo Apple visto por USB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IphoneMode {
    /// Encendido, con iOS arrancado (modo normal).
    Normal,
    /// Recovery (iBoot, pantalla "Conectar a iTunes"/cable).
    Recovery,
    /// DFU (pantalla en negro, sin logo).
    Dfu,
    /// VID de Apple pero PID no reconocido, o equipo que no
    /// es Apple.
    Unknown,
}

/// Las etiquetas que se muestran en la interfaz viven en
/// core::usb_monitor::DeviceMode (la GUI y la consola
/// trabajan con DeviceMode, no con IphoneMode).

/// Modo de un equipo por su VID/PID USB. Función pura: no
/// toca USB, solo la tabla de Apple.
///
/// - 0x05ac:0x1281 → Recovery.
/// - 0x05ac:0x1227 → DFU.
/// - 0x05ac con cualquier otro PID → Normal (heurística:
///   el modo normal no tiene PID único; ver el encabezado).
/// - Cualquier otro VID → Unknown.
pub fn mode_for_usb(vendor_id: u16, product_id: u16) -> IphoneMode {
    if vendor_id != APPLE_VENDOR_ID {
        return IphoneMode::Unknown;
    }
    match product_id {
        RECOVERY_PRODUCT_ID | RECOVERY_PRODUCT_ID_ALT => IphoneMode::Recovery,
        DFU_PRODUCT_ID => IphoneMode::Dfu,
        _ => IphoneMode::Normal,
    }
}

/// True si el VID es de Apple (0x05ac).
pub fn is_apple_device(vendor_id: u16) -> bool {
    vendor_id == APPLE_VENDOR_ID
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_and_dfu_pids_are_recognized() {
        assert_eq!(mode_for_usb(0x05ac, 0x1281), IphoneMode::Recovery);
        // El PID alternativo de Recovery también vale.
        assert_eq!(mode_for_usb(0x05ac, 0x1280), IphoneMode::Recovery);
        assert_eq!(mode_for_usb(0x05ac, 0x1227), IphoneMode::Dfu);
    }

    #[test]
    fn any_other_apple_pid_is_normal() {
        // 0x12a8 es un PID de iPhone encendido; la tabla no
        // enumera los PIDs normales uno a uno (ver el
        // encabezado): cualquier otro PID Apple es Normal.
        assert_eq!(mode_for_usb(0x05ac, 0x12a8), IphoneMode::Normal);
        assert_eq!(mode_for_usb(0x05ac, 0x12a0), IphoneMode::Normal);
    }

    #[test]
    fn non_apple_vid_is_unknown() {
        assert_eq!(mode_for_usb(0x04e8, 0x1281), IphoneMode::Unknown);
        assert_eq!(mode_for_usb(0x2717, 0x1227), IphoneMode::Unknown);
    }
}
