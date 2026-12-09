// qualcomm — Qualcomm EDL (Sahara + Firehose), con Rust y nusb 0.2.9
//
// Habla con un teléfono Qualcomm en modo Emergency Download (EDL,
// normalmente VID 0x05c6 PID 0x9008) para subir un programmer (loader)
// con Sahara y después flashear, leer o borrar particiones con
// Firehose, todo por los mismos endpoints bulk.
//
// Flujo completo:
//   1. El equipo arranca en Sahara: envía HELLO, el host responde
//      HELLO_RESP, el equipo pide el loader con READ_DATA y el host
//      envía los bytes pedidos, hasta END_OF_IMAGE. El host responde
//      DONE y el equipo confirma con DONE_RESP (sahara.rs).
//   2. El loader arranca y habla Firehose: XML por bulk. El host
//      envía <configure>, y después <program>, <read>, <erase>,
//      <patch>... El equipo responde con líneas <log> y un
//      <response value="ACK"|"NAK"> (firehose.rs).
// El transporte bulk de la interfaz EDL vive en transport.rs.
//
// Fuentes verificadas (2026-11-17): qdl sahara.c / firehose.c
// (Linaro, linux-msm/qdl, BSD-3-Clause); UltronTool docs/PROTOCOL.md;
// bkerler/edl; documentación del protocolo Sahara (Qualcomm).
//
// Límites conocidos:
// - El loader (.mbn/.elf) es específico del SoC y a menudo va firmado
//   por el OEM: este módulo lo sube, no lo firma. Desde 2026-12-02
//   incluye 84 loaders públicos (bkerler/Loaders, GPLv3) en
//   assets/qualcomm-firehose/ con tabla en loaders.rs y descarga
//   verificada en build.rs; el SoC no basta: el programmer también
//   tiene que coincidir con el pkhash del equipo.
// - VIP (digest tables firmadas, vip.rs + firehose.rs): si el
//   programmer anuncia VIP en sus logs, se envía la tabla firmada
//   (DigestsToSign.bin.mbn, firmada por el OEM) antes del primer
//   paquete Firehose y las encadenadas cada 53/255 frames; sin
//   tablas, error antes de cualquier <configure>. La
//   autenticación de servidor OEM (Xiaomi EDL Auth, OPPO) NO es
//   implementable: no hay protocolo público.
// - Modo Memory Debug / ramdump (0x900e): dump_memory() en
//   sahara.rs + dump_memory_to_dir() en ramdump.rs.
// - Multi-imagen Sahara: upload_loader_multi() y
//   upload_loader_with_extras() (el loader se sirve como id 13).
// - El paquete ZLP de escritura (vacío) tras un chunk múltiplo del
//   max packet size se envía con un Buffer vacío de nusb; no se ha
//   podido verificar que nusb lo acepte en Windows (sin cargo aquí).
//
// Uso mínimo (en main.rs, con los módulos declarados):
//   let mut sahara = qualcomm::SaharaSession::open_first()?;
//   let hello = sahara.hello_handshake()?;
//   sahara.upload_loader(&loader_bytes)?;
//   let firehose = qualcomm::FirehoseSession::start(
//       sahara.into_transport(),
//       qualcomm::FirehoseConfig::default(),
//   )?;
//   let boot = firehose.read_partition("boot")?;

pub mod firehose;
pub mod loaders;
pub mod ramdump;
pub mod rawprogram;
pub mod sahara;
pub mod sahara_status;
// Parseo sparse sin llamante en producción todavía (F8: solo
// parseo; el flujo expandir-a-temporal + program() es aparte).
#[allow(dead_code)]
pub mod sparse;
mod transport;
pub mod vip;

// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::vip::{
    VipSession, VipState, VipTables, VIP_CHAINED_TABLE_FRAMES, VIP_FIRST_TABLE_FRAMES,
    VIP_MAX_CHAINED_TABLES, VIP_PROGRAMMER_MARKER,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::firehose::{
    edl_backup_plan, edl_critical_reason, is_critical_edl_partition_name, EdlBackupInfo,
    EdlBackupPlan, FirehoseConfig, FirehoseSession, Partition, StorageInfo,
    CRITICAL_EDL_PARTITION_NAMES,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::sahara::{
    parse_image_map, ChipId, SaharaDebugRegion, SaharaHello, SaharaMode, SaharaSession,
    SAHARA_ID_FIREHOSE_PROGRAMMER,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::sahara_status::{sahara_image_id_name, sahara_status_description};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::rawprogram::{
    flash_rawprogram_set, parse_patch, parse_rawprogram, resolve_sector, RawPatchEntry,
    RawProgramEntry,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::ramdump::dump_memory_to_dir;
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::loaders::{
    loaders_for_soc, resolve_loader, socs, verify_all_loaders, LoaderAsset, LOADERS,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::transport::{EdlChannel, EdlTransport};

use nusb::{DeviceInfo, MaybeFuture};

use crate::core::usb_monitor::{DeviceMode, UsbDevice};

/// Vendor ID de Qualcomm.
// VID de Qualcomm (EDL): se conserva para la detección de equipos.
#[allow(dead_code)]
pub const EDL_VENDOR_ID: u16 = 0x05c6;
/// PID clásico de EDL (QDLoader 9008).
// PID clásico de EDL (QDLoader 9008): se conserva para la detección.
#[allow(dead_code)]
pub const EDL_PRODUCT_ID_9008: u16 = 0x9008;

/// Otros PID EDL conocidos (qdl acepta cualquier PID con VID 0x05c6;
/// 0x900e es ramdump, no subida de loader). core/usb_monitor.rs hoy solo
/// reconoce 0x9008: habría que añadir estos allí (ver informe).
// PIDs EDL conocidos: se conservan para la detección (usb_monitor solo reconoce 0x9008).
#[allow(dead_code)]
pub const KNOWN_EDL_PRODUCT_IDS: &[u16] = &[0x9006, EDL_PRODUCT_ID_9008, 0x900e, 0x901d, 0x90db];

// Primeros 4 bytes de un saludo Firehose ("<?xm").
pub const FIREHOSE_GREETING_MAGIC: [u8; 4] = [b'<', b'?', b'x', b'm'];

/// True si el UsbDevice es un equipo Qualcomm en EDL (por VID y PID
/// conocido, o por el modo Edl que ya detecta core/usb_monitor.rs).
// Detección de equipo EDL por VID/PID: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn is_edl_device(device: &UsbDevice) -> bool {
    device.vendor_id == EDL_VENDOR_ID
        && (device.mode == DeviceMode::Edl || KNOWN_EDL_PRODUCT_IDS.contains(&device.product_id))
}

/// Busca el DeviceInfo del primer equipo EDL conectado.
// Búsqueda del primer equipo EDL: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn find_first_edl_device_info() -> Option<DeviceInfo> {
    match nusb::list_devices().wait() {
        Ok(mut list) => list.find(|info| {
            info.vendor_id() == EDL_VENDOR_ID
                && (UsbDevice::from_info(info).mode == DeviceMode::Edl
                    || KNOWN_EDL_PRODUCT_IDS.contains(&info.product_id()))
        }),
        Err(_) => None,
    }
}
