// XFlashSession: protocolo XFlash (V5, "raphael"): cabecera de 12
// bytes con magic 0xFEEEEEEF, comandos u32 LE, DeviceCtrl y
// lectura / escritura / borrado con parámetros <IIQQ.

use std::io::Write;
use std::time::Duration;

use crate::core::bulk_channel::ChannelError;
use crate::mtk::MtkChannel;
use crate::core::dry_run::DryRun;

use super::exploit::{get_carbonara_payload, CarbonaraPayload};
use super::extensions::{DaExtError, XFlashExtension};
use super::flash_info::{FlashInfo, FlashKind};
use super::legacy::DaBootMode;
use super::sej_ext::{SejExtError, SejParams};
use super::{
    DA_CMD_TIMEOUT, DA_FORMAT_TIMEOUT, DA_PACKET_TIMEOUT, DA_SYNC_CHAR, DA_SYNC_TIMEOUT,
    LEGACY_PACKET_SIZE,
};

fn le_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn le_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

// ---------------------------------------------------------------------
// Protocolo XFlash (V5).
// ---------------------------------------------------------------------

/// Magic de la cabecera XFlash/XML (u32 LE).
pub const XF_MAGIC: u32 = 0xFEEEEEEF;
/// Tipo de datos de la cabecera: flujo de protocolo.
pub const XF_TYPE_PROTOCOL_FLOW: u32 = 1;
/// Tipo de datos de la cabecera: mensaje.
pub const XF_TYPE_MESSAGE: u32 = 2;
/// Tamaño de la cabecera XFlash/XML.
pub const XF_HEADER_SIZE: usize = 12;

/// Comando mayor DeviceCtrl: abre el segundo juego de comandos.
pub const XF_DEVICE_CTRL: u32 = 0x010009;
/// DeviceCtrl getter: longitud de paquete que acepta la DA.
/// Verificado en mtkclient (xflash_param.py) y Penumbra (cmd.rs):
/// GET_PACKET_LENGTH = 0x040007. El 0x4000C que se veía en un log
/// de mtkclient ("dev ctrl 262156") era la longitud devuelta, no
/// el ID del comando (0x0004000C es GetRamInfo).
pub const XF_GET_PACKET_LENGTH: u32 = 0x040007;
/// DeviceCtrl getters de información de storage (mtkclient
/// xflash_param.py, verificados): eMMC, NAND, NOR y UFS.
/// get_storage_info() los prueba en ese orden.
pub const XF_GET_EMMC_INFO: u32 = 0x040001;
pub const XF_GET_NAND_INFO: u32 = 0x040002;
pub const XF_GET_NOR_INFO: u32 = 0x040003;
pub const XF_GET_UFS_INFO: u32 = 0x040004;

/// Señal de sincronización XFlash (también la manda la DA2 al
/// arrancar tras el boot_to). Verificada en mtkclient
/// (Cmd.SYNC_SIGNAL) y Penumbra (Cmd::SyncSignal).
pub const XF_SYNC_SIGNAL: u32 = 0x434E5953;

/// Comandos mayores XFlash, verificados en mtkclient
/// (xflash_param.py, clase Cmd) y Penumbra (cmd.rs): las dos
/// fuentes coinciden en todos los valores.
pub const XF_DOWNLOAD: u32 = 0x010001;
pub const XF_UPLOAD: u32 = 0x010002;
pub const XF_FORMAT: u32 = 0x010003;
pub const XF_WRITE_DATA: u32 = 0x010004;
pub const XF_READ_DATA: u32 = 0x010005;
pub const XF_FORMAT_PARTITION: u32 = 0x010006;
pub const XF_SHUTDOWN: u32 = 0x010007;
pub const XF_BOOT_TO: u32 = 0x010008;
pub const XF_INIT_EXT_RAM: u32 = 0x01000A;
pub const XF_SWITCH_USB_SPEED: u32 = 0x01000B;

/// Comandos de setup de la DA1 XFlash.
pub const XF_SETUP_ENVIRONMENT: u32 = 0x010100;
pub const XF_SETUP_HW_INIT_PARAMS: u32 = 0x010101;

/// Comandos "set" (segundo juego, tras DeviceCtrl).
pub const XF_SET_CHECKSUM_LEVEL: u32 = 0x020003;
pub const XF_SET_REMOTE_SEC_POLICY: u32 = 0x02000B;

/// Longitud de la respuesta SLA que se envía con
/// SET_REMOTE_SEC_POLICY: 256 bytes. En mtkclient
/// (Library/Auth/sla.py generate_da_sla_signature) es el
/// cifrado RSA-OAEP/SHA-256 del reto de 16 bytes con una
/// clave RSA de 2048 bits (256 bytes de módulo): la firma
/// la calcula quien tiene la clave privada OEM; ALEJA no
/// firma nada y no guarda ninguna clave privada. El
/// fichero que aporta el usuario debe traer ya esos 256
/// bytes; un fichero de otra longitud se rechaza.
pub const SLA_SIGNATURE_LEN: usize = 256;
/// El reto de 16 bytes vive en la respuesta de
/// GET_DEV_FW_INFO a partir del byte 4 (mtkclient
/// xflash_lib.py handle_sla: data = res[4:4 + 0x10]).
pub const SLA_CHALLENGE_OFFSET: usize = 4;
pub const SLA_CHALLENGE_LEN: usize = 16;

/// Comandos "get" (segundo juego, tras DeviceCtrl).
pub const XF_GET_RANDOM_ID: u32 = 0x040008;
pub const XF_GET_PARTITION_TBL_CATA: u32 = 0x040009;
pub const XF_GET_CONNECTION_AGENT: u32 = 0x04000A;
/// Velocidad USB actual (mtkclient xflash_lib.py get_usb_speed:
/// devuelve "full-speed"/"high-speed"/"hyper-speed").
pub const XF_GET_USB_SPEED: u32 = 0x04000B;
pub const XF_GET_CHIP_ID: u32 = 0x04000D;
pub const XF_GET_DEV_FW_INFO: u32 = 0x040013;
pub const XF_SLA_ENABLED_STATUS: u32 = 0x040016;

/// Comandos de información de descarga (segundo juego).
pub const XF_START_DL_INFO: u32 = 0x080001;
pub const XF_END_DL_INFO: u32 = 0x080002;
/// Acción opcional que mtkclient manda tras una escritura
/// (writeflash): DeviceCtrl + CC_OPTIONAL_DOWNLOAD_ACT.
pub const XF_CC_OPTIONAL_DOWNLOAD_ACT: u32 = 0x080005;

/// ExtSej de Penumbra: la extensión SEJ AES de la DA2 (rango
/// de extensiones 0x0F0000-0x0FFFFF). Es el ctrl que usa
/// `sej_aes`. ¡Ojo!: mtkclient usa otro id para su SEJ por
/// extensión, `XF_EXT_SEJ_MTKCLIENT` (0x0F000B), con un
/// framing distinto (flags/otp/seed/aeskey); los ids de
/// extensión son de cada payload, no del protocolo.
pub const XF_EXT_SEJ: u32 = 0x0F0007;
/// CUSTOM_SEJ_HW de mtkclient (0x0F000B): su extensión SEJ
/// tiene otro id Y otro framing que el de Penumbra. Solo como
/// referencia documentada; `sej_aes` usa XF_EXT_SEJ.
pub const XF_EXT_SEJ_MTKCLIENT: u32 = 0x0F000B;
/// ExtAck de Penumbra (0x0F0000): la extensión contesta que
/// está viva tras subirla. Flujo de mtkclient
/// (`send_devctrl(CUSTOM_ACK)` + `status()`): véase
/// `boot_extensions`.
pub const XF_EXT_ACK: u32 = 0x0F0000;
/// ExtSetupDaCtx de Penumbra (0x0F0001): el host pasa el
/// contexto del equipo (DaCtx) a la extensión. ¡Ojo!:
/// mtkclient usa el mismo valor 0x0F0001 para su
/// CUSTOM_READMEM, otro payload con otro significado; los
/// ids de extensión son de cada payload, no del protocolo.
pub const XF_EXT_SETUP_DA_CTX: u32 = 0x0F0001;
/// Máximo de bytes que se aceptan en `read_partition`: una
/// partición mayor (o un tamaño corrupto) es error antes de
/// reservar memoria.
pub const XF_MAX_PARTITION_READ: usize = 16 * 1024 * 1024;
/// Longitud máxima de un nombre de partición (los nombres PMT
/// ocupan 0x40 bytes).
pub const XF_MAX_PARTITION_NAME: usize = 0x40;

/// Nivel de log INFO para EnvParams (mtkclient: LogLevel
/// 0 TRACE, 1 DEBUG, 2 INFO, 3 WARN, 4 ERROR; por defecto INFO).
pub const XF_LOG_LEVEL_INFO: u32 = 2;
/// Canal de log por UART (1) o por USB (2). Se usa USB: los
/// mensajes de la DA llegan como paquetes de tipo mensaje y se
/// descartan al leer (véase read_packet_timeout).
pub const XF_LOG_CHANNEL_UART: u32 = 1;
pub const XF_LOG_CHANNEL_USB: u32 = 2;
/// Sistema operativo del host en EnvParams: 0 Windows, 1 Linux
/// (Penumbra lo elige por plataforma; mtkclient usa 1 porque
/// corre en Linux). Esta herramienta es solo para Windows.
pub const XF_SYSTEM_OS_WINDOWS: u32 = 0;

/// Pausa tras subir la DA2 en boot_to_da2, para que arranque
/// antes de leer el status final (mtkclient boot_to: 0,5 s).
pub const XF_BOOT_TO_SETTLE: Duration = Duration::from_millis(500);

/// Progress report: empieza, con el porcentaje detrás.
pub const XF_PROGRESS_START: u32 = 0x40040004;
/// Progress report: termina, con el status final detrás.
pub const XF_PROGRESS_DONE: u32 = 0x40040005;

/// Dacode cuya DA espera el ACK como UN solo paquete de 16 bytes
/// (mtkclient xflash_lib.py ack(): 0x6781 manda cabecera + 0u32
/// juntos; 0x6771, 0x6750, 0x6762, 0x6785 y 0x6761 esperan DOS
/// escrituras). Véase XFlashSession::send_ack().
pub const XF_ACK_SINGLE_PACKET_DACODE: u32 = 0x6781;

/// Tamaño máximo de un paquete XFlash que se acepta al leer
/// (protege de un length corrupto que dispare la reserva).
pub const XF_MAX_PACKET: usize = 64 * 1024 * 1024;

/// Cabecera de 12 bytes de XFlash/XML: magic, tipo y longitud,
/// todo en little-endian (verificado en la traza de mtkclient:
/// unpack("<...")).
pub(crate) fn xflash_header(data_type: u32, length: u32) -> [u8; XF_HEADER_SIZE] {
    let mut header = [0u8; XF_HEADER_SIZE];
    header[0..4].copy_from_slice(&XF_MAGIC.to_le_bytes());
    header[4..8].copy_from_slice(&data_type.to_le_bytes());
    header[8..12].copy_from_slice(&length.to_le_bytes());
    header
}

