//! iPhone / iPad por libimobiledevice (CLIs empaquetados).
//!
//! Alcance: detección por USB (normal, Recovery, DFU),
//! información del equipo (`ideviceinfo`), diagnóstico
//! (batería por `idevicediagnostics`, almacenamiento por
//! `ideviceinfo -q com.apple.disk_usage`, reinicio/apagado
//! por `idevicediagnostics` y captura de pantalla por
//! `idevicescreenshot`), gestión de apps
//! (`ideviceinstaller`: listar, instalar/actualizar .ipa
//! firmado y desinstalar), log en vivo (`idevicesyslog`)
//! y crash reports (`idevicecrashreport`: copia sin
//! borrar del equipo, con el `.crash` legible extraído),
//! copia de seguridad local (`idevicebackup2`: crear
//! backup, listar copias, ver detalles y restaurar con
//! confirmación), archivos y fotos por AFC (cliente en
//! Rust con el crate `idevice`: listar, bajar y subir en
//! `/var/mobile/Media` y Documents de apps por House
//! Arrest), informe de verificación (`report.rs`: reúne
//! modelo, iOS, batería, almacenamiento, apps, copias
//! locales y estado del motor en un documento Markdown,
//! con avisos cuando algo no se puede leer), entrar y salir
//! de Recovery,
//! actualizar/restaurar con IPSW firmado por Apple
//! (`idevicerestore`) y comunicación con Recovery/DFU por
//! `irecovery`. El motor son los ejecutables de
//! libimobiledevice para Windows (MinGW/UCRT64) en
//! `assets/libimobiledevice/` (ver assets.rs y ENGINE.md):
//! mismo patrón que platform-tools para ADB/Fastboot.
//!
//! LÍMITES (por diseño):
//! - Sin bypass de passcode, sin Activation Lock/iCloud,
//!   sin MDM y sin desbloqueo de operadora: nada que burle
//!   seguridad de Apple.
//! - Sin exploits: `irecovery -k` (payload limera1n) no
//!   está implementado y `-f` solo acepta iBSS/iBEC de un
//!   IPSW firmado.
//! - Entrar a DFU es manual (botones del equipo): no hay
//!   comando por software.
//! - Solo .ipa firmado: iOS rechaza instalar un paquete
//!   sin firma válida para el equipo; no hay sideload de
//!   apps sin firmar ni tiendas alternativas.
//! - El override del tamaño declarado del cryptex solo
//!   surte efecto con el idevicerestore con el parche de
//!   3SENN (ver restore.rs): es una opción, nunca forzado.
//! - Requisito previo no empaquetable: Apple Mobile Device
//!   Support (driver + servicio de Apple) para el modo
//!   normal; Recovery/DFU van por libusb y no lo necesitan.

pub mod afc;
pub mod apps;
pub mod assets;
pub mod backup;
pub mod cli;
pub mod crash;
pub mod dfu;
pub mod diagnostics;
pub mod info;
pub mod modes;
pub mod report;
pub mod restore;
pub mod syslog;

pub use afc::{
    device_info as afc_device_info, download_file, list_app_documents, list_dir as afc_list_dir,
    make_dir as afc_make_dir, remove_entry as afc_remove_entry, upload_file as afc_upload_file,
    AfcEntry, AFC_ROOT, PHOTOS_DIR,
};
pub use apps::{AppListScope, InstalledApp};
pub use assets::{apps_ready, extended_ready, missing_apps_files, missing_extended_files};
pub use backup::{
    list_local_backups, BackupInfo, BackupOptions, BackupRestoreOptions, LocalBackup,
};
pub use cli::{
    apple_mobile_device_status, backup_info, battery_info, create_backup, device_info, dfu_query,
    dfu_send_command, dfu_send_file, download_crash_reports, enter_recovery, exit_recovery,
    generate_report, install_app, list_apps, list_backup_files, list_udids, power_device, restore,
    restore_backup, storage_info, stream_syslog, take_screenshot, uninstall_app, upgrade_app,
    AppleMobileDeviceStatus, APPLE_MOBILE_DEVICE_HINT,
};
pub use crash::{CrashOptions, CrashReport};
pub use dfu::dfu_entry_steps;
pub use diagnostics::PowerAction;
pub use modes::is_apple_device;
pub use report::{EngineCheck, VerificationReport};
pub use restore::{suggest_cryptex_size_mib, validate_cryptex_size_mib, RestoreOptions};
pub use syslog::{SyslogFilter, SyslogLevel, SyslogLine};

/// True si el VID es de Apple (0x05ac): el equipo es un
/// iPhone/iPad (o un equipo Apple en general).
pub fn is_iphone_device(vendor_id: u16) -> bool {
    is_apple_device(vendor_id)
}
