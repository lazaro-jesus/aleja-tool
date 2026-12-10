#![allow(dead_code)]
// xiaomi/miassistant/ — Xiaomi en modo Mi Assistant
// (Mi Recovery → Connect with MiAssistant), con Rust y nusb.
//
// Protocolo, endpoint y claves: MiForge / MiAssistantTool
// (Apache 2.0, https://github.com/MiForge/MiAssistantTool).
// Implementación propia en Rust, escrita desde cero a partir
// del protocolo; no se copió código ni comentarios de Python.
//
// Qué cubre (fases 0-4: solo lectura + servidor + flash
// + resto de acciones + GUI/consola):
// - Detección USB por la interfaz ADB (0xFF/0x42/0x01) con
//   kill-server previo (el servidor adb retiene el equipo
//   compuesto y el open falla con Access denied si no se
//   mata antes; nunca se corre `adb devices` entre el
//   kill-server y la apertura).
// - Protocolo ADB por cable (CNXN/OPEN/OKAY/WRTE/CLSE),
//   handshake con banner `sideload::` y `adb_cmd`.
// - Read Info: los 11 campos `get<campo>:` + banner.
// - Validación contra update.miui.com (AES-128-CBC + RSA
//   crudo del token Validate) y "ROMs That Can Be Flashed"
//   (opción 3 de miasst). ALEJA no descarga ROMs.
// - Flash Official Recovery ROM (fase 2): hash MD5+SHA1
//   por streaming, validación con fallback del plan §2.4
//   paso 6, aviso Erase + confirmación, y sideload en dos
//   pasadas con progreso, reintentos y cancelación entre
//   bloques. `Installation_aborted` es un aborto en el
//   teléfono, no un fallo de transporte.
// - Fase 3: formats (Data/Cache/Storage/Data+Storage/Wipe
//   Data Storage, los destructivos con confirmación),
//   reboots + shutdown (el cierre de la conexión tras
//   enviar el comando es éxito), Get Minidump, Format FRP
//   (con el token firmado que teclea el usuario; ALEJA no
//   lo genera) y sync v2: List Files (`LIS2`) y Pull File
//   (`RCV2`, con `.part` y renombrado al final).
// - Fase 4: Wipe EFS (acción 10, confirmado por Lachi
//   2026-12-09: destruye el IMEI y la red de forma
//   permanente, con confirmación YES y aviso), panel GUI
//   (`gui/panels_miassistant.rs`), submenú de consola
//   ("Xiaomi → Mi Assistant", 18 acciones) y
//   `docs/miassistant.md` con el procedimiento completo.
//
// Qué NO cubre, a propósito:
// - La GUI/consola ya no: están cableadas en la fase 4.
// - El desbloqueo del bootloader: decisión del servidor de
//   Xiaomi, fuera de alcance (ver xiaomi/mod.rs).

pub mod actions;
pub mod adb;
pub mod server;
pub mod sideload;
pub mod sync;
pub mod transport;
pub mod types;

// Superficie pública: las acciones las usan la GUI
// (`gui/panels_miassistant.rs`) y la consola (`menu.rs`,
// submenú "Xiaomi → Mi Assistant").
pub use self::actions::{
    format_cache, format_data, format_data_storage, format_frp, format_storage, get_minidump,
    reboot, reboot_bootloader, reboot_fastboot, reboot_recovery, shutdown, wipe_data_storage,
    wipe_efs, FormatFrpOutcome, WIPE_EFS_WARNING,
};
pub use self::adb::AdbConnection;
// El sync lo usan la GUI y la consola (List Files y Pull
// File de la fase 3, cableados en la fase 4). Los tipos
// `SyncChannel` y `SyncEntry` no se re-exportan: se usan
// por su ruta (`miassistant::sync::...`).
pub use self::sync::{list_files, pull_file};
// `flash_rom` y `hash_zip` los usan la GUI y la consola
// (flash de la fase 2, cableado en la fase 4).
pub use self::sideload::{flash_rom, hash_zip};
pub use self::types::{DeviceInfo, FlashProgress, MiAssistantError, RomCandidate};

/// Conecta con el primer teléfono en modo Mi Assistant:
/// kill-server previo, apertura USB y handshake CNXN.
pub fn connect() -> Result<AdbConnection, MiAssistantError> {
    transport::open_mi_assistant()
}

/// Read Info sobre una conexión ya abierta.
pub fn read_info(conn: &mut AdbConnection) -> Result<DeviceInfo, MiAssistantError> {
    actions::read_info(conn)
}

/// "ROMs That Can Be Flashed": todas las ROMs aprobadas por
/// el servidor para este equipo, con sus enlaces bigota.
pub fn check_roms(info: &DeviceInfo) -> Result<Vec<RomCandidate>, MiAssistantError> {
    server::check_roms(info)
}
