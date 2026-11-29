// mtk/da — Protocolo del Download Agent (DA) de MediaTek, con Rust y nusb 0.2.9
//
// Qué hace:
// - Parser del fichero DA (0x6C de cabecera + entradas por SoC con
//   regiones DA1/DA2): cierra el TODO del parser que quedó en
//   mtk/mod.rs. Con él se elige la región del hw_code que toca y
//   se sacan sus bytes, su dirección de carga y su sig_len.
// - DaSession: protocolo Legacy (V3, "himalaya") del DA una vez
//   arranca: sync 0xC0, info de la DA, registros, y lectura /
//   escritura / borrado de flash eMMC (READ_CMD, SDMMC_WRITE_DATA,
//   FORMAT_CMD). Es la capa que va encima de BromSession.
// - XFlashSession: protocolo XFlash (V5, "raphael"): cabecera de 12
//   bytes con magic 0xFEEEEEEF, comandos u32 LE, DeviceCtrl y
//   lectura / escritura / borrado con parámetros <IIQQ.
// - XmlSession: protocolo XML (V6, "chimaera"): misma cabecera,
//   comandos en XML (<da><command>CMD:...), START/END, subida y
//   bajada de ficheros, progress report.
//
// Flujo completo que hay que seguir (el DA es por SoC y va firmado
// por el OEM: este módulo no lo suministra, solo habla con un DA
// que ya está subido):
//   1. open_mtk_brom(appearance) -> handshake() -> chip_info().
//   2. parse_da_file(&da_file) -> find_entry(hw_code) -> la región
//      DA1 (región 1, ver DaEntry::da1_index) con region_bytes().
//   3. session.send_da(da1_address, da1_bytes, sig_len) ->
//      session.jump_da(da1_address).
//   4. let channel = session.into_channel();
//   5. Según el tipo de DA (da_file_kind):
//      - Legacy: DaSession::start(channel) -> sync 0xC0 + info.
//        send_setup(hw_code, brom_ver, bl_ver, flash_type) con la
//        tabla por SoC, expect_soc_ok(), y la DA2 se carga con
//        boot_to_da2() (brom_send de mtkclient, no un cmd_boot_to:
//        el boot_to legacy de mtkclient es un stub vacío).
//        Si el setup devuelve errorcode 0xBC3, la DA pide
//        configuración DRAM: send_setup_with_dram() con el blob
//        EMI del preloader (extract_emi en mtk/da/emi.rs).
//        Las operaciones de flash son de la DA2.
//      - XFlash: XFlashSession::start(channel) (la DA1 ya escucha;
//        sin sync) -> setup_da1(emi) -> boot_to_da2(da2, address)
//        (BootTo 0x010008 verificado en mtkclient y Penumbra).
//      - XML: XmlSession::start(channel); la DA manda CMD:START
//        cuando está lista (wait_start()).
//
// Fuentes (verificadas antes de escribir):
// - bkerler/mtkclient (dalegacy_param.py, dalegacy_lib.py,
//   xflash_param.py, xflash_lib.py, xml_cmd.py, xml_lib.py) a
//   través de DeepWiki y de trazas reales; los ficheros XFlash
//   y XML se releyeron directos del repositorio (master) para
//   esta revisión: xflash_param.py (IDs), xflash_lib.py
//   (xsend/send_param/status/ack, cmd_read_data, cmd_write_data,
//   writeflash, formatflash, boot_to, send_emi, setup_env,
//   setup_hw_init), xmlflash/xml_lib.py (xsend/xread, ack,
//   send_command, get_command_result, upload, download_raw,
//   boot_to, setup_env, setup_hw_init, setup_host_info) y
//   xmlflash/xml_cmd.py (plantillas XML).
// - Penumbra (shomykohai/penumbra, main): core/src/da/xflash/
//   cmd.rs (IDs), protocol.rs (upload_stage1, boot_to,
//   download_data_with, upload_data, progress_report,
//   handle_sla), flash.rs (read_flash, write_flash,
//   erase_flash), structs.rs (EnvParams, FlashOpParams) y
//   core/src/da/xml/cmd.rs (create_cmd y comandos) y
//   protocol.rs (send_cmd, lifetime_ack, process_upload_data,
//   process_download_data, process_progress_report, boot_to,
//   upload_stage1). Penumbra es AGPLv3: los valores y las
//   secuencias se usan como hechos (también presentes en
//   mtkclient), sin copiar su código. Cuando las dos fuentes
//   discrepan, manda mtkclient (véase cada caso en su comentario).
// - UltronTool docs/PROTOCOL.md §12: legacy READ_CMD (0xD6, host
//   id 0x0C, storage 0x02, BE addr/len, paquetes de 1 MiB con
//   checksum BE u16 y ACK por paquete), SDMMC_WRITE_DATA (0x62),
//   FORMAT_CMD (0xD4), USB_CHECK_STATUS (0x72), FINISH (0xD9),
//   SDMMC_SWITCH_PART (0x60).
// - penumbra.itssho.my (XFlash DA Protocol, XML DA Protocol,
//   Download Agent): cabecera de 12 bytes, DeviceCtrl 0x010009,
//   progress 0x40040004/0x40040005, error codes por severidad y
//   dominio, flujo CMD:START/END, CMD:DOWNLOAD-FILE y
//   CMD:UPLOAD-FILE, estructura del fichero DA (cabecera 0x6C,
//   entradas 0xD8/0xDC, regiones de 0x20 bytes).
// - mt6572-mainline/da-boot (DeepWiki): DA1Setup espera 0xC0,
//   Write32 (0x7B) manda dirección y dato y espera ACK 0x5A.
// - blog.r0rt1z2.com "Exploiting MediaTek's Download Agent":
//   regiones (0 loader, 1 DA1, 2 DA2), DA1 carga la DA2 con
//   CMD_BOOT_TO, codenames himalaya/raphael/chimaera.
// - mtkclient PR #97 y xflash_lib.py ack(): en XFlash, la DA con
//   dacode 0x6781 espera el ACK como UN solo paquete de 16 bytes
//   (cabecera + 0u32); las demás (0x6771, 0x6750, 0x6762, 0x6785,
//   0x6761) lo esperan como DOS escrituras (cabecera y datos por
//   separado). send_ack() distingue por dacode (véase set_dacode),
//   con single_write_ack como vía de escape manual.
//
// Lo que NO está verificado (huecos honestos, con TODO en el
// código): la fase de info tras el sync YA está completa
// (punto 13 de la §13.6: start() lee y valida nand_info,
// contador + IDs NAND, emmc_info y 4 IDs eMMC, manda el ACK
// 0x5A y lee los 3 bytes; Da1FlashInfo guarda el tipo de
// flash deducido); el SLA
// y el DAA de la DA (las claves las tiene el OEM y no se pueden
// falsificar: ni el dummy de 256 ceros ni la firma están
// implementados).
// La magia del fichero DA ya NO está en esta lista: verificada
// (ítem 5, 81 contenedores DA reales), 0x22668899, bytes
// 99 88 66 22 en 0x64; parser.rs (DA_FILE_MAGIC) ya la usa.
// El checksum BE u16 por paquete de READ_CMD legacy NO se
// verifica, a propósito: verificado contra mtkclient
// (bkerler/mtkclient @ f591dcf, dalegacy_lib.py) que `crc_word`
// (línea 42, suma & 0xFFFF) no se llama en ningún sitio y que
// `readflash` solo registra el checksum (debug "Checksum:
// %04X", líneas 1212 y 1231) sin compararlo con nada. La
// escritura sí manda el checksum aditivo (sdmmc_write_data:
// `chksum = sum(data) & 0xFFFF`, en línea) y ALEJA ya lo
// implementa en write_flash_in.
//
// Verificado en esta revisión (mtkclient + Penumbra + hacc, véase
// "Fuentes"): los IDs de los comandos XFlash, el setup de la
// DA1 XFlash (SetupEnvironment, SetupHwInitParams, EMI,
// SetChecksumLevel), el boot_to de XFlash, la contabilidad de
// status de lectura/escritura/formato, el checksum aditivo de
// 16 bits por chunk de escritura, y el flujo XML (setup,
// subida por tamaño, boot_to). Puntos 7-8 de la §13.6:
// read_flash_info() legacy con sus structs de sondeo
// (dalegacy_lib.py), FlashInfo con límite de escritura, los
// getters de storage XFlash (xflash_lib.py) y GET-HW-INFO XML
// (xml_lib.py), y el módulo core/gpt.rs (UEFI + Penumbra gpt.rs).
// Punto 9 de la §13.6: modo dry-run (core/dry_run.rs):
// DaSession (write_reg32, write_flash, erase), XFlashSession
// (write_data, format, write_partition) y XmlSession
// (write_partition) validan todo y anotan la acción en el
// plan sin mandar nada al equipo; desactivar el dry-run es la
// confirmación explícita para escribir (§13.4).
// Flujo DRAM (mtk/da/emi.rs + DaSession::
// send_setup_with_dram): el errorcode 0xBC3 del setup ejecuta
// el flujo ENABLE_DRAM de mtkclient (dalegacy_lib.py
// set_stage2_config) con el blob EMI extraído del preloader
// (extract_emi, verificado contra daconfig.py m_extract_emi);
// sin EMI devuelve un error claro con el id DRAM.
// Extensión SEJ (mtk/da/sej_ext.rs): sej_aes para XFlash
// (ExtSej 0x0F0007, Penumbra) y XML (CMD:EXT-SEJ, solo HwV4),
// con la verificación de seccfg V4/V3 por XFlash/XML
// (write_seccfg_xflash/xml, write_seccfg_v3_xflash/xml) con
// las mismas defensas que en legacy. Requiere una DA2 con
// extensiones arrancada: esta herramienta no trae el binario
// de la extensión ni parchea DA2. El layout de 12 bytes de
// SejParams y el nombre CMD:EXT-SEJ se deducen de Penumbra y
// NO están verificados en el cable: son lo primero que hay
// que comprobar en la primera prueba con hardware.
// Soporte SEJ para seccfg (mtk/da/sej.rs): el hash HW
// (V2/V3/V4) se verifica y se crea con el motor SEJ/HACC del
// equipo por registros (read_reg32/write_reg32 del DA legacy,
// con `write_reg32_live` para que la verificación corra en vivo
// incluso en dry-run: el motor es volátil, no escribe flash);
// `write_seccfg` lo usa cuando el hash actual es HW. Sin base
// SEJ conocida para el hw_code, o si el motor no responde, se
// rechaza sin escribir.
// SecCfg V3 (mtk/da/seccfg_v3.rs): el otro formato de
// seccfg (cabecera "AND_SECCFG_v", 0x1860 bytes, interior
// cifrado de 0x1830 bytes con attr + enc_len): mismo motor SEJ
// en multi-bloque (`decrypt_multi`/`encrypt_multi`) y mismo
// algoritmo SW del host que V4; `write_seccfg_v3` con las
// mismas defensas que `write_seccfg` (no-op, dry-run, readback
// + restauración). hacc y Penumbra no cubren V3: la única
// fuente es mtkclient (`seccfg.py`, clase `SecCfgV3`).
// Además, el endurecimiento legacy:
// el layout de set_stage2_config por SoC (dalegacy_lib.py) y la
// tabla bmtsettings (mtk_config.py), brom_send para la DA2
// (dalegacy_lib.py), los ACKs de read_reg32 / switch_partition /
// check_status / finish (dalegacy_lib.py), las cabeceras BE u64
// + packetsize de READ_CMD / WRITE_DATA / FORMAT (dalegacy_lib.py),
// el checksum BE u16 aditivo de escritura y el registro (sin
// verificar) del de lectura (dalegacy_lib.py: crc_word y readflash),
// el host byte 0x0B para Windows (dalegacy_lib.py: readflash),
// EMMC_Part_User = 0x08 (dalegacy_lib.py: sdmmc_switch_part),
// el parser DA V3/V4 (daconfig.py y hacc src/da.rs), el ACK XML
// "OK\0\0" de 4 bytes (xml_lib.py: ack/xsend) y el drenaje de logs
// con timeout de 10 ms (Penumbra xml/protocol.rs: flush_usb_logs).
// Cuando las fuentes discrepan, manda mtkclient.
//
// Tiempos: las operaciones de flash son lentas (borrar puede
// tardar minutos): los timeouts por defecto son generosos.
// Compila: `cargo check` y `cargo build` pasan (cargo 1.100.0,
// verificado 2026-11-17); la prueba con un equipo real sigue
// pendiente en Windows.