/// Parámetros de lectura/escritura XFlash: storage u32, parttype
/// u32, dirección u64, tamaño u64, todo en little-endian, más 32
/// bytes a cero de la extensión NAND. Layout verificado en
/// mtkclient (cmd_read_data y cmd_write_data: pack("<IIQQ") más
/// pack("<IIIIIIII", NandExtension) con los 8 campos a cero por
/// defecto) y Penumbra (FlashOpParams: los 24 bytes más
/// nand_param: [u8; 32]). La versión anterior de esta función
/// devolvía solo 24 bytes: incompleta, la DA esperaba 56.
pub fn pack_read_write_params(storage: u32, parttype: u32, address: u64, size: u64) -> [u8; 56] {
    let mut params = [0u8; 56];
    params[0..4].copy_from_slice(&storage.to_le_bytes());
    params[4..8].copy_from_slice(&parttype.to_le_bytes());
    params[8..16].copy_from_slice(&address.to_le_bytes());
    params[16..24].copy_from_slice(&size.to_le_bytes());
    // Bytes 24..56: NandExtension (cellusage, addr_type,
    // bin_type, region, format_level, sys_slc_percent,
    // usr_slc_percent, phy_max_size), todo a cero.
    params
}

// ---------------------------------------------------------------------
// Storage / parttype (mtkclient Library/DA/storage.py).
// ---------------------------------------------------------------------
//
// NOTA: las constantes de storage/parttype son la tabla de
// referencia del protocolo (verificada contra mtkclient);
// los valores que se mandan en vivo salen de
// xf_storage_for_flash_kind / xf_user_parttype /
// xf_user_area_params, que ya tienen llamadores (borrado,
// spot-check, backup y lectura GPT por XFlash en
// procedures.rs y da_chain.rs). Las entradas de la tabla
// que ningún camino usa todavía (BOOT1/BOOT2/RPMB/GP1..GP4)
// se marcan #[allow(dead_code)] a conciencia: no es código
// muerto para borrar, es la tabla que usará el borrado por
// nombre cuando lo haya. Se accede por
// crate::mtk::da::xflash:: (no se re-exporta en mod.rs).

/// Storage eMMC (mtkclient `DaStorage.MTK_DA_STORAGE_EMMC`).
#[allow(dead_code)]
pub const XF_STORAGE_EMMC: u32 = 0x1;
/// Storage SDMMC (mtkclient `DaStorage.MTK_DA_STORAGE_SDMMC`
/// = 0x2): en `partitiontype_and_size` se normaliza a 1, como
/// EMMC, así que el valor que se manda es también 1.
#[allow(dead_code)]
pub const XF_STORAGE_SDMMC: u32 = 0x1;
/// Storage UFS (mtkclient `DaStorage.MTK_DA_STORAGE_UFS`).
#[allow(dead_code)]
pub const XF_STORAGE_UFS: u32 = 0x30;
/// Storage NAND (mtkclient `DaStorage.MTK_DA_STORAGE_NAND`).
#[allow(dead_code)]
pub const XF_STORAGE_NAND: u32 = 0x10;
/// Storage NOR (mtkclient `DaStorage.MTK_DA_STORAGE_NOR`).
#[allow(dead_code)]
pub const XF_STORAGE_NOR: u32 = 0x20;

/// Parttype eMMC (mtkclient `EmmcPartitionType`).
#[allow(dead_code)]
pub const XF_EMMC_PARTTYPE_BOOT1: u32 = 1;
/// Parttype eMMC: BOOT2.
#[allow(dead_code)]
pub const XF_EMMC_PARTTYPE_BOOT2: u32 = 2;
/// Parttype eMMC: RPMB.
#[allow(dead_code)]
pub const XF_EMMC_PARTTYPE_RPMB: u32 = 3;
/// Parttype eMMC: GP1.
#[allow(dead_code)]
pub const XF_EMMC_PARTTYPE_GP1: u32 = 4;
/// Parttype eMMC: GP2.
#[allow(dead_code)]
pub const XF_EMMC_PARTTYPE_GP2: u32 = 5;
/// Parttype eMMC: GP3.
#[allow(dead_code)]
pub const XF_EMMC_PARTTYPE_GP3: u32 = 6;
/// Parttype eMMC: GP4.
#[allow(dead_code)]
pub const XF_EMMC_PARTTYPE_GP4: u32 = 7;
/// Parttype eMMC: área de usuario (frp, userdata, ...).
#[allow(dead_code)]
pub const XF_EMMC_PARTTYPE_USER: u32 = 8;
/// Parttype UFS: BOOT1 (mtkclient `UFSPartitionType`).
#[allow(dead_code)]
pub const XF_UFS_PARTTYPE_BOOT1: u32 = 1;
/// Parttype UFS: BOOT2.
#[allow(dead_code)]
pub const XF_UFS_PARTTYPE_BOOT2: u32 = 2;
/// Parttype UFS: área de usuario (frp, userdata, ...).
#[allow(dead_code)]
pub const XF_UFS_PARTTYPE_USER: u32 = 3;
/// Parttype UFS: RPMB.
#[allow(dead_code)]
pub const XF_UFS_PARTTYPE_RPMB: u32 = 4;

/// Storage XFlash para el tipo de flash que reporta
/// get_storage_info() (mtkclient `Storage.get_storage` +
/// `partitiontype_and_size`: EMMC/SDMMC se normalizan a 1).
/// Error si el tipo es desconocido: sin tipo no se sabe qué
/// storage mandar y no se inventa ninguno.
pub fn xf_storage_for_flash_kind(kind: FlashKind) -> Result<u32, ChannelError> {
    match kind {
        FlashKind::Emmc | FlashKind::Sdc => Ok(XF_STORAGE_EMMC),
        FlashKind::Ufs => Ok(XF_STORAGE_UFS),
        FlashKind::Nand => Ok(XF_STORAGE_NAND),
        FlashKind::Nor => Ok(XF_STORAGE_NOR),
        FlashKind::Unknown => Err(ChannelError::Protocol(
            "cannot map unknown flash kind to an XFlash storage value: call get_storage_info() first".to_string(),
        )),
    }
}

/// Parttype del área de usuario para el tipo de flash
/// (mtkclient `partitiontype_and_size` con parttype "user":
/// eMMC 8, UFS 3; NAND y NOR usan también el 8 de eMMC).
/// Error si el tipo es desconocido.
pub fn xf_user_parttype(kind: FlashKind) -> Result<u32, ChannelError> {
    match kind {
        FlashKind::Emmc | FlashKind::Sdc | FlashKind::Nand | FlashKind::Nor => {
            Ok(XF_EMMC_PARTTYPE_USER)
        }
        FlashKind::Ufs => Ok(XF_UFS_PARTTYPE_USER),
        FlashKind::Unknown => Err(ChannelError::Protocol(
            "cannot map unknown flash kind to an XFlash user parttype: call get_storage_info() first".to_string(),
        )),
    }
}

/// (storage, parttype) del área de usuario para el tipo de
/// flash: la pareja que hay que mandar a format()/write_data
/// para borrar/escribir frp o userdata. Atajo de
/// xf_storage_for_flash_kind + xf_user_parttype.
pub fn xf_user_area_params(kind: FlashKind) -> Result<(u32, u32), ChannelError> {
    Ok((
        xf_storage_for_flash_kind(kind)?,
        xf_user_parttype(kind)?,
    ))
}

/// Límite de escritura/borrado contra un tamaño total
/// conocido (función pura, para poder probarla sin sesión):
/// el final del rango se calcula con aritmética comprobada y
/// se RECHAZA si pasa del total, nunca se trunca en silencio.
/// Con total None (tamaño desconocido) y sin opt-in, también
/// se rechaza: escribir/borrar por dirección cruda sin saber
/// dónde acaba el flash es operar a ciegas. Su llamador en vivo
/// es XFlashSession::check_write_bounds (borrado y escritura
/// por XFlash, ya despachados por sesión en procedures.rs);
/// se prueba con tests y no es código para borrar.
fn xf_check_write_bounds(
    address: u64,
    length: u64,
    total: Option<u64>,
    allow_unbounded: bool,
) -> Result<(), ChannelError> {
    let Some(total) = total else {
        if allow_unbounded {
            return Ok(());
        }
        return Err(ChannelError::Protocol(
            "XFlash write/erase address has no known flash size: call get_storage_info() first (or opt in explicitly with set_allow_unbounded(true))".to_string(),
        ));
    };
    let end = address.checked_add(length).ok_or_else(|| {
        ChannelError::Protocol("write address + length overflows".to_string())
    })?;
    if end > total {
        return Err(ChannelError::Protocol(format!(
            "write of {length} bytes at 0x{address:x} exceeds known flash size {total} bytes (ends at {end})"
        )));
    }
    Ok(())
}

/// Valida la respuesta SLA aportada por el usuario: tiene
/// que ser exactamente SLA_SIGNATURE_LEN bytes y no puede
/// ser todo ceros. El dummy de 256 ceros que prueba
/// mtkclient como último recurso (xflash_lib.py handle_sla,
/// "trying dummy auth") está PROHIBIDO aquí: no es una
/// autenticación legítima y nunca debe enviarse.
pub fn validate_sla_signature(signature: &[u8]) -> Result<(), ChannelError> {
    if signature.len() != SLA_SIGNATURE_LEN {
        return Err(ChannelError::Protocol(format!(
            "SLA signature must be exactly {SLA_SIGNATURE_LEN} bytes, got {}",
            signature.len()
        )));
    }
    if signature.iter().all(|&byte| byte == 0) {
        return Err(ChannelError::Protocol(
            "SLA signature is all zeros: dummy auth is not allowed".to_string(),
        ));
    }
    Ok(())
}

/// Saca el reto SLA de 16 bytes de la respuesta de
/// GET_DEV_FW_INFO (mtkclient handle_sla: res[4:4+0x10]).
/// La firma del fichero tiene que ser la de ESTE reto (el
/// de este arranque de la DA2): una firma calculada para
/// otro arranque la rechaza la DA.
pub fn sla_challenge_from_dev_fw_info(
    info: &[u8],
) -> Result<[u8; SLA_CHALLENGE_LEN], ChannelError> {
    let end = SLA_CHALLENGE_OFFSET + SLA_CHALLENGE_LEN;
    let challenge = info.get(SLA_CHALLENGE_OFFSET..end).ok_or_else(|| {
        ChannelError::Protocol(format!(
            "GET_DEV_FW_INFO reply too short for the SLA challenge: {} bytes (need {end})",
            info.len()
        ))
    })?;
    Ok(challenge
        .try_into()
        .expect("slice of SLA_CHALLENGE_LEN bytes"))
}

/// Descripción legible de un status XFlash (severidad, dominio,
/// código). Los códigos de ejemplo: 0xc0070004 es DA hash
/// mismatch (error | dominio DA 7 | código 4).
pub fn xflash_error_description(status: u32) -> String {
    let severity = match status >> 30 {
        0 => "success",
        1 => "info",
        2 => "warning",
        _ => "error",
    };
    let domain = match (status >> 16) & 0xff {
        1 => "common",
        2 => "security",
        3 => "library",
        4 => "device/hw",
        5 => "host",
        6 => "brom",
        7 => "da",
        8 => "preloader",
        other => {
            return format!(
                "{severity} (domain 0x{other:02x}, code 0x{:04x})",
                status & 0xffff
            )
        }
    };
    let code = status & 0xffff;
    if status == 0xc0070004 {
        return "error (da): DA hash mismatch (0xc0070004)".to_string();
    }
    format!("{severity} ({domain}, code 0x{code:04x})")
}

