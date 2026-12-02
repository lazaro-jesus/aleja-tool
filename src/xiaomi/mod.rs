// xiaomi/ — Xiaomi / Redmi / POCO: detección, estado del bootloader
// y entrada a EDL, con Rust y nusb 0.2.9.
//
// Qué cubre (v1 honesta, sin hardware probado todavía):
// - Detección por VID 0x2717 (is_xiaomi_device / is_xiaomi).
// - Estado del bootloader por Fastboot: `oem device-info`
//   (Device unlocked, Device critical unlocked, Charger screen
//   enabled) y `getvar anti` (anti-rollback).
// - Entrada a EDL (Qualcomm 9008): `adb reboot edl` y
//   `fastboot oem edl`. Una vez en EDL, el que habla es el módulo
//   qualcomm/ (Sahara + Firehose): aquí no se duplica nada.
// - Quitar/restaurar las actualizaciones del sistema por ADB
//   (disable_updates.rs): suspender `com.android.updater`,
//   negarle WRITE_SETTINGS y pararlo; reversible con
//   unsuspend + appops allow. Método traído por Lachi
//   (2026-12-02), sin probar aún en un Xiaomi real: en
//   algunas builds de HyperOS el suspend puede fallar y se
//   informa por comando sin parar los demás.
//
// Qué NO cubre, a propósito:
// - El desbloqueo del bootloader con cuenta Mi queda FUERA DE
//   ALCANCE. No es un protocolo local: el desbloqueo oficial exige
//   autenticarse con los servidores de Xiaomi (cuenta Mi vinculada
//   al equipo, espera de días impuesta por el servidor y token de
//   desbloqueo firmado por Xiaomi). No hay comandos Fastboot ni ADB
//   locales que lo hagan, y cualquier herramienta que lo prometa sin
//   pasar por el servidor está mintiendo o usa credenciales robadas.
//   Este módulo solo LEE el estado (bloqueado/desbloqueado) y no
//   intenta desbloquear nada.
// - Tampoco hay bypass de la espera de Mi Unlock ni de la
//   verificación de cuenta: son decisiones del servidor, no del
//   equipo.
//
// Detección: los Xiaomi en ADB/Fastboot se detectan por la interfaz
// (clase 0xFF, subclase 0x42) como cualquier otro Android, así que no
// hace falta un DeviceMode nuevo: el VID solo sirve para el filtro
// rápido (core::usb_monitor::UsbDevice::is_known_android ya incluye
// 0x2717) y para estos helpers.
//
// Sin dependencias nuevas: reutiliza adb/, fastboot/ y qualcomm/.

mod bootloader;
mod disable_updates;

// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::bootloader::{
    anti_rollback, device_info, enter_edl_via_adb, enter_edl_via_fastboot,
    parse_anti_rollback_value, parse_oem_device_info, XiaomiBootloaderInfo,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::disable_updates::{
    disable_xiaomi_system_updates, restore_xiaomi_system_updates, XIAOMI_UPDATER_PACKAGE,
};

/// Vendor ID de Xiaomi (también Redmi y POCO).
pub const XIAOMI_VENDOR_ID: u16 = 0x2717;

/// True si el VID es el de Xiaomi (cualquier PID: los PIDs varían
/// por modelo y por modo, así que el VID es lo que identifica al
/// fabricante).
pub fn is_xiaomi_device(vendor_id: u16) -> bool {
    vendor_id == XIAOMI_VENDOR_ID
}

/// True si el VID/PID es de un Xiaomi. El PID no se usa para decidir:
/// Xiaomi reutiliza PIDs entre modelos y modos (ADB, Fastboot, EDL),
/// así que filtrar por PID daría falsos negativos; el modo lo decide
/// core::usb_monitor::detect_mode por VID/PID conocido o por las
/// interfaces. El parámetro existe para que el llamador pueda pasar
/// el par completo sin desmontarlo.
// Detección de Xiaomi por VID/PID: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn is_xiaomi(vendor_id: u16, _product_id: u16) -> bool {
    is_xiaomi_device(vendor_id)
}

#[cfg(test)]
mod tests {
    use super::{is_xiaomi, is_xiaomi_device, XIAOMI_VENDOR_ID};

    #[test]
    fn xiaomi_vid_is_detected() {
        assert!(is_xiaomi_device(XIAOMI_VENDOR_ID));
        assert!(is_xiaomi_device(0x2717));
        assert!(is_xiaomi(0x2717, 0x4ee0));
    }

    #[test]
    fn other_vids_are_not_xiaomi() {
        assert!(!is_xiaomi_device(0x18d1));
        assert!(!is_xiaomi_device(0x05c6));
        assert!(!is_xiaomi_device(0x04e8));
        assert!(!is_xiaomi(0x05c6, 0x9008));
    }
}