// mtk::da — Protocolo del Download Agent (DA) de MediaTek.

pub mod assets;
pub mod backup;
pub mod chips;
pub mod emi;
pub mod exploit;
pub mod extensions;
pub mod flash_info;
pub mod legacy;
pub mod parser;
pub mod restore;
pub mod seccfg;
pub mod seccfg_v3;
pub mod sej;
pub mod sej_ext;
pub mod select;
pub mod xflash;
pub mod xml;

pub use self::backup::{
    backup_partition_to_file, backup_partition_to_sparse_file, default_backup_dir,
    erase_backup_plan, load_seccfg_backup, save_seccfg_backup, seccfg_backup_filename,
    sha256_hex, timestamp_now, verify_seccfg_backup_bytes, write_partition_backup_bytes,
    write_partition_backup_sparse_bytes, write_partition_backup_sparse_stream,
    write_partition_backup_stream, BackupError, EraseBackupPlan, LoadedSeccfgBackup,
    PartitionBackupInfo, SeccfgBackupMeta, BACKUP_WHOLE_READ_LIMIT,
};
pub use self::chips::{
    chip_for_brom_hw_code, dacode_for_brom_hw_code, damode_for_brom_hw_code, ChipDa, DaMode,
};
pub use self::emi::{
    dram_match_keys, extract_emi, format_dram_id, reverse_dram_info, DramConfig, DramType,
    EmiBlob, EmiEntry, EmiError, EmiSettings, EMI_EMMC_ID_LEN, EMI_ENTRY_SIZE, EMI_FW_ID_LEN,
};
pub use self::exploit::{get_carbonara_payload, CarbonaraPayload};
pub use self::flash_info::{FlashInfo, FlashKind};
pub use self::legacy::{
    build_stage2_setup, legacy_bmt_settings, Da1FlashInfo, DaBootMode, DaInfo, DaSession,
    LegacyFlashType, LegacyUsbSpeed,
};
pub use self::parser::{
    parse_da_file, DaEntry, DaFile, DaFileHeader, DaRegion, DA_ENTRY_MAGIC, DA_ENTRY_SIZE_LEGACY,
    DA_ENTRY_SIZE_XFLASH, DA_FILE_MAGIC, DA_MAX_REGIONS, DA_MAX_SOC_ENTRIES, DA_REGION_SIZE,
};
pub use self::restore::{
    inspect_backup, restore_partition_backup, BackupFormat, BackupInspection, RestoreReport,
    SparseImageReader, RESTORE_CHUNK_BYTES,
};
pub use self::seccfg::{
    build_seccfg_bytes, build_seccfg_bytes_with_session, build_seccfg_bytes_with_transport,
    parse_seccfg, parse_seccfg_with_session, parse_seccfg_with_transport, read_seccfg,
    restore_seccfg, seccfg_header_hash, verify_hash_with_session, verify_hash_with_transport,
    write_seccfg, Seccfg, SeccfgAlgo, SeccfgError, SeccfgLock, SeccfgLockState,
    SeccfgRestoreReport, SeccfgVerity, SeccfgWriteReport, SECCFG_END_MAGIC, SECCFG_HASH_LEN,
    SECCFG_HEADER_LEN, SECCFG_LOCK_LOCKED, SECCFG_LOCK_UNLOCKED, SECCFG_READ_LEN, SECCFG_SIZE,
    SECCFG_START_MAGIC, SECCFG_VERSION,
};
pub use self::seccfg_v3::{
    build_seccfg_v3_bytes, build_seccfg_v3_bytes_with_session,
    build_seccfg_v3_bytes_with_transport, detect_seccfg_format, parse_seccfg_v3,
    parse_seccfg_v3_with_session, parse_seccfg_v3_with_transport, read_seccfg_v3,
    restore_seccfg_v3, write_seccfg_v3, SecCfgFormat, SeccfgV3, SeccfgV3Attr, SeccfgV3Error,
    SeccfgV3RestoreReport, SeccfgV3Status, SeccfgV3WriteReport,
    SECCFG_V3_ATTR_CUSTOM, SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ATTR_LOCK, SECCFG_V3_ATTR_MP_DEFAULT,
    SECCFG_V3_ATTR_UNLOCK, SECCFG_V3_ATTR_VERIFIED, SECCFG_V3_DATA_LEN, SECCFG_V3_ENC_LEN_LOCKED,
    SECCFG_V3_ENC_LEN_UNLOCKED, SECCFG_V3_END_MAGIC, SECCFG_V3_INFO_HEADER, SECCFG_V3_INFO_PREFIX,
    SECCFG_V3_MAGIC, SECCFG_V3_PADDED_LEN, SECCFG_V3_READ_LEN, SECCFG_V3_SIZE,
    SECCFG_V3_STATUS_COMPLETE, SECCFG_V3_STATUS_INCOMPLETE, SECCFG_V3_VERSION,
};
pub use self::sej::{sej_base_for_hw_code, Sej, SejError, SejVariant};
pub use self::sej_ext::{
    read_seccfg_v3_xflash, read_seccfg_v3_xml, read_seccfg_xflash, read_seccfg_xml,
    write_seccfg_v3_xflash, write_seccfg_v3_xml, write_seccfg_xflash, write_seccfg_xml,
    SejAesTransport, SejExtError, SejKeyId, SejKeySize, SejParams,
};
pub use self::select::{select_da_for_hw_code, DaSelection, KNOWN_DA_ASSETS};
pub use self::xflash::{
    pack_read_write_params, xf_user_area_params, xflash_error_description, XFlashEmmcInfo,
    XFlashNandInfo, XFlashNorInfo, XFlashSession, XFlashUfsInfo,
};
pub use self::xml::XmlSession;
pub use crate::core::dry_run::{DryRun, PlannedAction};

use std::time::Duration;

/// Tiempo para que la DA1 legacy mande su sync 0xC0 al arrancar
/// (la DA1 tarda en inicializar DRAM y USB).
pub const DA_SYNC_TIMEOUT: Duration = Duration::from_secs(10);
/// Tiempo para los 3 bytes de info de la DA tras el sync.
pub const DA_INFO_TIMEOUT: Duration = Duration::from_secs(2);
/// Tiempo por defecto de un comando del DA.
pub const DA_CMD_TIMEOUT: Duration = Duration::from_secs(60);
/// Tiempo por paquete de datos en lectura/escritura de flash.
pub const DA_PACKET_TIMEOUT: Duration = Duration::from_secs(30);
/// Tiempo de un borrado/formateo (puede tardar minutos).
pub const DA_FORMAT_TIMEOUT: Duration = Duration::from_secs(600);

/// Byte de sincronización que manda la DA al arrancar.
pub const DA_SYNC_CHAR: u8 = 0xC0;

/// Tamaño de paquete de los comandos legacy de flash: 1 MiB.
pub const LEGACY_PACKET_SIZE: usize = 0x100000;