/// Sesión del DA XFlash (V5, "raphael").
///
/// La DA1 ya escucha el protocolo XFlash nada más arrancar
/// (start() no hace sync: solo envuelve el canal). Flujo de un
/// comando (mtkclient xflash_lib.py y Penumbra protocol.rs):
///   1. El host manda el comando (u32 LE) con su cabecera.
///   2. El equipo contesta un status u32 (0 = bien).
///   3. Parámetros (56 bytes) y su status (0 = bien).
///   4. Intercambio de datos según el comando, con sus status.
///   5. Status final u32; luego el equipo está listo para el
///      siguiente comando.
///
/// Contabilidad de status (verificada en mtkclient cmd_read_data
/// / cmd_write_data / formatflash y Penumbra flash.rs):
/// lectura: status tras el comando, tras los parámetros y uno
/// más antes de los datos (3 en total); escritura: tras el
/// comando y tras los parámetros (2); formato: tras el comando
/// y tras los parámetros, y el tercero es el primer informe de
/// progreso. Los IDs de los comandos están verificados
/// (xflash_param.py y Penumbra cmd.rs coinciden).
///
/// Información de eMMC que devuelve GET_EMMC_INFO (0x040001).
/// Layout LE verificado en mtkclient (xflash_lib.py
/// get_emmc_info): tipo u32, block_size u32, boot1/boot2/rpmb/
/// gp1..gp4/user_size 8×u64, cid 16 B, fwver u64 (mínimo 96 B).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XFlashEmmcInfo {
    pub block_size: u32,
    pub boot1_size: u64,
    pub boot2_size: u64,
    pub rpmb_size: u64,
    pub gp_sizes: [u64; 4],
    pub user_size: u64,
    pub cid: [u8; 16],
    pub fw_version: u64,
}

/// Información de UFS que devuelve GET_UFS_INFO (0x040004).
/// Layout LE verificado en mtkclient (xflash_lib.py
/// get_ufs_info): tipo u32, block_size u32, lu2_size, lu1_size,
/// lu0_size u64, cid 16 B en el offset 32 (mínimo 48 B).
/// La versión de firmware y el número de serie de la respuesta
/// NO se parsean: sus offsets (buf[22..26] y buf[30..42] en el
/// código de mtkclient) no cuadran con este layout y no se
/// pudieron verificar; quedan como TODO, no se inventan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XFlashUfsInfo {
    pub block_size: u32,
    pub lu2_size: u64,
    pub lu1_size: u64,
    pub lu0_size: u64,
    pub cid: [u8; 16],
}

/// Información de NAND que devuelve GET_NAND_INFO (0x040002).
/// Layout LE verificado en mtkclient (xflash_lib.py
/// get_nand_info): tipo, page_size, block_size, spare_size u32,
/// total_size u64, available_size u64, bmt_exist 1 B, nand_id
/// 12 B (mínimo 45 B).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XFlashNandInfo {
    pub page_size: u32,
    pub block_size: u32,
    pub spare_size: u32,
    pub total_size: u64,
    pub available_size: u64,
    pub bmt_exist: bool,
    pub nand_id: [u8; 12],
}

/// Información de NOR que devuelve GET_NOR_INFO (0x040003).
/// Layout LE verificado en mtkclient (xflash_lib.py
/// get_nor_info): tipo u32, page_size u32, available_size u64
/// (mínimo 16 B).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XFlashNorInfo {
    pub page_size: u32,
    pub available_size: u64,
}

pub struct XFlashSession {
    channel: MtkChannel,
    /// Longitud de paquete de escritura que acepta la DA (1 MiB
    /// por defecto; se ajusta con get_packet_length()).
    pub write_packet_length: usize,
    /// Longitud de paquete de lectura que manda la DA (1 MiB por
    /// defecto; se ajusta con get_packet_length()).
    pub read_packet_length: usize,
    /// Dacode de la DA (0 por defecto = sin distinguir): solo
    /// 0x6781 espera el ACK como UN solo paquete de 16 bytes
    /// (mtkclient xflash_lib.py ack()); el resto de dacodes
    /// (0x6771, 0x6750, 0x6762, 0x6785, 0x6761) esperan DOS
    /// escrituras. Se fija con set_dacode().
    pub dacode: u32,
    /// Si es true, el ACK se manda como un solo paquete de 16
    /// bytes aunque el dacode no sea 0x6781; por defecto (false)
    /// se manda como dos escrituras separadas (cabecera y datos).
    pub single_write_ack: bool,
    /// Información del storage, si get_storage_info() ya se
    /// llamó con éxito. write_data y format la usan como
    /// límite: ninguna escritura puede pasar del tamaño total
    /// conocido.
    pub storage_info: Option<FlashInfo>,
    /// Opt-in explícito para escrituras/borrados por dirección
    /// cruda sin tamaño de flash conocido (ver
    /// check_write_bounds): false por defecto; solo lo pone a
    /// true quien llama a conciencia (set_allow_unbounded).
    /// Las vías por nombre de partición (write_partition) no
    /// lo necesitan: la DA resuelve el nombre por su cuenta.
    allow_unbounded: bool,
    /// Guardia de dry-run (§13.6 punto 9): si está activada,
    /// write_data / format validan todo y anotan la acción
    /// en el plan, sin mandar nada al equipo.
    dry_run: DryRun,
    /// La DA2 con extensiones está arrancada (una DA2
    /// parcheada con los payloads de extensión, p. ej.
    /// `da_x.bin`). Sin ella no existe ninguna extensión:
    /// `sej_aes` devuelve un error claro en vez de mandar
    /// un comando que ninguna DA va a entender. Se pone a
    /// true con `boot_extensions` (que sube el binario y
    /// manda el contexto); ponerlo a mano solo vale si el
    /// que llama arrancó la DA con extensiones por su
    /// cuenta.
    extensions_booted: bool,
}

impl XFlashSession {
    /// Envuelve el canal: la DA1 XFlash ya está escuchando.
    pub fn start(channel: MtkChannel) -> Self {
        Self {
            channel,
            write_packet_length: LEGACY_PACKET_SIZE,
            read_packet_length: LEGACY_PACKET_SIZE,
            dacode: 0,
            single_write_ack: false,
            storage_info: None,
            allow_unbounded: false,
            dry_run: DryRun::new(),
            extensions_booted: false,
        }
    }

    /// Devuelve el canal bulk, para seguir con otra sesión.
    pub fn into_channel(self) -> MtkChannel {
        self.channel
    }

    /// Cambia las longitudes de paquete de escritura y lectura.
    pub fn set_packet_lengths(&mut self, write: usize, read: usize) {
        self.write_packet_length = write;
        self.read_packet_length = read;
    }

    /// Fija el dacode de la DA (para send_ack): solo 0x6781
    /// espera el ACK como un solo paquete de 16 bytes.
    pub fn set_dacode(&mut self, dacode: u32) {
        self.dacode = dacode;
    }

    /// Cambia el modo de envío del ACK (véase single_write_ack).
    pub fn set_single_write_ack(&mut self, single: bool) {
        self.single_write_ack = single;
    }

    /// Marca que la DA2 con extensiones está arrancada (una
    /// DA2 parcheada con los payloads de extensión). Solo el
    /// que llama sabe si la DA que arrancó trae extensiones:
    /// ponerlo a true sin ellas haría que `sej_aes` mandara
    /// comandos que la DA no entiende.
    pub fn set_extensions_booted(&mut self, booted: bool) {
        self.extensions_booted = booted;
    }

    /// ¿Está arrancada una DA2 con extensiones?
    pub fn extensions_booted(&self) -> bool {
        self.extensions_booted
    }

    /// Activa o desactiva el dry-run (§13.6 punto 9): con el
    /// dry-run activo, write_data / format validan todo y
    /// anotan la acción en el plan, sin mandar nada al equipo.
    /// Desactivarlo es la confirmación explícita del que llama
    /// para escribir de verdad (§13.4).
    pub fn set_dry_run(&mut self, enabled: bool) {
        self.dry_run.set_enabled(enabled);
    }

    /// Opt-in explícito para escrituras/borrados por dirección
    /// cruda sin tamaño de flash conocido. Por defecto false:
    /// sin get_storage_info() no se escribe ni se borra por
    /// dirección cruda. Solo lo pone a true quien llama a
    /// conciencia y asume el riesgo; la GUI y la consola no lo
    /// activan nunca. Las vías por nombre de partición no lo
    /// necesitan (la DA resuelve el nombre por su cuenta).
    pub fn set_allow_unbounded(&mut self, allow: bool) {
        self.allow_unbounded = allow;
    }

    /// La guardia de dry-run: su plan es lo que se habría
    /// escrito/borrado, en orden, sin haber tocado el equipo.
    pub fn dry_run(&self) -> &DryRun {
        &self.dry_run
    }

    /// El plan de dry-run en texto, una acción por línea.
    pub fn dry_run_plan(&self) -> String {
        self.dry_run.display()
    }

    /// Manda un paquete XFlash: cabecera de 12 bytes + payload,
    /// en una sola escritura.
    pub fn send_packet(&mut self, data_type: u32, payload: &[u8]) -> Result<(), ChannelError> {
        let header = xflash_header(data_type, payload.len() as u32);
        let mut packet = Vec::with_capacity(XF_HEADER_SIZE + payload.len());
        packet.extend_from_slice(&header);
        packet.extend_from_slice(payload);
        self.channel.write(&packet)
    }

    /// Lee un paquete XFlash: cabecera + payload. Valida el
    /// magic y limita la longitud para no reservar de más si
    /// viene corrupta. Los paquetes de tipo mensaje (logs de la
    /// DA) se descartan y se sigue leyendo hasta uno de flujo
    /// (mtkclient xread y Penumbra read_next_flow_header hacen
    /// lo mismo: si no, un log se leería como respuesta).
    pub fn read_packet_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<(u32, Vec<u8>), ChannelError> {
        for _ in 0..100 {
            let header = self.channel.read_exact_timeout(XF_HEADER_SIZE, timeout)?;
            let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
            if magic != XF_MAGIC {
                return Err(ChannelError::Protocol(format!(
                    "bad XFlash magic 0x{magic:08x} (expected 0x{XF_MAGIC:08x})"
                )));
            }
            let data_type = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
            let length =
                u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
            if length > XF_MAX_PACKET {
                return Err(ChannelError::Protocol(format!(
                    "XFlash packet too large: {length} bytes"
                )));
            }
            if data_type == XF_TYPE_MESSAGE {
                // Log de la DA: la cabecera es de 16 bytes (4 de
                // prioridad) y el campo de longitud los incluye.
                if length < 4 {
                    return Err(ChannelError::Protocol(
                        "XFlash log message too short".to_string(),
                    ));
                }
                let _priority = self.channel.read_exact_timeout(4, timeout)?;
                let _message = self.channel.read_exact_timeout(length - 4, timeout)?;
                continue;
            }
            if data_type != XF_TYPE_PROTOCOL_FLOW {
                return Err(ChannelError::Protocol(format!(
                    "unknown XFlash data type: {data_type}"
                )));
            }
            let payload = self.channel.read_exact_timeout(length, timeout)?;
            return Ok((data_type, payload));
        }
        Err(ChannelError::Protocol(
            "XFlash read: too many log messages without a flow packet".to_string(),
        ))
    }

    /// Lee un paquete XFlash con el timeout de comando.
    pub fn read_packet(&mut self) -> Result<(u32, Vec<u8>), ChannelError> {
        self.read_packet_timeout(DA_CMD_TIMEOUT)
    }

    /// Lee el status de un paquete, tragándose los informes de
    /// progreso y devolviendo el status final. El callback
    /// recibe el porcentaje (0-100). Forma del progreso
    /// verificada en Penumbra (progress_report) y mtkclient
    /// (formatflash): tras un CONTINUE (0x40040004) la DA manda
    /// el porcentaje en un paquete aparte de 4 bytes, el host
    /// contesta con un ACK 0u32 y la DA manda el siguiente
    /// status; un COMPLETE (0x40040005) pelado significa éxito.
    /// Por compatibilidad, si el paquete ya trae 8 bytes
    /// [código, valor], el valor se usa directo.
    pub fn read_status_with_progress(
        &mut self,
        progress: &mut dyn FnMut(u32),
    ) -> Result<u32, ChannelError> {
        self.read_status_with_progress_timeout(progress, DA_CMD_TIMEOUT)
    }

