// samsung — Samsung MTP y Download Mode (Odin), con Rust y nusb 0.2.9
//
// Dos protocolos en un módulo, porque los dos viven en equipos Samsung:
// - MTP (Media Transfer Protocol): acceso a archivos del teléfono en
//   modo "Transferencia de archivos" (mtp.rs).
// - Download Mode (Odin): flasheo de firmware con el protocolo
//   propietario de Samsung (odin.rs): handshake ODIN/LOKE, cajas de
//   1024 bytes, PIT y transferencia de archivos.
// El transporte bulk local vive en transport.rs (delega la
// apertura en BulkChannel::open_interface_matching(): ver su
// cabecera). El bypass FRP por comandos AT
// vive en frp/mod.rs (y frp14.rs dentro de frp/).
//
// Notas de Windows: el MTP bulk propio necesita WinUSB en la
// interfaz (como ADB): si otro driver tiene el equipo (por ejemplo
// WPD/Samsung MTP), claim_interface puede fallar con Busy o con
// "incompatible driver". Cambiar el driver puede desactivar MTP
// normal de Windows. Download ya no lo
// exige: Odin prefiere el COM serie de Download (driver
// Samsung, sin WinUSB) y solo cae al bulk USB —que sí pide
// WinUSB— si no hay un único COM Samsung.

pub mod at_manual;
pub mod csc_at;
pub mod disable_updates;
#[allow(dead_code)]
pub mod download_brom_switch;
pub mod firmware_tar;
pub mod frp;
pub mod mtp;
pub mod odin;
pub mod scatter;
pub mod suddlemod;
mod transport;
pub mod wpd;
#[cfg(windows)]
mod wpd_com;

// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::disable_updates::{
    disable_system_updates, restore_system_updates, DISABLE_UPDATES_PACKAGES,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::firmware_tar::{
    autofill_slots, classify_firmware_file, collect_enabled_slots, flash_firmware_slots,
    flash_firmware_slots_with_plans, inspect_firmware_file, map_plan_to_pit, resolve_mapping_pit,
    should_reboot_after_flash, verify_tar_md5, verify_tar_md5_with_progress, FirmwareSlot,
    FlashSelection, PlannedEntry,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::frp::frp14::{
    probe_android_version, run_frp14_adb_bypass, verify_setup_flags, Frp14AdbReport,
    Frp14AttemptLog, Frp14Guide, Frp14Step, Frp14StepKind, Frp14StepStatus, Frp14Version,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::mtp::{
    MtpDeviceInfo, MtpObject, MtpObjectInfo, MtpSession, MtpStorage, MTP_FORMAT_ASSOCIATION,
    MTP_FORMAT_UNDEFINED, MTP_PARENT_ALL, MTP_PARENT_ROOT,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::odin::{
    find_devices, find_download_device, is_userdata_partition, parse_partition_selection,
    parse_pit, validate_partition_zero_selection, wait_for_download_device,
    zeroable_partitions, FlashProgress, FlashProgressCallback,
    OdinOpener, OdinSession, OdinSessionSlot, PitData, PitEntry, ZeroOverwriteOutcome,
    MAX_ZERO_OVERWRITE_BYTES, ODIN_OPEN_MAX_ATTEMPTS, ODIN_REAPPEAR_TIMEOUT,
    USERDATA_NOT_ZEROABLE_HERE, ZERO_OVERWRITE_NOT_AN_ERASE,
};
pub use self::scatter::{
    default_scatter_dir, scatter_file_name, scatter_from_tars, DEFAULT_PLATFORM,
};
// pub(crate): el constructor de progreso solo lo usan el tar
// de la GUI y el tar de la consola (DeepSeek, revisión del
// lote 3: pub use no puede re-exportar un pub(crate)).
pub(crate) use self::odin::{progress_callback, ProgressCallbackConfig};