    /// Como read_status_with_progress, con timeout propio por
    /// paquete (el borrado puede tardar minutos entre informes).
    pub fn read_status_with_progress_timeout(
        &mut self,
        progress: &mut dyn FnMut(u32),
        timeout: Duration,
    ) -> Result<u32, ChannelError> {
        loop {
            let (_, payload) = self.read_packet_timeout(timeout)?;
            if payload.len() < 4 {
                return Err(ChannelError::Protocol(
                    "XFlash status packet too short".to_string(),
                ));
            }
            let code = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
            if code == XF_PROGRESS_START {
                let percent = if payload.len() >= 8 {
                    u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]])
                } else {
                    // Porcentaje en un paquete aparte.
                    let (_, pct) = self.read_packet_timeout(timeout)?;
                    if pct.len() < 4 {
                        return Err(ChannelError::Protocol(
                            "XFlash progress packet too short".to_string(),
                        ));
                    }
                    u32::from_le_bytes([pct[0], pct[1], pct[2], pct[3]])
                };
                progress(percent);
                // La DA espera el ACK tras cada informe.
                self.send_ack()?;
                continue;
            }
            if code == XF_PROGRESS_DONE {
                if payload.len() >= 8 {
                    return Ok(u32::from_le_bytes([
                        payload[4], payload[5], payload[6], payload[7],
                    ]));
                }
                return Ok(0);
            }
            return Ok(code);
        }
    }

    /// Lee un status (con pump de progreso silencioso).
    pub fn read_status(&mut self) -> Result<u32, ChannelError> {
        self.read_status_with_progress(&mut |_| {})
    }

    /// Lee el status final de un comando (con pump de progreso).
    pub fn finish_command(&mut self) -> Result<u32, ChannelError> {
        self.finish_command_with_progress(&mut |_| {})
    }

    /// Lee el status final de un comando, con informe de
    /// progreso. Devuelve el status; 0 es éxito, lo demás es
    /// un error de la DA (véase xflash_error_description).
    pub fn finish_command_with_progress(
        &mut self,
        progress: &mut dyn FnMut(u32),
    ) -> Result<u32, ChannelError> {
        self.finish_command_with_progress_timeout(progress, DA_CMD_TIMEOUT)
    }

    /// Como finish_command_with_progress, con timeout propio
    /// por paquete (el borrado usa DA_FORMAT_TIMEOUT).
    pub fn finish_command_with_progress_timeout(
        &mut self,
        progress: &mut dyn FnMut(u32),
        timeout: Duration,
    ) -> Result<u32, ChannelError> {
        let status = self.read_status_with_progress_timeout(progress, timeout)?;
        if status == 0 {
            Ok(status)
        } else {
            Err(ChannelError::Protocol(format!(
                "XFlash command failed: 0x{status:08x} ({})",
                xflash_error_description(status)
            )))
        }
    }

    /// Manda el ACK 0u32. Un solo paquete de 16 bytes SOLO para
    /// dacode 0x6781 (o si se forzó single_write_ack); para el
    /// resto de dacodes (0x6771, 0x6750, 0x6762, 0x6785, 0x6761)
    /// se manda en dos escrituras separadas (cabecera y datos):
    /// algunas DA leen la cabecera de 12 bytes y pierden los 4
    /// bytes restantes si van en el mismo paquete USB, y se
    /// cuelgan para siempre (mtkclient PR #97 y xflash_lib.py
    /// ack()).
    pub fn send_ack(&mut self) -> Result<(), ChannelError> {
        if self.single_write_ack || self.dacode == XF_ACK_SINGLE_PACKET_DACODE {
            return self.send_packet(XF_TYPE_PROTOCOL_FLOW, &[0, 0, 0, 0]);
        }
        let header = xflash_header(XF_TYPE_PROTOCOL_FLOW, 4);
        self.channel.write(&header)?;
        self.channel.write(&[0, 0, 0, 0])
    }

    /// Empieza un comando: manda el ID (u32 LE) con su cabecera
    /// y lee el status de entrada (0 = bien).
    pub fn begin_command(&mut self, cmd_id: u32) -> Result<(), ChannelError> {
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &cmd_id.to_le_bytes())?;
        let status = self.read_status()?;
        if status == 0 {
            Ok(())
        } else {
            Err(ChannelError::Protocol(format!(
                "XFlash command 0x{cmd_id:08x} rejected: 0x{status:08x} ({})",
                xflash_error_description(status)
            )))
        }
    }

    /// Manda un paquete de parámetros (tras begin_command) y
    /// lee su status (0 = bien). Como send_param de mtkclient:
    /// el status se lee aquí mismo, no lo lee el que llama.
    pub fn send_params(&mut self, params: &[u8]) -> Result<(), ChannelError> {
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, params)?;
        let status = self.read_status()?;
        if status == 0 {
            Ok(())
        } else {
            Err(ChannelError::Protocol(format!(
                "XFlash params rejected: 0x{status:08x} ({})",
                xflash_error_description(status)
            )))
        }
    }

    /// Ejecuta un DeviceCtrl sin respuesta de datos (una acción,
    /// no una pregunta): manda DeviceCtrl (0x010009), luego el
    /// ID del control, y si trae parámetro lo manda con su
    /// status. Flujo verificado en mtkclient (send_devctrl):
    /// con parámetro no hay lectura de datos; sin parámetro se
    /// lee y descarta la respuesta (xread), sin status final.
    /// Para controles que devuelven datos, véase device_control.
    pub fn device_control_action(
        &mut self,
        ctrl_id: u32,
        param: Option<&[u8]>,
    ) -> Result<(), ChannelError> {
        self.begin_command(XF_DEVICE_CTRL)?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &ctrl_id.to_le_bytes())?;
        let status = self.read_status()?;
        if status != 0 {
            return Err(ChannelError::Protocol(format!(
                "device control 0x{ctrl_id:08x} rejected: 0x{status:08x} ({})",
                xflash_error_description(status)
            )));
        }
        match param {
            Some(bytes) => self.send_params(bytes),
            None => {
                let _reply = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
                Ok(())
            }
        }
    }

    /// Ejecuta un DeviceCtrl: manda DeviceCtrl (0x010009), luego
    /// el ID del control, y devuelve los datos que responde el
    /// equipo. Flujo verificado en penumbra (XFlash DA Protocol).
    pub fn device_control(&mut self, ctrl_id: u32) -> Result<Vec<u8>, ChannelError> {
        self.begin_command(XF_DEVICE_CTRL)?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &ctrl_id.to_le_bytes())?;
        let status = self.read_status()?;
        if status != 0 {
            return Err(ChannelError::Protocol(format!(
                "device control 0x{ctrl_id:08x} rejected: 0x{status:08x} ({})",
                xflash_error_description(status)
            )));
        }
        let (_, data) = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
        self.finish_command()?;
        Ok(data)
    }

    /// Pregunta a la DA las longitudes de paquete que acepta
    /// (GET_PACKET_LENGTH, 0x040007) y las guarda como
    /// write_packet_length y read_packet_length si son sensatas.
    /// Devuelve (escritura, lectura): mtkclient (xflash_lib.py
    /// get_packet_length) lee DOS u32 LE, no uno.
    pub fn get_packet_length(&mut self) -> Result<(u32, u32), ChannelError> {
        let data = self.device_control(XF_GET_PACKET_LENGTH)?;
        if data.len() < 8 {
            return Err(ChannelError::Protocol(
                "GET_PACKET_LENGTH reply too short".to_string(),
            ));
        }
        let write = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let read = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        if write > 0 && (write as usize) <= 16 * 1024 * 1024 {
            self.write_packet_length = write as usize;
        }
        if read > 0 && (read as usize) <= 16 * 1024 * 1024 {
            self.read_packet_length = read as usize;
        }
        Ok((write, read))
    }

    /// ¿Está activado el SLA de la DA? (mtkclient
    /// xflash_lib.py get_sla_status: DeviceCtrl +
    /// SLA_ENABLED_STATUS 0x040016, u32 LE; distinto de
    /// cero = activado). Solo se pregunta tras boot_to_da2.
    pub fn get_sla_status(&mut self) -> Result<bool, ChannelError> {
        let data = self.device_control(XF_SLA_ENABLED_STATUS)?;
        if data.len() < 4 {
            return Err(ChannelError::Protocol(format!(
                "SLA_ENABLED_STATUS reply too short: {} bytes (need 4)",
                data.len()
            )));
        }
        Ok(u32::from_le_bytes([data[0], data[1], data[2], data[3]]) != 0)
    }

    /// Lee la información de firmware del equipo (mtkclient
    /// get_dev_fw_info: DeviceCtrl + GET_DEV_FW_INFO
    /// 0x040013): su contenido lleva el reto SLA de 16
    /// bytes en [4..20] (véase
    /// sla_challenge_from_dev_fw_info).
    pub fn get_dev_fw_info(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.device_control(XF_GET_DEV_FW_INFO)
    }

    /// Envía la respuesta SLA de 256 bytes a la DA
    /// (mtkclient xflash_lib.py set_remote_sec_policy:
    /// send_devctrl(SET_REMOTE_SEC_POLICY 0x02000B, data),
    /// es decir DeviceCtrl + SET_REMOTE_SEC_POLICY +
    /// parámetros; la DA la acepta solo si el status es 0).
    /// La firma tiene que ser la del reto de este arranque
    /// (véase sla_challenge_from_dev_fw_info) calculada con
    /// la clave RSA OEM: sin una clave OEM válida esto NO
    /// pasa el SLA/DAA de la DA. Un rechazo aborta (el
    /// error trae el status de la DA); nunca se sigue como
    /// si hubiera pasado. Esto por sí solo NO arregla el
    /// 0x7017 del A125U1: eso es DAA a nivel BROM y necesita
    /// un .auth válido vía SEND_AUTH antes de subir la DA1.
    pub fn sla_challenge(&mut self, signature: &[u8]) -> Result<(), ChannelError> {
        validate_sla_signature(signature)?;
        self.device_control_action(XF_SET_REMOTE_SEC_POLICY, Some(signature))
    }

    // -----------------------------------------------------------------
    // Extensiones de la DA2 (sej_aes) y particiones por nombre.
    // -----------------------------------------------------------------

    /// Lee un status de extensión: 0 o SyncSignal (0x434E5953)
    /// son éxito (Penumbra `status_ok`).
    fn read_ext_status(&mut self) -> Result<(), ChannelError> {
        let status = self.read_status()?;
        if status == 0 || status == XF_SYNC_SIGNAL {
            Ok(())
        } else {
            Err(ChannelError::Protocol(format!(
                "XFlash extension failed: 0x{status:08x} ({})",
                xflash_error_description(status)
            )))
        }
    }

    /// Envía `data` a la DA en trozos de `write_packet_length`
    /// con el patrón de Penumbra `download_data_with`: por
    /// trozo, TRES paquetes (0u32, checksum aditivo de 16 bits
    /// del trozo en LE u32, datos) y UN solo status al final.
    /// Sin status por trozo: es la diferencia con `write_data`
    /// (que lee un status tras cada trozo).
    fn ext_download(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        let chunk_size = if self.write_packet_length == 0 {
            LEGACY_PACKET_SIZE
        } else {
            self.write_packet_length
        };
        for chunk in data.chunks(chunk_size) {
            let checksum: u32 = chunk.iter().map(|&b| b as u32).sum::<u32>() & 0xFFFF;
            self.send_packet(XF_TYPE_PROTOCOL_FLOW, &0u32.to_le_bytes())?;
            self.send_packet(XF_TYPE_PROTOCOL_FLOW, &checksum.to_le_bytes())?;
            self.send_packet(XF_TYPE_PROTOCOL_FLOW, chunk)?;
        }
        self.read_ext_status()
    }

    /// Lee `expected` bytes de la DA: un paquete por trozo,
    /// con un ACK tras cada uno (Penumbra `upload_data`). Sin
    /// status final aquí: lo lee el que llama. Un paquete que
    /// pasara de `expected` es error (la DA no debería mandar
    /// más de lo pedido por `params.length`).
    fn ext_upload(&mut self, expected: usize) -> Result<Vec<u8>, ChannelError> {
        let mut out: Vec<u8> = Vec::with_capacity(expected);
        while out.len() < expected {
            let (_, chunk) = self.read_packet_timeout(DA_PACKET_TIMEOUT)?;
            if chunk.is_empty() {
                return Err(ChannelError::Protocol(
                    "XFlash extension upload: empty packet".to_string(),
                ));
            }
            if chunk.len() > expected - out.len() {
                return Err(ChannelError::Protocol(format!(
                    "XFlash extension upload: {} bytes would exceed the {} requested",
                    chunk.len(),
                    expected
                )));
            }
            out.extend_from_slice(&chunk);
            self.send_ack()?;
        }
        Ok(out)
    }

    /// Ejecuta la extensión SEJ AES de la DA2 (Penumbra
    /// `exts::sej_aes`, XFlash): DeviceCtrl + ExtSej (0x0F0007)
    /// + parámetros de 12 bytes, descarga de los datos, subida
    /// del resultado y status final. `params.length` se fija
    /// aquí a `data.len()`: el que llama no puede pedir otra
    /// longitud que la que manda.
    ///
    /// Los tres paquetes del DeviceCtrl se mandan SIN lecturas
    /// de status intermedias (Penumbra `devctrl` con params
    /// vuelve enseguida); usar `begin_command`/`send_params`
    /// aquí desincronizaría el flujo. Los datos deben ser
    /// múltiplo de 16 (bloques AES) y no vacíos.
    ///
    /// Requiere una DA2 con extensiones arrancada
    /// (`boot_extensions`): sin ella devuelve
    /// `SejExtError::ExtensionsNotBooted`. El binario de la
    /// extensión lo aporta el que llama (véase
    /// `mtk::da::extensions`).
    pub fn sej_aes(&mut self, params: SejParams, data: &[u8]) -> Result<Vec<u8>, SejExtError> {
        if !self.extensions_booted {
            return Err(SejExtError::ExtensionsNotBooted);
        }
        if data.is_empty() || data.len() % 16 != 0 {
            return Err(SejExtError::BadLength(data.len()));
        }
        if data.len() > u32::MAX as usize {
            return Err(SejExtError::BadLength(data.len()));
        }
        let mut params = params;
        params.length = data.len() as u32;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_DEVICE_CTRL.to_le_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_EXT_SEJ.to_le_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &params.to_bytes())?;
        self.ext_download(data)?;
        let out = self.ext_upload(data.len())?;
        self.read_ext_status()?;
        Ok(out)
    }

    /// Arranca las extensiones DA (Penumbra `boot_extensions`,
    /// `xflash/exts.rs`): sube el binario de la extensión
    /// (ya parcheado con su tabla de punteros) a su dirección
    /// de carga con `boot_to_da2`, pide el ExtAck y manda el
    /// contexto con ExtSetupDaCtx. Al terminar, marca
    /// `extensions_booted` y `sej_aes` (y los 8 conectores de
    /// seccfg) pueden correr de verdad.
    ///
    /// Flujo (véase `mtk::da::extensions` para el
    /// detalle y lo que falta):
    ///   1. `boot_to_da2(ext.binary(), ext.load_address())`:
    ///      la extensión se sube a 0x68000000 (o 0x4FFF0000)
    ///      y registra sus comandos en la DA2.
    ///   2. DeviceCtrl + ExtAck (0x0F0000): la extensión
    ///      contesta con un paquete de datos. Penumbra solo
    ///      registra esos bytes; aquí basta con que el
    ///      intercambio salga bien (flujo de mtkclient:
    ///      `device_control`, status tras cada envío + datos
    ///      + status final; Penumbra manda los dos ids
    ///      seguidos sin leer los status intermedios: si la
    ///      extensión no contesta, esa es la primera variante
    ///      que hay que probar en hardware).
    ///   3. DeviceCtrl + ExtSetupDaCtx (0x0F0001) + DaCtx
    ///      (32 bytes): TRES paquetes seguidos SIN lecturas
    ///      de status, como `sej_aes` (Penumbra `devctrl` con
    ///      parámetros); la variante de mtkclient lee un
    ///      status tras cada envío.
    ///
    /// Un error aquí NO marca `extensions_booted`: la sesión
    /// DA2 subyacente suele seguir sirviendo para las
    /// operaciones normales de flash (Penumbra trata todos
    /// estos fallos como no fatales, "continuing without
    /// extensions"), pero el que llama decide: si el boot_to
    /// de la extensión falló a mitad de la subida, reiniciar
    /// la sesión es lo prudente. El binario lo aporta el que
    /// llama (`XFlashExtension`: `da_x.bin` de Penumbra, no
    /// incluido en esta herramienta): sin él, el error es
    /// `DaExtError::BinaryMissing` y no se manda nada.
    pub fn boot_extensions(&mut self, ext: &XFlashExtension) -> Result<(), DaExtError> {
        self.boot_to_da2(ext.binary(), ext.load_address())?;
        // ExtAck: el intercambio tiene que salir bien; el
        // contenido de la respuesta no se valida (Penumbra
        // tampoco lo valida: solo lo registra).
        let _ack = self.device_control(XF_EXT_ACK)?;
        // ExtSetupDaCtx: tres paquetes seguidos, sin status
        // intermedios (como sej_aes).
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_DEVICE_CTRL.to_le_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_EXT_SETUP_DA_CTX.to_le_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &ext.ctx().to_bytes())?;
        self.extensions_booted = true;
        Ok(())
    }

    /// Valida un nombre de partición para los métodos por
    /// nombre (no vacío, ASCII, como mucho 0x40 bytes).
    fn check_partition_name(name: &str) -> Result<(), ChannelError> {
        if name.is_empty() || name.len() > XF_MAX_PARTITION_NAME || !name.is_ascii() {
            return Err(ChannelError::Protocol(format!(
                "invalid partition name: {name:?}"
            )));
        }
        Ok(())
    }

    /// Lee una partición por nombre (Penumbra
    /// `xflash/flash.rs`, `read_partition`): Upload (0x010002)
    /// + nombre, tamaño LE u64 + status, datos con ACK por
    /// trozo. Sin status final (Penumbra no lo lee aquí).
    /// Los comandos mayores se mandan con `send_packet`
    /// directo: `begin_command` leería un status tras el
    /// comando y desincronizaría el flujo.
    pub fn read_partition(&mut self, name: &str) -> Result<Vec<u8>, ChannelError> {
        Self::check_partition_name(name)?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_UPLOAD.to_le_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, name.as_bytes())?;
        let (_, size_packet) = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
        if size_packet.len() < 8 {
            return Err(ChannelError::Protocol(
                "XFlash read partition: size reply too short".to_string(),
            ));
        }
        let size = u64::from_le_bytes([
            size_packet[0],
            size_packet[1],
            size_packet[2],
            size_packet[3],
            size_packet[4],
            size_packet[5],
            size_packet[6],
            size_packet[7],
        ]);
        if size > XF_MAX_PARTITION_READ as u64 {
            return Err(ChannelError::Protocol(format!(
                "XFlash read partition {name}: size {size} exceeds the limit of {XF_MAX_PARTITION_READ}"
            )));
        }
        self.read_ext_status()?;
        self.ext_upload(size as usize)
    }

    /// Escribe una partición por nombre (Penumbra
    /// `xflash/flash.rs`, `write_partition`): DeviceCtrl +
    /// StartDlInfo + status, Download (0x010001) + nombre +
    /// tamaño LE u64, datos con el patrón de 3 paquetes de
    /// `ext_download` y DeviceCtrl + EndDlInfo + status.
    /// SIN relleno a 512 (diferencia con `write_data`, que sí
    /// rellena): se escribe exactamente `data.len()`.
    /// Dry-run: valida y anota, sin mandar nada al equipo.
    pub fn write_partition(&mut self, name: &str, data: &[u8]) -> Result<(), ChannelError> {
        Self::check_partition_name(name)?;
        if data.is_empty() {
            return Err(ChannelError::Protocol(
                "XFlash write partition: empty data".to_string(),
            ));
        }
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "xflash write_partition",
                name.to_string(),
                data.len() as u64,
            );
            return Ok(());
        }
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_DEVICE_CTRL.to_le_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_START_DL_INFO.to_le_bytes())?;
        self.read_ext_status()?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_DOWNLOAD.to_le_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, name.as_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &(data.len() as u64).to_le_bytes())?;
        self.ext_download(data)?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_DEVICE_CTRL.to_le_bytes())?;
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_END_DL_INFO.to_le_bytes())?;
        self.read_ext_status()
    }

    /// Apaga o reinicia el equipo (SHUTDOWN 0x010007, verificado
    /// en mtkclient xflash_lib.py shutdown): comando, status 0,
    /// 8 flags u32 LE (hasflags, enablewdt 0, async_mode,
    /// bootmode, dl_bit, dont_resetrtc 0, leaveusb 0, 0) y
    /// status 0. hasflags es 1 si async_mode, dl_bit o un
    /// bootmode distinto de Normal. Tras esto la DA cierra el
    /// puerto: el que llama debe soltar la sesión (el equipo se
    /// apaga o reinicia).
    pub fn shutdown(
        &mut self,
        async_mode: bool,
        dl_bit: bool,
        bootmode: DaBootMode,
    ) -> Result<(), ChannelError> {
        self.begin_command(XF_SHUTDOWN)?;
        let hasflags: u32 = if async_mode || dl_bit || bootmode != DaBootMode::Normal {
            1
        } else {
            0
        };
        let flags = [
            hasflags,
            0,
            async_mode as u32,
            bootmode.value(),
            dl_bit as u32,
            0,
            0,
            0,
        ];
        let mut params = [0u8; 32];
        for (i, flag) in flags.iter().enumerate() {
            params[i * 4..i * 4 + 4].copy_from_slice(&flag.to_le_bytes());
        }
        self.send_params(&params)
    }

    /// Pide alta velocidad USB (SWITCH_USB_SPEED 0x01000B,
    /// mtkclient xflash_lib.py set_usb_speed): comando, status 0,
    /// parámetro u32 LE 0x0E8D2001 y status 0. El equipo
    /// re-enumera como puerto DA 0x0E8D:0x2001: el que llama
    /// debe cerrar esta sesión y reconectar al puerto nuevo.
    pub fn set_usb_speed(&mut self) -> Result<(), ChannelError> {
        self.begin_command(XF_SWITCH_USB_SPEED)?;
        self.send_params(&0x0E8D2001u32.to_le_bytes())
    }

    /// Pregunta la velocidad USB actual (GET_USB_SPEED 0x04000B,
    /// mtkclient xflash_lib.py get_usb_speed): devuelve
    /// "full-speed", "high-speed" o "hyper-speed" (el texto que
    /// manda la DA, sin los NUL de relleno).
    pub fn get_usb_speed(&mut self) -> Result<String, ChannelError> {
        let data = self.device_control(XF_GET_USB_SPEED)?;
        let text = String::from_utf8_lossy(&data);
        Ok(text.trim_end_matches('\0').to_string())
    }

    /// Lee la información de eMMC (GET_EMMC_INFO 0x040001,
    /// mtkclient xflash_lib.py get_emmc_info): tipo u32,
    /// block_size u32, boot1/boot2/rpmb/gp1..gp4/user_size 8×u64,
    /// cid 16 B, fwver u64 (mínimo 96 B). Es una consulta de
    /// la DA2: hay que llamarla tras boot_to_da2.
    pub fn get_emmc_info(&mut self) -> Result<XFlashEmmcInfo, ChannelError> {
        let data = self.device_control(XF_GET_EMMC_INFO)?;
        if data.len() < 96 {
            return Err(ChannelError::Protocol(format!(
                "GET_EMMC_INFO reply too short: {} bytes",
                data.len()
            )));
        }
        let mut cid = [0u8; 16];
        cid.copy_from_slice(&data[72..88]);
        Ok(XFlashEmmcInfo {
            block_size: le_u32(&data, 4).unwrap_or(0),
            boot1_size: le_u64(&data, 8).unwrap_or(0),
            boot2_size: le_u64(&data, 16).unwrap_or(0),
            rpmb_size: le_u64(&data, 24).unwrap_or(0),
            gp_sizes: [
                le_u64(&data, 32).unwrap_or(0),
                le_u64(&data, 40).unwrap_or(0),
                le_u64(&data, 48).unwrap_or(0),
                le_u64(&data, 56).unwrap_or(0),
            ],
            user_size: le_u64(&data, 64).unwrap_or(0),
            cid,
            fw_version: le_u64(&data, 88).unwrap_or(0),
        })
    }

    /// Lee la información de UFS (GET_UFS_INFO 0x040004,
    /// mtkclient xflash_lib.py get_ufs_info): tipo u32,
    /// block_size u32, lu2_size, lu1_size, lu0_size u64,
    /// cid 16 B en el offset 32 (mínimo 48 B).
    pub fn get_ufs_info(&mut self) -> Result<XFlashUfsInfo, ChannelError> {
        let data = self.device_control(XF_GET_UFS_INFO)?;
        if data.len() < 48 {
            return Err(ChannelError::Protocol(format!(
                "GET_UFS_INFO reply too short: {} bytes",
                data.len()
            )));
        }
        let mut cid = [0u8; 16];
        cid.copy_from_slice(&data[32..48]);
        Ok(XFlashUfsInfo {
            block_size: le_u32(&data, 4).unwrap_or(0),
            lu2_size: le_u64(&data, 8).unwrap_or(0),
            lu1_size: le_u64(&data, 16).unwrap_or(0),
            lu0_size: le_u64(&data, 24).unwrap_or(0),
            cid,
        })
    }

    /// Lee la información de NAND (GET_NAND_INFO 0x040002,
    /// mtkclient xflash_lib.py get_nand_info): tipo,
    /// page_size, block_size, spare_size u32, total_size u64,
    /// available_size u64, bmt_exist 1 B, nand_id 12 B
    /// (mínimo 45 B).
    pub fn get_nand_info(&mut self) -> Result<XFlashNandInfo, ChannelError> {
        let data = self.device_control(XF_GET_NAND_INFO)?;
        if data.len() < 45 {
            return Err(ChannelError::Protocol(format!(
                "GET_NAND_INFO reply too short: {} bytes",
                data.len()
            )));
        }
        let mut nand_id = [0u8; 12];
        nand_id.copy_from_slice(&data[33..45]);
        Ok(XFlashNandInfo {
            page_size: le_u32(&data, 4).unwrap_or(0),
            block_size: le_u32(&data, 8).unwrap_or(0),
            spare_size: le_u32(&data, 12).unwrap_or(0),
            total_size: le_u64(&data, 16).unwrap_or(0),
            available_size: le_u64(&data, 24).unwrap_or(0),
            bmt_exist: data[32] != 0,
            nand_id,
        })
    }

    /// Lee la información de NOR (GET_NOR_INFO 0x040003,
    /// mtkclient xflash_lib.py get_nor_info): tipo u32,
    /// page_size u32, available_size u64 (mínimo 16 B).
    pub fn get_nor_info(&mut self) -> Result<XFlashNorInfo, ChannelError> {
        let data = self.device_control(XF_GET_NOR_INFO)?;
        if data.len() < 16 {
            return Err(ChannelError::Protocol(format!(
                "GET_NOR_INFO reply too short: {} bytes",
                data.len()
            )));
        }
        Ok(XFlashNorInfo {
            page_size: le_u32(&data, 4).unwrap_or(0),
            available_size: le_u64(&data, 8).unwrap_or(0),
        })
    }

    /// FlashInfo desde la info UFS de la DA. El área de
    /// usuario es LU0 (la grande: ~120 GB en los logs de
    /// mtkclient, LU0 Size 0x1dcd800000); LU1 y LU2 son las
    /// LUN de boot (4 MB). Antes el total se ponía en LU2 y
    /// el boot1 en LU0, al revés: en UFS el total salía 4 MB
    /// y check_write_bounds rechazaba cualquier escritura
    /// mayor. None si LU0 es 0 (sin área de usuario).
    fn ufs_flash_info(ufs: &XFlashUfsInfo) -> Option<FlashInfo> {
        if ufs.lu0_size == 0 {
            return None;
        }
        Some(FlashInfo {
            kind: FlashKind::Ufs,
            total_size_bytes: Some(ufs.lu0_size),
            boot1_size_bytes: Some(ufs.lu1_size),
            boot2_size_bytes: Some(ufs.lu2_size),
            rpmb_size_bytes: None,
            block_size_bytes: Some(ufs.block_size as u64),
            download_status: None,
            boot_style: None,
            soc_ok: None,
            // El cid de UFS no es un CID eMMC (otro
            // layout): no se guarda ni se deriva el
            // producto de él.
            cid: None,
        })
    }

    /// Prueba los storages en orden (eMMC, UFS, NAND, NOR) y
    /// devuelve el FlashInfo del primero que conteste con un
    /// tamaño mayor que cero; lo guarda en storage_info, que
    /// write_data y format usan como límite. Cada sonda que
    /// falla se traga (la DA contesta con status != 0 o con
    /// datos demasiado cortos): si todas fallan, error claro.
    /// Es una consulta de la DA2: hay que llamarla tras
    /// boot_to_da2.
    pub fn get_storage_info(&mut self) -> Result<FlashInfo, ChannelError> {
        if let Ok(emmc) = self.get_emmc_info() {
            if emmc.user_size > 0 {
                let info = FlashInfo {
                    kind: FlashKind::Emmc,
                    total_size_bytes: Some(emmc.user_size),
                    boot1_size_bytes: Some(emmc.boot1_size),
                    boot2_size_bytes: Some(emmc.boot2_size),
                    rpmb_size_bytes: Some(emmc.rpmb_size),
                    block_size_bytes: Some(emmc.block_size as u64),
                    download_status: None,
                    boot_style: None,
                    soc_ok: None,
                    // El CID ya viene parseado en get_emmc_info
                    // (16 B @72); todo ceros es "sin CID".
                    cid: if emmc.cid.iter().all(|b| *b == 0) {
                        None
                    } else {
                        Some(emmc.cid)
                    },
                };
                self.storage_info = Some(info);
                return Ok(info);
            }
        }
        if let Ok(ufs) = self.get_ufs_info() {
            if let Some(info) = Self::ufs_flash_info(&ufs) {
                self.storage_info = Some(info);
                return Ok(info);
            }
        }
        if let Ok(nand) = self.get_nand_info() {
            if nand.total_size > 0 {
                let info = FlashInfo {
                    kind: FlashKind::Nand,
                    total_size_bytes: Some(nand.total_size),
                    boot1_size_bytes: None,
                    boot2_size_bytes: None,
                    rpmb_size_bytes: None,
                    block_size_bytes: Some(nand.block_size as u64),
                    download_status: None,
                    boot_style: None,
                    soc_ok: None,
                    cid: None,
                };
                self.storage_info = Some(info);
                return Ok(info);
            }
        }
        if let Ok(nor) = self.get_nor_info() {
            if nor.available_size > 0 {
                let info = FlashInfo {
                    kind: FlashKind::Nor,
                    total_size_bytes: Some(nor.available_size),
                    boot1_size_bytes: None,
                    boot2_size_bytes: None,
                    rpmb_size_bytes: None,
                    block_size_bytes: None,
                    download_status: None,
                    boot_style: None,
                    soc_ok: None,
                    cid: None,
                };
                self.storage_info = Some(info);
                return Ok(info);
            }
        }
        Err(ChannelError::Protocol(
            "no storage info available from the DA (eMMC/UFS/NAND/NOR probes all failed)"
                .to_string(),
        ))
    }

    /// Límite de escritura/borrado (punto 7, endurecido, igual
    /// que en DaSession): si get_storage_info() dejó un tamaño
    /// total conocido, la escritura no puede pasar de él. Se
    /// rechaza con error claro, nunca se trunca en silencio. Es
    /// un límite contra el total del área de usuario, no contra
    /// la partición concreta (para eso está la GPT): un borrado
    /// o una escritura que pasara del final del flash entero
    /// siempre es un error. Cuando el tamaño NO se conoce, la
    /// escritura/borrado por dirección cruda se RECHAZA (antes
    /// seguía sin límite): hay que llamar a get_storage_info()
    /// primero, o activar el opt-in explícito con
    /// set_allow_unbounded(true). Las vías por nombre de
    /// partición (write_partition) no pasan por aquí: la DA
    /// resuelve el nombre por su cuenta.
    fn check_write_bounds(&self, address: u64, length: u64) -> Result<(), ChannelError> {
        xf_check_write_bounds(
            address,
            length,
            self.storage_info
                .as_ref()
                .and_then(|info| info.total_size_bytes),
            self.allow_unbounded,
        )
    }

    /// Lee flash (READ_DATA 0x010005, verificado).
    /// Parámetros <IIQQ + 32 bytes a cero (storage, parttype,
    /// dirección, tamaño). Cada chunk de datos se confirma con
    /// un ACK 0u32. Contabilidad de status verificada en
    /// mtkclient (cmd_read_data) y Penumbra (flash::read_flash):
    /// status tras el comando, tras los parámetros y uno más
    /// antes de los datos.
    pub fn read_data(
        &mut self,
        storage: u32,
        parttype: u32,
        address: u64,
        size: u64,
    ) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::with_capacity(size as usize);
        self.read_data_to_writer(storage, parttype, address, size, &mut out)?;
        Ok(out)
    }

    /// Lee flash volcando los datos en el writer (para
    /// particiones grandes). Los paquetes de 4 bytes que
    /// llegan entre los datos son status (0 = seguir, otro
    /// valor = error): se saltan sin contarlos como datos
    /// (mtkclient readflash hace lo mismo con slength == 4).
    pub fn read_data_to_writer(
        &mut self,
        storage: u32,
        parttype: u32,
        address: u64,
        size: u64,
        writer: &mut dyn Write,
    ) -> Result<u64, ChannelError> {
        self.begin_command(XF_READ_DATA)?;
        let params = pack_read_write_params(storage, parttype, address, size);
        self.send_params(&params)?;
        // Tercer status antes de los datos (mtkclient y Penumbra).
        let status = self.read_status()?;
        if status != 0 {
            return Err(ChannelError::Protocol(format!(
                "XFlash read rejected: 0x{status:08x} ({})",
                xflash_error_description(status)
            )));
        }
        let mut remaining = size;
        let mut total: u64 = 0;
        while remaining > 0 {
            let (_, chunk) = self.read_packet_timeout(DA_PACKET_TIMEOUT)?;
            if chunk.len() == 4 {
                // Paquete de status entre los datos.
                let flag = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if flag != 0 {
                    return Err(ChannelError::Protocol(format!(
                        "XFlash read failed mid-stream: 0x{flag:08x} ({})",
                        xflash_error_description(flag)
                    )));
                }
                continue;
            }
            if chunk.len() < 4 {
                return Err(ChannelError::Protocol(format!(
                    "XFlash read packet too short: {} bytes",
                    chunk.len()
                )));
            }
            let take = (chunk.len() as u64).min(remaining) as usize;
            writer
                .write_all(&chunk[..take])
                .map_err(|e| ChannelError::Protocol(format!("write failed: {e}")))?;
            total += take as u64;
            remaining -= take as u64;
            self.send_ack()?;
        }
        self.finish_command()?;
        Ok(total)
    }

    /// Escribe flash (WRITE_DATA 0x010004, verificado).
    /// Parámetros <IIQQ + 32 bytes a cero, igual que en
    /// lectura (mtkclient cmd_write_data). Por chunk se mandan
    /// TRES paquetes: 0u32, checksum aditivo de 16 bits del
    /// chunk (suma de sus bytes & 0xFFFF) y los datos; tras los
    /// tres, un solo status (mtkclient writeflash y Penumbra
    /// download_data_with). La longitud se rellena a múltiplo
    /// de 512 con ceros (mtkclient writeflash). Al final, status
    /// y DeviceCtrl CC_OPTIONAL_DOWNLOAD_ACT (mtkclient; Penumbra
    /// lo omite).
    pub fn write_data(
        &mut self,
        storage: u32,
        parttype: u32,
        address: u64,
        data: &[u8],
    ) -> Result<(), ChannelError> {
        // Longitud rellenada a múltiplo de 512.
        let padded_len = data.len().div_ceil(512) * 512;
        // Límite de tamaño conocido (punto 7): se comprueba
        // antes de mandar nada al equipo.
        self.check_write_bounds(address, padded_len as u64)?;
        // Dry-run (punto 9): la validación ya pasó; se anota
        // lo que se habría escrito y se vuelve sin mandar nada
        // al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "xflash write_data",
                format!("0x{address:x} (storage {storage}, parttype {parttype})"),
                padded_len as u64,
            );
            return Ok(());
        }
        self.begin_command(XF_WRITE_DATA)?;
        let params = pack_read_write_params(storage, parttype, address, padded_len as u64);
        self.send_params(&params)?;
        let chunk_size = if self.write_packet_length == 0 {
            LEGACY_PACKET_SIZE
        } else {
            self.write_packet_length
        };
        let mut offset = 0usize;
        while offset < padded_len {
            let chunk_len = (padded_len - offset).min(chunk_size);
            // Chunk con ceros de relleno al final si hace falta.
            let mut chunk = vec![0u8; chunk_len];
            let from_data = data.len().saturating_sub(offset).min(chunk_len);
            if from_data > 0 {
                chunk[..from_data].copy_from_slice(&data[offset..offset + from_data]);
            }
            // Checksum aditivo de 16 bits del chunk.
            let checksum: u32 = chunk.iter().map(|&b| b as u32).sum::<u32>() & 0xFFFF;
            self.send_packet(XF_TYPE_PROTOCOL_FLOW, &0u32.to_le_bytes())?;
            self.send_packet(XF_TYPE_PROTOCOL_FLOW, &checksum.to_le_bytes())?;
            self.send_packet(XF_TYPE_PROTOCOL_FLOW, &chunk)?;
            let status = self.read_status()?;
            if status != 0 {
                return Err(ChannelError::Protocol(format!(
                    "XFlash write chunk rejected: 0x{status:08x} ({})",
                    xflash_error_description(status)
                )));
            }
            offset += chunk_len;
        }
        self.finish_command()?;
        self.device_control_action(XF_CC_OPTIONAL_DOWNLOAD_ACT, None)?;
        Ok(())
    }

    /// Borra / formatea un rango (FORMAT 0x010003, verificado),
    /// con informe de progreso. Parámetros <IIQQ + 32 bytes a
    /// cero, igual que en lectura (mtkclient formatflash).
    /// Sin envoltura StartDlInfo/EndDlInfo: mtkclient no la usa
    /// en formatflash (el START_DL_INFO de writeflash está
    /// comentado) y manda en esto; Penumbra sí envuelve el
    /// formato en DeviceCtrl StartDlInfo/EndDlInfo (erase_flash).
    /// Si un equipo rechaza el FORMAT pelado, ahí es lo primero
    /// que hay que revisar.
    pub fn format(
        &mut self,
        storage: u32,
        parttype: u32,
        address: u64,
        size: u64,
    ) -> Result<(), ChannelError> {
        self.format_with_progress(storage, parttype, address, size, &mut |_| {})
    }

    /// Borra / formatea el área de usuario (frp, userdata, ...)
    /// por dirección y tamaño ya resueltos: equivalente a
    /// mtkclient `da_erase` (mtk_da_handler.py), que resuelve
    /// la partición por GPT/PMT en el host
    /// (`detect_partition`) y luego llama a `formatflash`
    /// con parttype "user". La pareja (storage, parttype) sale
    /// de xf_user_area_params() para el tipo de flash del
    /// equipo. NO hay format_partition(name) aquí: XFlash no
    /// tiene lector de GPT, así que el llamador resuelve la
    /// dirección y el tamaño desde la GPT del host primero y
    /// los pasa aquí. En dry-run valida y anota el plan, sin
    /// mandar nada al equipo.
    pub fn format_user_area(
        &mut self,
        address: u64,
        size: u64,
        storage: u32,
        parttype: u32,
    ) -> Result<(), ChannelError> {
        self.format(storage, parttype, address, size)
    }

    /// Borra / formatea un rango, con informe de progreso (0-100).
    pub fn format_with_progress(
        &mut self,
        storage: u32,
        parttype: u32,
        address: u64,
        size: u64,
        progress: &mut dyn FnMut(u32),
    ) -> Result<(), ChannelError> {
        // Un formato de tamaño cero no es un borrado: es un
        // error del llamador (los tamaños salen de la tabla de
        // particiones, que rechaza size 0). Fallar antes de
        // mandar nada al equipo.
        if size == 0 {
            return Err(ChannelError::Protocol(
                "XFlash format: zero size".to_string(),
            ));
        }
        // Límite de tamaño conocido (punto 7): se comprueba
        // antes de mandar nada al equipo.
        self.check_write_bounds(address, size)?;
        // Dry-run (punto 9): la validación ya pasó; se anota
        // lo que se habría borrado y se vuelve sin mandar nada
        // al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "xflash format",
                format!("0x{address:x} (storage {storage}, parttype {parttype})"),
                size,
            );
            return Ok(());
        }
        self.begin_command(XF_FORMAT)?;
        let params = pack_read_write_params(storage, parttype, address, size);
        self.send_params(&params)?;
        // El tercer status es el primer informe de progreso:
        // el pump lo traga hasta el COMPLETE (DA_FORMAT_TIMEOUT
        // por paquete: un borrado puede tardar minutos).
        self.finish_command_with_progress_timeout(progress, DA_FORMAT_TIMEOUT)?;
        Ok(())
    }

    /// Carga la DA2 desde la DA1 XFlash (BootTo 0x010008).
    /// Flujo verificado en mtkclient (boot_to) y Penumbra
    /// (boot_to): comando, status 0, parámetros <QQ (dirección,
    /// longitud) sin status detrás, datos de la DA2 en un solo
    /// paquete lógico (cabecera con la longitud total y el cuerpo
    /// en trozos de write_packet_length), status 0, pausa de 0,5 s y
    /// status final 0 o SyncSignal (0x434E5953).
    pub fn boot_to_da2(&mut self, da2: &[u8], address: u32) -> Result<(), ChannelError> {
        self.begin_command(XF_BOOT_TO)?;
        let mut params = [0u8; 16];
        params[0..8].copy_from_slice(&(address as u64).to_le_bytes());
        params[8..16].copy_from_slice(&(da2.len() as u64).to_le_bytes());
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &params)?;
        // Datos de la DA2: una cabecera con la longitud total y
        // el cuerpo en trozos (mtkclient send_data y Penumbra
        // send_data escriben la cabecera y luego el cuerpo por
        // trozos, no un paquete por trozo).
        let header = xflash_header(XF_TYPE_PROTOCOL_FLOW, da2.len() as u32);
        self.channel.write(&header)?;
        let chunk_size = if self.write_packet_length == 0 {
            LEGACY_PACKET_SIZE
        } else {
            self.write_packet_length
        };
        let mut offset = 0usize;
        while offset < da2.len() {
            let chunk_len = (da2.len() - offset).min(chunk_size);
            self.channel.write(&da2[offset..offset + chunk_len])?;
            offset += chunk_len;
        }
        // Status tras los datos: 0 = la DA2 llegó bien.
        let status = self.read_status()?;
        if status != 0 {
            return Err(ChannelError::Protocol(format!(
                "XFlash boot_to data rejected: 0x{status:08x} ({})",
                xflash_error_description(status)
            )));
        }
        // La DA2 tarda en arrancar antes de contestar.
        std::thread::sleep(XF_BOOT_TO_SETTLE);
        let status = self.read_status()?;
        if status == 0 || status == XF_SYNC_SIGNAL {
            Ok(())
        } else {
            Err(ChannelError::Protocol(format!(
                "XFlash boot_to failed: 0x{status:08x} ({})",
                xflash_error_description(status)
            )))
        }
    }

    /// Carga la DA2 usando el exploit Carbonara para saltar la verificación de firma/hash.
    /// 
    /// Funciona enviando un pequeño payload ARM (específico del chip) a una dirección
    /// de memoria de la DA1 para que sobrescriba el hash esperado de la DA2. 
    /// Luego, se envía la DA2 normal, la DA1 calcula su hash, lo compara con el
    /// modificado y la ejecuta sin quejarse.
    pub fn boot_to_da2_carbonara(
        &mut self,
        hw_code: u16,
        da2: &[u8],
        da2_addr: u32,
    ) -> Result<(), ChannelError> {
        
        // 1. Obtener el payload para este chip
        let payload: CarbonaraPayload = get_carbonara_payload(hw_code)?;

        // 2. PRIMER BOOT_TO: Inyectar el payload de Carbonara
        println!("[Carbonara] Inyectando payload en 0x{:08x} ({} bytes)...", payload.address, payload.data.len());
        
        match self.boot_to_da2(payload.data, payload.address) {
            Ok(_) => println!("[Carbonara] Payload aceptado."),
            Err(e) => {
                // Es MUY probable que el payload NO devuelva el XF_SYNC_SIGNAL (0x434E5953) 
                // porque no es una DA completa, solo un parcheador. 
                // Ignoramos el error del status final y continuamos.
                println!("[Carbonara] Aviso (normal si no hay SyncSignal): {:?}", e);
            }
        }

        // 3. SEGUNDO BOOT_TO: Enviar la DA2 real sin firmar o modificada
        println!("[Carbonara] Enviando DA2 en 0x{:08x} ({} bytes)...", da2_addr, da2.len());
        self.boot_to_da2(da2, da2_addr)?;

        println!("[Carbonara] ¡DA2 cargada con éxito!");
        Ok(())
    }

    /// Setup de la DA1 XFlash tras el jump_da (Penumbra
    /// upload_stage1 y mtkclient setup_env/setup_hw_init/
    /// send_emi/set_checksum_level). Hay que llamarlo justo
    /// después de into_channel(), antes que ningún otro comando:
    /// la DA1 manda el sync 0xC0 al arrancar.
    ///   1. Se lee el 0xC0 y se contesta con un paquete
    ///      SyncSignal (0x434E5953).
    ///   2. SetupEnvironment con da_log_level INFO (2),
    ///      log_channel USB (2), system_os Windows (0),
    ///      ufs_provision 0 y reserved 0 (20 bytes <IIIII).
    ///   3. SetupHwInitParams con 4 bytes a cero.
    ///   4. Status: 0 o SyncSignal.
    ///   5. EMI: se pregunta el agente de conexión; si no es
    ///      "preloader", se sube el blob EMI (InitExtRam +
    ///      longitud u32 + datos). Sin EMI la DA1 no inicializa
    ///      la DRAM en equipos que llegan por BROM.
    ///   6. SetChecksumLevel(0).
    /// `emi` es el blob EMI ya extraído del preloader; si es
    /// None, se salta el paso 5 (vale cuando el agente es
    /// "preloader", que ya dejó la DRAM lista). Extraer el EMI
    /// de un fichero preloader necesita un parser del preloader
    /// (TODO).
    pub fn setup_da1(&mut self, emi: Option<&[u8]>) -> Result<(), ChannelError> {
        // Paso 1: sync 0xC0 de la DA1 y respuesta SyncSignal.
        let sync = self.channel.read_exact_timeout(1, DA_SYNC_TIMEOUT)?;
        if sync[0] != DA_SYNC_CHAR {
            return Err(ChannelError::Protocol(format!(
                "XFlash DA1 sync mismatch: expected 0x{:02x}, got 0x{:02x}",
                DA_SYNC_CHAR, sync[0]
            )));
        }
        // SyncSignal en dos escrituras (cabecera y datos), como
        // Penumbra y mtkclient (xsend escribe cabecera y datos
        // por separado).
        let sync_header = xflash_header(XF_TYPE_PROTOCOL_FLOW, 4);
        self.channel.write(&sync_header)?;
        self.channel.write(&XF_SYNC_SIGNAL.to_le_bytes())?;
        // Paso 2: SetupEnvironment (20 bytes <IIIII).
        let mut env = [0u8; 20];
        env[0..4].copy_from_slice(&XF_LOG_LEVEL_INFO.to_le_bytes());
        env[4..8].copy_from_slice(&XF_LOG_CHANNEL_USB.to_le_bytes());
        env[8..12].copy_from_slice(&XF_SYSTEM_OS_WINDOWS.to_le_bytes());
        // ufs_provision (12..16) y reserved (16..20) a cero.
        self.send_packet(XF_TYPE_PROTOCOL_FLOW, &XF_SETUP_ENVIRONMENT.to_le_bytes())?;
        self.send_params(&env)?;
        // Paso 3: SetupHwInitParams con 4 bytes a cero.
        self.send_packet(
            XF_TYPE_PROTOCOL_FLOW,
            &XF_SETUP_HW_INIT_PARAMS.to_le_bytes(),
        )?;
        self.send_params(&[0u8; 4])?;
        // Paso 4: status 0 o SyncSignal.
        let status = self.read_status()?;
        if status != 0 && status != XF_SYNC_SIGNAL {
            return Err(ChannelError::Protocol(format!(
                "XFlash DA1 setup rejected: 0x{status:08x} ({})",
                xflash_error_description(status)
            )));
        }
        // Paso 5: EMI, solo si el agente no es "preloader".
        if let Some(emi_bytes) = emi {
            let agent = self.device_control(XF_GET_CONNECTION_AGENT)?;
            if agent != b"preloader" {
                self.begin_command(XF_INIT_EXT_RAM)?;
                // mtkclient send_emi espera 10 ms antes de la longitud.
                std::thread::sleep(Duration::from_millis(10));
                self.send_packet(
                    XF_TYPE_PROTOCOL_FLOW,
                    &(emi_bytes.len() as u32).to_le_bytes(),
                )?;
                self.send_params(emi_bytes)?;
            }
        }
        // Paso 6: sin checksum (0 = NONE).
        self.device_control_action(XF_SET_CHECKSUM_LEVEL, Some(&0u32.to_le_bytes()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_read_write_params_matches_mtkclient_layout() {
        // mtkclient xflash_lib.py formatflash / cmd_read_data:
        // pack("<IIQQ", storage, parttype, addr, length) más
        // pack("<IIIIIIII", NandExtension) con los 8 campos a
        // cero por defecto (xflash_flash_param.py). 56 bytes en
        // total, todo little-endian, los últimos 32 a cero.
        let params = pack_read_write_params(1, 8, 0x100000, 0x100000);
        assert_eq!(params.len(), 56);
        assert_eq!(&params[0..4], &1u32.to_le_bytes());
        assert_eq!(&params[4..8], &8u32.to_le_bytes());
        assert_eq!(&params[8..16], &0x100000u64.to_le_bytes());
        assert_eq!(&params[16..24], &0x100000u64.to_le_bytes());
        assert_eq!(&params[24..56], &[0u8; 32]);
        // Otro ejemplo (UFS, área de usuario).
        let params = pack_read_write_params(0x30, 3, 0x200000, 0x80000);
        assert_eq!(&params[0..4], &0x30u32.to_le_bytes());
        assert_eq!(&params[4..8], &3u32.to_le_bytes());
        assert_eq!(&params[24..56], &[0u8; 32]);
    }

    #[test]
    fn ufs_flash_info_uses_lu0_as_total() {
        // mtkclient: LU0 es el área de usuario (~120 GB),
        // LU1 y LU2 las LUN de boot (4 MB). El total es LU0.
        let ufs = XFlashUfsInfo {
            block_size: 0x1000,
            lu2_size: 0x400000,
            lu1_size: 0x400000,
            lu0_size: 0x1dcd800000,
            cid: [0u8; 16],
        };
        let info = XFlashSession::ufs_flash_info(&ufs).expect("LU0 con tamaño");
        assert!(matches!(info.kind, FlashKind::Ufs));
        assert_eq!(info.total_size_bytes, Some(0x1dcd800000));
        assert_eq!(info.boot1_size_bytes, Some(0x400000));
        assert_eq!(info.boot2_size_bytes, Some(0x400000));
        assert!(XFlashSession::ufs_flash_info(&XFlashUfsInfo {
            lu0_size: 0,
            ..ufs
        })
        .is_none());
    }

    #[test]
    fn user_area_params_match_mtkclient_storage() {
        // mtkclient storage.py: DaStorage + EmmcPartitionType
        // + UFSPartitionType + partitiontype_and_size (que
        // normaliza EMMC/SDMMC a storage 1).
        assert_eq!(
            xf_user_area_params(FlashKind::Emmc).ok(),
            Some((1, 8)),
            "eMMC user area is storage 1, parttype 8"
        );
        assert_eq!(
            xf_user_area_params(FlashKind::Sdc).ok(),
            Some((1, 8)),
            "SDMMC normalizes to storage 1, parttype 8"
        );
        assert_eq!(
            xf_user_area_params(FlashKind::Ufs).ok(),
            Some((0x30, 3)),
            "UFS user area is storage 0x30, parttype 3"
        );
        assert_eq!(
            xf_user_area_params(FlashKind::Nand).ok(),
            Some((0x10, 8)),
            "NAND user area is storage 0x10, parttype 8"
        );
        assert_eq!(
            xf_user_area_params(FlashKind::Nor).ok(),
            Some((0x20, 8)),
            "NOR user area is storage 0x20, parttype 8"
        );
        assert!(
            xf_user_area_params(FlashKind::Unknown).is_err(),
            "unknown flash kind must error, never invent a storage value"
        );
        assert_eq!(xf_storage_for_flash_kind(FlashKind::Emmc).ok(), Some(1));
        assert_eq!(xf_storage_for_flash_kind(FlashKind::Ufs).ok(), Some(0x30));
        assert_eq!(xf_user_parttype(FlashKind::Emmc).ok(), Some(8));
        assert_eq!(xf_user_parttype(FlashKind::Ufs).ok(), Some(3));
    }

    #[test]
    fn xf_bounds_refuse_unknown_total_for_raw_writes() {
        // Sin tamaño conocido y sin opt-in: error claro.
        let error = xf_check_write_bounds(0x1000, 0x1000, None, false)
            .expect_err("unknown flash size must refuse a raw XFlash write");
        assert!(
            error.to_string().contains("get_storage_info"),
            "error must say how to get a known size: {error}"
        );
        // Con el opt-in explícito: pasa.
        assert!(xf_check_write_bounds(0x1000, 0x1000, None, true).is_ok());
    }

    #[test]
    fn xf_bounds_enforce_known_total_and_never_truncate() {
        assert!(xf_check_write_bounds(0x1000, 0x1000, Some(0x10000), false).is_ok());
        assert!(xf_check_write_bounds(0xF000, 0x1000, Some(0x10000), false).is_ok());
        assert!(xf_check_write_bounds(0xF000, 0x1001, Some(0x10000), false).is_err());
        assert!(xf_check_write_bounds(u64::MAX, 2, Some(u64::MAX), false).is_err());
    }

    #[test]
    fn sla_signature_must_be_exactly_256_bytes() {
        // La respuesta SLA es el cifrado RSA-OAEP del reto
        // con una clave de 2048 bits: 256 bytes exactos.
        assert!(validate_sla_signature(&[0x01; SLA_SIGNATURE_LEN]).is_ok());
        assert!(validate_sla_signature(&[0x01; 255]).is_err());
        assert!(validate_sla_signature(&[0x01; 257]).is_err());
        assert!(validate_sla_signature(&[]).is_err());
        let error = validate_sla_signature(&[0x01; 100])
            .expect_err("100 bytes must fail");
        assert!(
            error.to_string().contains("256"),
            "error must say the expected length: {error}"
        );
    }

    #[test]
    fn sla_signature_rejects_the_all_zero_dummy() {
        // El dummy de 256 ceros de mtkclient está prohibido:
        // nunca debe enviarse como autenticación.
        let error = validate_sla_signature(&[0u8; SLA_SIGNATURE_LEN])
            .expect_err("all-zero dummy must fail");
        assert!(
            error.to_string().contains("all zeros"),
            "error must name the dummy: {error}"
        );
        // Un solo byte distinto ya no es el dummy (la DA
        // decidirá si la firma vale; aquí solo se valida
        // la forma).
        let mut signature = [0u8; SLA_SIGNATURE_LEN];
        signature[0] = 1;
        assert!(validate_sla_signature(&signature).is_ok());
    }

    #[test]
    fn sla_challenge_is_bytes_4_to_20_of_dev_fw_info() {
        // mtkclient handle_sla: data = res[4:4 + 0x10].
        let mut info = vec![0xAA, 0xBB, 0xCC, 0xDD];
        info.extend_from_slice(&[0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17]);
        info.extend_from_slice(&[0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E, 0x1F]);
        info.push(0xEE);
        let challenge =
            sla_challenge_from_dev_fw_info(&info).expect("20+ bytes carry the challenge");
        assert_eq!(
            challenge,
            [
                0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C,
                0x1D, 0x1E, 0x1F
            ]
        );
        // Con menos de 20 bytes no hay reto: error claro,
        // nunca un reto inventado o recortado.
        assert!(sla_challenge_from_dev_fw_info(&info[..19]).is_err());
        assert!(sla_challenge_from_dev_fw_info(&[]).is_err());
    }
}
