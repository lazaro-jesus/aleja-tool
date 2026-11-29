// DaSession: protocolo Legacy (V3, "himalaya") del DA una vez
// arranca: sync 0xC0, info de la DA, registros, y lectura /
// escritura / borrado de flash eMMC. Es la capa que va encima de
// BromSession.

use std::io::Write;
use std::time::Duration;

use crate::core::bulk_channel::ChannelError;
use crate::mtk::MtkChannel;
use crate::core::dry_run::DryRun;
use crate::core::gpt::{resolve_partition, GptTable};
use crate::core::pmt::{parse_pmt, resolve_pmt_partition, PmtTable};
use crate::mtk::{RSP_ACK, RSP_CONT, RSP_NACK};

use super::emi::{format_dram_id, DramConfig, EmiBlob};
use super::flash_info::{FlashInfo, FlashKind};
use crate::core::partition_names::{PRELOADER_PARTITION_NAME, USERDATA_PARTITION_NAME};
use super::{
    DA_CMD_TIMEOUT, DA_FORMAT_TIMEOUT, DA_INFO_TIMEOUT, DA_PACKET_TIMEOUT, DA_SYNC_CHAR,
    DA_SYNC_TIMEOUT, LEGACY_PACKET_SIZE,
};

// ---------------------------------------------------------------------
// Protocolo Legacy (V3): caracteres de respuesta y comandos.
// ---------------------------------------------------------------------

/// La DA contesta 0xC1 cuando la inicialización del SoC va bien.
pub const DA_SOC_OK: u8 = 0xC1;

/// READ_CMD legacy (eMMC): lee flash.
pub const LEGACY_READ_CMD: u8 = 0xD6;
/// SDMMC_WRITE_DATA legacy: escribe flash.
pub const LEGACY_WRITE_DATA_CMD: u8 = 0x62;
/// FORMAT_CMD legacy: borra / formatea.
pub const LEGACY_FORMAT_CMD: u8 = 0xD4;
/// USB_CHECK_STATUS legacy.
pub const LEGACY_CHECK_STATUS_CMD: u8 = 0x72;
/// FINISH legacy: cierra la sesión del DA.
pub const LEGACY_FINISH_CMD: u8 = 0xD9;
/// SDMMC_SWITCH_PART legacy: elige la partición hardware.
pub const LEGACY_SWITCH_PART_CMD: u8 = 0x60;
/// READ_REG32 legacy: lee un u32 de memoria.
pub const LEGACY_READ_REG32_CMD: u8 = 0x7A;
/// WRITE_REG32 legacy: escribe un u32 en memoria.
pub const LEGACY_WRITE_REG32_CMD: u8 = 0x7B;
/// SDMMC_READ_PMT legacy: lee la Partition Management Table.
pub const LEGACY_READ_PMT_CMD: u8 = 0xA5;
/// GET_FAT_INFO legacy: información del sistema FAT.
pub const LEGACY_GET_FAT_INFO_CMD: u8 = 0xF0;

/// Host id que usa READ_CMD: 0x0B Windows, 0x0C Linux
/// (mtkclient dalegacy_lib.py readflash: "Host:Linux, 0x0B=Windows").
/// Esta herramienta es solo para Windows.
pub const LEGACY_HOST_ID_WINDOWS: u8 = 0x0B;
/// Host id de Linux, solo como referencia (no se usa).
pub const LEGACY_HOST_ID_LINUX: u8 = 0x0C;
/// Storage id de eMMC en los comandos legacy (Ultron §12).
pub const LEGACY_STORAGE_EMMC: u8 = 0x02;
/// Partición hardware por defecto: el área de usuario.
/// Verificado en mtkclient (dalegacy_lib.py sdmmc_switch_part,
/// partición por defecto 0x8, comentario "EMMC_Part_User = 0x8").
pub const LEGACY_PART_USER: u8 = 0x08;

/// Cabecera de un preloader eMMC: los 9 bytes ASCII
/// "EMMC_BOOT" al inicio del fichero (mtkclient
/// Library/partition.py: `data[:9] == b"EMMC_BOOT"`).
pub const PRELOADER_EMMC_BOOT_MAGIC: &[u8; 9] = b"EMMC_BOOT";
/// Cabecera de un preloader UFS: los 8 bytes ASCII
/// "UFS_BOOT" al inicio del fichero (mtkclient
/// Library/partition.py: `data[:8] == b"UFS_BOOT"`).
pub const PRELOADER_UFS_BOOT_MAGIC: &[u8; 8] = b"UFS_BOOT";

/// Tamaño de chunk de brom_send (subida de la DA2): 4 KiB
/// (mtkclient dalegacy_lib.py brom_send, packetsize=0x1000).
pub const LEGACY_DA2_CHUNK_SIZE: usize = 0x1000;
/// Tamaños de los structs de sondeo de read_flash_info
/// (mtkclient dalegacy_lib.py read_flash_info,
/// dalegacy_flash_param.py): NOR 0x1C, NAND 0x11 (+ IDs de
/// dispositivo + NandInfo2 de 9 bytes), eMMC 0x5C, SDC 0x1C,
/// flashconfig 0x26, PassInfo de 10 bytes. Los 4 bytes extra
/// solo se leen para hwcode 0x8127, 0x8163 o 0x8590.
pub const LEGACY_FLASHINFO_NOR_SIZE: usize = 0x1C;
pub const LEGACY_FLASHINFO_NAND_SIZE: usize = 0x11;
pub const LEGACY_FLASHINFO_NAND2_SIZE: usize = 9;
pub const LEGACY_FLASHINFO_EMMC_SIZE: usize = 0x5C;
pub const LEGACY_FLASHINFO_SDC_SIZE: usize = 0x1C;
pub const LEGACY_FLASHINFO_CONFIG_SIZE: usize = 0x26;
pub const LEGACY_FLASHINFO_PASSINFO_SIZE: usize = 10;
/// Máximo de códigos de dispositivo NAND que se aceptan en
/// read_flash_info (mtkclient no pone tope y su comentario
/// ">7H" sugiere 7 en la práctica; 16 deja margen y un
/// contador corrupto no puede colgar la lectura). El mismo
/// tope se aplica a la fase de info de la DA1 (start()): el
/// contador de IDs NAND viene del equipo y sin tope un valor
/// corrupto pediría leer megabytes.
pub const LEGACY_FLASHINFO_MAX_NAND_IDS: u16 = 16;
/// Número de IDs eMMC que manda la DA1 en la fase de info
/// (mtkclient upload_da1: bucle fijo de 4 u32 BE).
pub const LEGACY_DA1_EMMC_ID_COUNT: usize = 4;
/// Valor que mtkclient anota en un comentario junto a la
/// lectura de `nand_info` en upload_da1 ("# 0xBC4"): es un
/// valor OBSERVADO en sus registros, no una constante que
/// mtkclient compruebe (solo lo registra en debug). Aquí se
/// guarda en Da1FlashInfo sin validarlo: fallar por un valor
/// distinto rompería equipos reales que manden otro.
/// El 0xBC4 que sí se comprueba es el `errorval` del flujo
/// DRAM (LEGACY_DRAM_EXPECTED_RETURN), que es otra cosa.
pub const LEGACY_DA1_NAND_INFO_OBSERVED: u32 = 0xBC4;
/// Pausa tras mandar el bloque de setup, antes de leer el
/// errorcode (mtkclient set_stage2_config: time.sleep(0.350)).
pub const DA_SETUP_PAUSE: Duration = Duration::from_millis(350);
/// Pausa tras subir la DA2 con brom_send, antes del ACK final
/// (mtkclient brom_send: time.sleep(0.5)).
pub const DA_BROM_SEND_SETTLE: Duration = Duration::from_millis(500);

/// Campos fijos del bloque de setup legacy (mtkclient
/// set_stage2_config): m_nor_chip BE u16, m_nand_acccon BE u32,
/// force_charge 1 B (0x02 Auto, 0x01 On) y extclock 1 B (0x02
/// EXT_26M).
pub const LEGACY_SETUP_NOR_CHIP: u16 = 0x08;
pub const LEGACY_SETUP_NAND_ACCCON: u32 = 0x7007FFFF;
pub const LEGACY_SETUP_FORCE_CHARGE: u8 = 0x01;
pub const LEGACY_SETUP_EXTCLOCK: u8 = 0x02;
/// Errorcode del setup que pide configuración DRAM: la DA
/// necesita el blob EMI del preloader (mtkclient
/// set_stage2_config: errorcode 0xBC3 -> flujo ENABLE_DRAM).
/// `send_setup()` devuelve un error claro; el flujo completo
/// está en `DaSession::send_setup_with_dram`.
pub const LEGACY_SETUP_ERROR_DRAM_CONFIG: u32 = 0xBC3;
/// Comando ENABLE_DRAM del flujo DRAM (mtkclient
/// dalegacy_param.py: `ENABLE_DRAM = b"\xE8"`).
pub const LEGACY_ENABLE_DRAM_CMD: u8 = 0xE8;
/// Valor que la DA devuelve tras el `draminfo` de 16 bytes
/// cuando acepta seguir con la configuración DRAM
/// (mtkclient set_stage2_config: `errorval` debe ser 0xBC4).
pub const LEGACY_DRAM_EXPECTED_RETURN: u32 = 0xBC4;
/// Palabra que el host manda tras el checksum del EMI para
/// pedir a la DA que aplique la configuración DRAM
/// (mtkclient: `pack(">I", 0x80000001)` "Send DRAM config").
pub const LEGACY_DRAM_CONFIG_MAGIC: u32 = 0x8000_0001;

/// USB_SETUP_PORT legacy (0x70, dalegacy_param.py; el comentario
/// "# 72" de set_usb_cmd en mtkclient es erróneo: 0x72 es
/// USB_CHECK_STATUS).
pub const LEGACY_USB_SETUP_PORT_CMD: u8 = 0x70;
/// Parámetro de USB_SETUP_PORT para pedir alta velocidad.
pub const LEGACY_USB_SPEED_HIGH: u8 = 0x01;

/// Velocidad USB que reporta check_status (0x72): 0 full,
/// 1 high, 2 ultra high (mtkclient check_usb_cmd).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyUsbSpeed {
    FullSpeed,
    HighSpeed,
    UltraHighSpeed,
}

impl LegacyUsbSpeed {
    /// Del byte que manda la DA; None si no es 0, 1 o 2.
    pub fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::FullSpeed),
            1 => Some(Self::HighSpeed),
            2 => Some(Self::UltraHighSpeed),
            _ => None,
        }
    }

    pub fn display(&self) -> &'static str {
        match self {
            Self::FullSpeed => "full-speed",
            Self::HighSpeed => "high-speed",
            Self::UltraHighSpeed => "ultra-high-speed",
        }
    }
}

/// Modo de arranque que se pide al cerrar la sesión: 0 normal,
/// 1 home screen, 2 fastboot. Vale para finish() legacy y para
/// shutdown() XFlash (mtkclient finish(value) y xflash_lib.py
/// ShutDownModes; xml_lib.py tiene además TEST=3 y META=4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaBootMode {
    Normal,
    HomeScreen,
    Fastboot,
}

impl DaBootMode {
    pub fn value(&self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::HomeScreen => 1,
            Self::Fastboot => 2,
        }
    }
}

/// Tipo de flash que se conoce al mandar el setup legacy.
/// mtkclient lo deduce en la fase de info (IDs NAND/eMMC no
/// nulos) antes de set_stage2_config; la tabla bmtsettings
/// depende de él. Unknown usa los valores por defecto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyFlashType {
    Emmc,
    Nand,
    Nor,
    Unknown,
}

/// Lecturas BE/LE con comprobación de límites: None si el
/// offset no cabe en el buffer. Los structs de sondeo se leen
/// con read_exact_timeout (longitud exacta), pero estos
/// helpers no fían nada a eso.
fn be_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_be_bytes(bytes))
}

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn be_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(u64::from_be_bytes(bytes))
}

/// Información que reporta la DA1 al arrancar: versión y BBID.
/// TODO: el layout (major, minor, BBID tras el sync) se infiere
/// del log real de un MT6261 ("DA_INFO : 0xC0 , Ver : 3.2 ,
/// BBID : 0x8E"); si la versión sale rara en un equipo real,
/// aquí es lo primero que hay que revisar.
#[derive(Debug, Clone, Copy)]
pub struct DaInfo {
    pub version_major: u8,
    pub version_minor: u8,
    pub bbid: u8,
}

impl DaInfo {
    pub fn display(&self) -> String {
        format!(
            "DA version {}.{} (BBID 0x{:02x})",
            self.version_major, self.version_minor, self.bbid
        )
    }
}

/// Información de flash que manda la DA1 tras el sync 0xC0,
/// ANTES del ACK del host y de los 3 bytes de info
/// (mtkclient upload_da1, dalegacy_lib.py, en este orden):
///   1. `nand_info` BE u32 (mtkclient lo registra en debug
///      como "NAND_INFO"; su comentario "# 0xBC4" es un valor
///      observado, no una comprobación: aquí se guarda sin
///      validarlo, véase LEGACY_DA1_NAND_INFO_OBSERVED).
///   2. Contador BE u16 de IDs NAND + esos IDs (BE u16 cada
///      uno). mtkclient los lee en un bucle sin tope; aquí el
///      contador se limita a LEGACY_FLASHINFO_MAX_NAND_IDS.
///   3. `emmc_info` BE u32 (mtkclient lo registra en debug
///      como "EMMC_INFO", sin comprobarlo).
///   4. 4 IDs eMMC BE u32 (bucle fijo, LEGACY_DA1_EMMC_ID_COUNT).
/// El tipo de flash se deduce como en mtkclient: NAND si hay
/// al menos un ID NAND distinto de cero, si no eMMC si el
/// primer ID eMMC es distinto de cero, si no NOR. Es la misma
/// heurística que read_flash_info usa después para el tamaño,
/// pero aquí solo decide el TIPO (el tamaño lo da la DA2).
/// No confundir con read_flash_info(): esa es la fase de la
/// DA2 (structs NOR/NAND/eMMC de 0x1C/0x11/0x5C + PassInfo),
/// que se lee DESPUÉS de boot_to_da2; esta es la fase corta
/// de la DA1, que va ANTES del setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Da1FlashInfo {
    /// Palabra BE u32 de info NAND de la DA1 (sin validar).
    pub nand_info: u32,
    /// Códigos de dispositivo NAND (BE u16 cada uno).
    pub nand_ids: Vec<u16>,
    /// Palabra BE u32 de info eMMC de la DA1 (sin validar).
    pub emmc_info: u32,
    /// 4 IDs eMMC BE u32, siempre 4.
    pub emmc_ids: [u32; LEGACY_DA1_EMMC_ID_COUNT],
    /// Tipo de flash deducido (NAND / eMMC / NOR).
    pub flash_type: LegacyFlashType,
}

impl Da1FlashInfo {
    pub fn display(&self) -> String {
        let flash_type = match self.flash_type {
            LegacyFlashType::Emmc => "eMMC",
            LegacyFlashType::Nand => "NAND",
            LegacyFlashType::Nor => "NOR",
            LegacyFlashType::Unknown => "unknown",
        };
        format!(
            "DA1 flash info: {flash_type} (nand_info 0x{:08x}, {} NAND ids, emmc_info 0x{:08x})",
            self.nand_info,
            self.nand_ids.len(),
            self.emmc_info
        )
    }
}

/// Sesión del DA legacy (V3, "himalaya").
/// Se construye sobre el canal bulk que deja BromSession tras
/// jump_da(). Flujo que espera la DA1 (mtkclient upload_da1):
///   1. La DA manda el sync 0xC0, luego la fase corta de info
///      (start() la lee y la VALIDA entera: nand_info BE u32,
///      contador BE u16 + IDs NAND, emmc_info BE u32 y 4 IDs
///      eMMC; véase read_da1_flash_info). Antes start() solo
///      leía 3 bytes tras el sync, con lo que esos 3 bytes
///      eran en realidad los 3 primeros de nand_info y el
///      setup se mandaba con la DA todavía esperando su ACK:
///      el canal quedaba desalineado y cualquier error salía
///      como timeout o como respuesta de otro comando.
///   2. El host manda ACK (0x5A) y la DA contesta los 3 bytes
///      de info (versión mayor, menor y BBID).
///   3. El host manda el bloque de setup de la DA1 con
///      send_setup(hw_code, brom_ver, bl_ver, flash_type): layout
///      por SoC verificado en mtkclient (set_stage2_config).
///      El flash_type puede salir de da1_info (start() ya lo
///      dedujo); pasarlo como Unknown usa los valores por
///      defecto, como antes.
///   4. La DA contesta SOC_OK 0xC1 (expect_soc_ok()).
///   5. La DA2 se carga con boot_to_da2() (brom_send de
///      mtkclient: dirección + tamaño + packetsize 0x1000, chunks
///      de 4 KiB con ACK; el boot_to legacy de mtkclient es un
///      stub vacío).
///   6. Con la DA2 en marcha, valen read_flash / write_flash /
///      erase, read_flash_info y read_pmt, y el resto de
///      comandos legacy.
///
/// Nota: los comandos de flash asumen la DA2 en marcha. Si se
/// llaman contra la DA1, el equipo contestará NACK o se quedará
/// callado y el comando fallará con un timeout claro.
pub struct DaSession {
    channel: MtkChannel,
    /// Info de la DA1 (versión y BBID): la DA la manda tras
    /// el ACK del host a la fase de info (start()). Si start()
    /// tuvo éxito, siempre está presente: la tolerancia vieja
    /// (seguir sin info si los 3 bytes no llegaban) se quitó
    /// porque venía de leer la fase desalineada; con la fase
    /// bien leída, que no lleguen es un error del equipo y se
    /// devuelve como tal en vez de seguir a ciegas.
    pub info: Option<DaInfo>,
    /// Fase corta de info de flash de la DA1 (nand_info, IDs
    /// NAND, emmc_info, IDs eMMC y tipo deducido), leída y
    /// validada por start(). None solo si start() no llegó a
    /// leerla (entonces start() ya devolvió error).
    pub da1_info: Option<Da1FlashInfo>,
    /// Storage legacy que se usa por defecto (eMMC = 0x02).
    pub storage: u8,
    /// Partición hardware por defecto (área de usuario = 0x08).
    pub part: u8,
    /// Tamaño de paquete de los comandos de flash (1 MiB).
    pub packet_size: usize,
    /// Último checksum BE u16 que mandó la DA con un paquete de
    /// lectura (read_flash). Verificado contra mtkclient
    /// (bkerler/mtkclient @ f591dcf, dalegacy_lib.py): `crc_word`
    /// (línea 42, suma aditiva & 0xFFFF) existe pero NO se llama
    /// en ningún sitio, y `readflash` solo registra el checksum
    /// (debug "Checksum: %04X", líneas 1212 y 1231) sin
    /// compararlo con nada. Aquí tampoco se verifica: solo se
    /// guarda para depurar. Verificarlo sería inventar un
    /// comportamiento que la referencia no tiene, y podría
    /// rechazar lecturas válidas si la DA usa otra semilla u
    /// otro algoritmo. La escritura sí manda el checksum
    /// aditivo (véase write_flash_in).
    pub last_read_checksum: Option<u16>,
    /// hw_code del equipo (lo pone el que llama, p. ej. el
    /// ejemplo con el chip_info del BROM): read_flash_info lo
    /// necesita para saber si debe leer los 4 bytes extra de
    /// 0x8127/0x8163/0x8590. Si es None, no se leen: en esos
    /// tres hwcode el PassInfo se leería desfasado y el ACK lo
    /// rechazaría (fallo seguro, no corrupción silenciosa).
    pub hw_code: Option<u16>,
    /// Información del flash, si read_flash_info() ya se
    /// llamó con éxito (o set_flash_info() la puso a mano para
    /// pruebas). write_flash_in y erase la usan como límite:
    /// ninguna escritura puede pasar del tamaño conocido.
    pub flash_info: Option<FlashInfo>,
    /// Guardia de dry-run (§13.6 punto 9): si está activada,
    /// write_reg32 / write_flash / erase validan todo y anotan
    /// la acción en el plan, sin mandar nada al equipo.
    dry_run: DryRun,
    /// Opt-in explícito para escrituras/borrados por dirección
    /// cruda sin tamaño de flash conocido (ver
    /// check_write_bounds): false por defecto; solo lo pone a
    /// true quien llama a conciencia (set_allow_unbounded).
    /// Las vías por nombre de partición no lo necesitan: la
    /// partición ya limita la operación.
    allow_unbounded: bool,
}

/// Tabla BMT del setup legacy: (bmtflag, bmtpartsize) por hw_code
/// y tipo de flash. Traducción directa de mtkclient
/// (mtk_config.py bmtsettings): se respeta el orden de sus
/// if/elif, porque varias ramas se solapan (0x8127 está en dos
/// listas; 0x6571 en tres). bmtblockcount no se manda en el
/// bloque de setup, así que no se devuelve.
pub fn legacy_bmt_settings(hw_code: u16, flash_type: LegacyFlashType) -> (u8, u32) {
    let emmc = flash_type == LegacyFlashType::Emmc;
    let nand = flash_type == LegacyFlashType::Nand;
    if matches!(hw_code, 0x6592 | 0x8127 | 0x6571) && emmc {
        (1, 0x1500000)
    } else if matches!(
        hw_code,
        0x6570
            | 0x8167
            | 0x6580
            | 0x6735
            | 0x6753
            | 0x6755
            | 0x6752
            | 0x6595
            | 0x6795
            | 0x6767
            | 0x6797
            | 0x8163
            | 0x8127
    ) {
        (1, 0)
    } else if hw_code == 0x6571 && nand {
        (0, 0xE00000)
    } else if hw_code == 0x6571 && emmc {
        // Inalcanzable en mtkclient: la primera rama ya caza
        // 0x6571 + eMMC. Se deja por fidelidad a la tabla.
        (1, 0x1500000)
    } else if hw_code == 0x6575 && nand {
        (0, 0)
    } else if hw_code == 0x6575 && emmc {
        (1, 0x1500000)
    } else if hw_code == 0x6582 && emmc {
        (2, 0x1500000)
    } else if hw_code == 0x6572 && nand {
        (0, 0x1500000)
    } else if hw_code == 0x6572 && emmc {
        (0, 0xA8)
    } else if matches!(hw_code, 0x6577 | 0x6583 | 0x6589) && nand {
        (0, 0xA00000)
    } else {
        (1, 0)
    }
}

/// Construye el bloque de setup de la DA1 legacy (mtkclient
/// set_stage2_config, dalegacy_lib.py), sin mandarlo: bromver
/// 1 B, blver 1 B, m_nor_chip BE u16 0x08, m_nor_chip_select 1 B
/// 0x00, m_nand_acccon BE u32 0x7007FFFF, bmtflag 1 B,
/// bmtpartsize BE u32, force_charge 1 B 0x01, resetkeys 1 B
/// (0x01, 0 para hwcode 0x6583), extclock 1 B 0x02 (EXT_26M),
/// msdc_boot_ch 1 B 0, y extras por SoC: 0x6592 is_gpt_solution
/// BE u32 0; 0x6580/0x8163/0x8127 slc_percent BE u32 0x1 + blob
/// de 20 bytes (0x46 0x46, ceros, 0xFF en el índice 16);
/// 0x6583/0x6589 forcedram BE u32 (0/1); 0x6582 newcombo BE u32 1.
/// 0x8127 lleva además un u32 0 extra antes de slc_percent, tal
/// cual en mtkclient (dentro de esta misma rama); el elif skipdl
/// separado de mtkclient no se alcanza y no se manda aparte.
pub fn build_stage2_setup(
    hw_code: u16,
    brom_ver: u8,
    bl_ver: u8,
    flash_type: LegacyFlashType,
) -> Vec<u8> {
    let (bmtflag, bmtpartsize) = legacy_bmt_settings(hw_code, flash_type);
    let mut setup = Vec::with_capacity(48);
    setup.push(brom_ver);
    setup.push(bl_ver);
    setup.extend_from_slice(&LEGACY_SETUP_NOR_CHIP.to_be_bytes());
    setup.push(0x00);
    setup.extend_from_slice(&LEGACY_SETUP_NAND_ACCCON.to_be_bytes());
    setup.push(bmtflag);
    setup.extend_from_slice(&bmtpartsize.to_be_bytes());
    setup.push(LEGACY_SETUP_FORCE_CHARGE);
    setup.push(if hw_code == 0x6583 { 0 } else { 1 });
    setup.push(LEGACY_SETUP_EXTCLOCK);
    setup.push(0);
    if hw_code == 0x6592 {
        setup.extend_from_slice(&0u32.to_be_bytes());
    } else if matches!(hw_code, 0x6580 | 0x8163 | 0x8127) {
        if hw_code == 0x8127 {
            setup.extend_from_slice(&0u32.to_be_bytes());
        }
        setup.extend_from_slice(&0x1u32.to_be_bytes());
        // Blob de 20 bytes tal cual en mtkclient (dalegacy_lib.py):
        // 0x46 0x46 ("FF" en ASCII), 14 ceros, 0xFF, 3 ceros.
        setup.extend_from_slice(&[
            0x46, 0x46, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0xFF, 0x00, 0x00, 0x00,
        ]);
    } else if matches!(hw_code, 0x6583 | 0x6589) {
        let forcedram: u32 = if hw_code == 0x6583 { 0 } else { 1 };
        setup.extend_from_slice(&forcedram.to_be_bytes());
    } else if hw_code == 0x6582 {
        setup.extend_from_slice(&1u32.to_be_bytes());
    }
    setup
}

/// Cómo se aplica el límite de tamaño conocido a una
/// escritura o borrado (punto 7, endurecido): las vías por
/// dirección cruda no escriben sin límite conocido; las vías
/// por nombre de partición ya vienen limitadas por la
/// partición que resuelven.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoundsMode {
    /// Dirección cruda: sin tamaño total conocido se RECHAZA
    /// (salvo opt-in explícito con set_allow_unbounded).
    Strict,
    /// Resuelto por GPT/PMT: si el tamaño total se conoce se
    /// exige que el rango quepa en él; si no se conoce, la
    /// partición misma es el límite y la operación sigue.
    PartitionResolved,
}

/// Límite de escritura/borrado contra un tamaño total
/// conocido (función pura, para poder probarla sin sesión):
/// solo se aplica al área de usuario (part 0x08); boot1/
/// boot2/rpmb tienen su propio espacio de direcciones y su
/// tamaño no está en FlashInfo. El final del rango se calcula
/// con aritmética comprobada y se RECHAZA si pasa del total,
/// nunca se trunca en silencio. Con total None (tamaño
/// desconocido) y sin opt-in, también se rechaza: escribir
/// por dirección cruda sin saber dónde acaba el flash es
/// escribir a ciegas.
fn check_bounds_against_total(
    part: u8,
    address: u64,
    length: u64,
    total: Option<u64>,
    allow_unbounded: bool,
) -> Result<(), ChannelError> {
    if part != LEGACY_PART_USER {
        return Ok(());
    }
    let Some(total) = total else {
        if allow_unbounded {
            return Ok(());
        }
        return Err(ChannelError::Protocol(
            "write/erase address has no known flash size: call read_flash_info() first (or opt in explicitly with set_allow_unbounded(true))".to_string(),
        ));
    };
    let end = address.checked_add(length).ok_or_else(|| {
        ChannelError::Protocol("write address + length overflows".to_string())
    })?;
    if end > total {
        return Err(ChannelError::Protocol(format!(
            "write of {length} bytes at 0x{address:08x} exceeds known flash size {total} bytes (ends at {end})"
        )));
    }
    Ok(())
}

/// Resuelve el rango (dirección u64, tamaño u64) de una
/// partición por nombre para borrarla: GPT primero y, si no
/// hay GPT o el nombre no está en ella, PMT. Función pura
/// (sin sesión) para poder probarla sin hardware; los métodos
/// erase_partition* la usan con el total conocido de la
/// sesión. Se rechaza: nombre no encontrado en ninguna tabla
/// (el error dice en qué tablas se buscó), tamaño 0 y rango
/// que pasa del total conocido del flash. Dirección y tamaño
/// van en u64: el cable de FORMAT_CMD los lleva en BE u64, así
/// que una partición mayor de 4 GiB (p. ej. userdata de 64 GB)
/// se resuelve sin techo.
fn resolve_erase_range(
    name: &str,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    flash_total: Option<u64>,
) -> Result<(u64, u64), ChannelError> {
    let (offset, size) = if let Some(table) = gpt {
        match resolve_partition(name, table) {
            Ok(found) => found,
            Err(_) => match pmt {
                Some(table) => resolve_pmt_partition(name, table).map_err(|_| {
                    ChannelError::Protocol(format!(
                        "partition {name} not found in the GPT table or the PMT table"
                    ))
                })?,
                None => {
                    return Err(ChannelError::Protocol(format!(
                        "partition {name} not found in the GPT table"
                    )))
                }
            },
        }
    } else if let Some(table) = pmt {
        resolve_pmt_partition(name, table).map_err(|_| {
            ChannelError::Protocol(format!(
                "partition {name} not found in the PMT table"
            ))
        })?
    } else {
        return Err(ChannelError::Protocol(
            "erase_partition_any needs a GPT table, a PMT table, or both".to_string(),
        ));
    };
    if size == 0 {
        return Err(ChannelError::Protocol(format!(
            "partition {name} has size 0: nothing to erase"
        )));
    }
    if let Some(total) = flash_total {
        let end = offset.checked_add(size).ok_or_else(|| {
            ChannelError::Protocol(format!(
                "partition {name} offset + size overflows"
            ))
        })?;
        if end > total {
            return Err(ChannelError::Protocol(format!(
                "partition {name} (0x{offset:x} + 0x{size:x}) exceeds known flash size {total} bytes (ends at {end})"
            )));
        }
    }
    Ok((offset, size))
}

/// Comprueba la cabecera del preloader antes de escribir la
/// partición "preloader" (Antumbra CLI avisa de que escribir
/// el preloader por otro camino es un brick): los datos tienen
/// que empezar por "EMMC_BOOT" (9 bytes) o "UFS_BOOT"
/// (8 bytes), como comprueba mtkclient (partition.py) para
/// decidir que un blob es un preloader. Cualquier otro nombre
/// de partición no se comprueba. Sin cabecera válida no se
/// escribe nada: el error es claro y no se inventa ninguna
/// magia.
fn check_preloader_header(name: &str, data: &[u8]) -> Result<(), ChannelError> {
    if !name.eq_ignore_ascii_case(PRELOADER_PARTITION_NAME) {
        return Ok(());
    }
    if data.starts_with(PRELOADER_EMMC_BOOT_MAGIC)
        || data.starts_with(PRELOADER_UFS_BOOT_MAGIC)
    {
        return Ok(());
    }
    Err(ChannelError::Protocol(
        "refusing to write partition \"preloader\": data does not start with the EMMC_BOOT (9 bytes) or UFS_BOOT (8 bytes) header (mtkclient partition.py); writing a preloader by the wrong path bricks the device".to_string(),
    ))
}

/// CID del eMMC (Legacy_EmmcInfo, 2×u64 BE @68, 16 bytes).
/// None si el bloque es más corto o todo ceros (sin eMMC).
fn emmc_cid(emmc: &[u8]) -> Option<[u8; 16]> {
    let bytes = emmc.get(68..84)?;
    if bytes.iter().all(|b| *b == 0) {
        return None;
    }
    let mut cid = [0u8; 16];
    cid.copy_from_slice(bytes);
    Some(cid)
}

impl DaSession {
    /// Sincroniza con la DA1: lee el sync 0xC0, la fase corta
    /// de info de flash (read_da1_flash_info), manda el ACK
    /// del host y lee los 3 bytes de info (versión mayor,
    /// menor, BBID). Cada lectura es de longitud exacta con
    /// timeout: un timeout, un contador de IDs NAND imposible
    /// o una longitud inesperada devuelven un error claro y
    /// la sesión no se construye (nunca se sigue con el canal
    /// desalineado). Es el flujo de mtkclient upload_da1
    /// (dalegacy_lib.py), sin el `read_flash_info` de structs
    /// grandes: ese es de la DA2 y va tras boot_to_da2.
    pub fn start(channel: MtkChannel) -> Result<Self, ChannelError> {
        let mut session = Self {
            channel,
            info: None,
            da1_info: None,
            storage: LEGACY_STORAGE_EMMC,
            part: LEGACY_PART_USER,
            packet_size: LEGACY_PACKET_SIZE,
            last_read_checksum: None,
            hw_code: None,
            flash_info: None,
            dry_run: DryRun::new(),
            allow_unbounded: false,
        };
        // Paso 1: la DA manda 0xC0 al arrancar (verificado en
        // da-boot DA1Setup y en el log del MT6261).
        let sync = session.channel.read_exact_timeout(1, DA_SYNC_TIMEOUT)?;
        if sync[0] != DA_SYNC_CHAR {
            return Err(ChannelError::Protocol(format!(
                "DA sync mismatch: expected 0x{:02x}, got 0x{:02x}",
                DA_SYNC_CHAR, sync[0]
            )));
        }
        // Paso 2: fase corta de info de flash de la DA1
        // (nand_info, IDs NAND, emmc_info, 4 IDs eMMC). Antes
        // este paso no existía: start() leía aquí los 3 bytes
        // de info, que eran en realidad los 3 primeros bytes
        // de nand_info, y el setup se mandaba con la DA aún
        // esperando su ACK.
        let da1 = session.read_da1_flash_info()?;
        session.da1_info = Some(da1);
        // Paso 3: el host confirma la fase de info con ACK y
        // la DA manda los 3 bytes de info. mtkclient los lee
        // de uno en uno y los registra como "ACK"; aquí se
        // leen juntos y se interpretan como versión + BBID
        // (log del MT6261: "DA_INFO : 0xC0 , Ver : 3.2 ,
        // BBID : 0x8E"). Si no llegan en DA_INFO_TIMEOUT, es
        // un error: con la fase ya alineada, una DA que no
        // contesta aquí no va a aceptar el setup después.
        session.channel.write(&[RSP_ACK])?;
        let bytes = session.channel.read_exact_timeout(3, DA_INFO_TIMEOUT)?;
        session.info = Some(DaInfo {
            version_major: bytes[0],
            version_minor: bytes[1],
            bbid: bytes[2],
        });
        Ok(session)
    }

    /// Lee y valida la fase corta de info de flash de la DA1
    /// (mtkclient upload_da1, dalegacy_lib.py), en orden:
    /// nand_info BE u32, contador BE u16 de IDs NAND + esos
    /// IDs (BE u16), emmc_info BE u32 y 4 IDs eMMC BE u32.
    /// Cada lectura pide la longitud exacta con
    /// DA_INFO_TIMEOUT: un timeout o una lectura corta es un
    /// error del canal (read_exact_timeout) y se devuelve tal
    /// cual, con el contexto de qué campo falló.
    ///
    /// Validación y divergencias frente a mtkclient:
    /// - El contador de IDs NAND se limita a
    ///   LEGACY_FLASHINFO_MAX_NAND_IDS (16): mtkclient lo lee
    ///   en un bucle sin tope, así que un contador corrupto
    ///   (p. ej. 0xFFFF) le pediría leer 128 KiB y colgaría
    ///   la fase; aquí es un error claro.
    /// - `nand_info` y `emmc_info` NO se comprueban contra un
    ///   valor fijo: mtkclient solo los registra en debug
    ///   (su "# 0xBC4" es un valor observado en un registro,
    ///   no una constante del protocolo). Se guardan tal cual
    ///   en Da1FlashInfo para depurar.
    /// - El tipo de flash se deduce como en mtkclient: NAND
    ///   si el PRIMER ID NAND es distinto de cero (mtkclient
    ///   mira solo `nandids[0]`), si no eMMC si el primer ID
    ///   eMMC es distinto de cero, si no NOR. (En la DA1 no hay
    ///   IDs que valgan cero en los dos lados a la vez salvo en
    ///   equipos sin flash detectable; entonces el tipo es NOR,
    ///   como en mtkclient.)
    ///
    /// Las DA1 IoT (MT2523 y familia) usan OTRO handshake
    /// (mtkclient mt2523_handshake + read_flash_info_iot, con
    /// tamaños distintos): esta fase no vale para ellas y
    /// fallará con un timeout o un contador imposible, no con
    /// una lectura silenciosamente desalineada.
    pub fn read_da1_flash_info(&mut self) -> Result<Da1FlashInfo, ChannelError> {
        // nand_info BE u32 (mtkclient: "NAND_INFO").
        let nand_info = self.read_be_u32_info("DA1 nand_info")?;
        // Contador BE u16 de IDs NAND.
        let count_bytes = self
            .channel
            .read_exact_timeout(2, DA_INFO_TIMEOUT)
            .map_err(|e| ChannelError::Protocol(format!("DA1 NAND id count read failed: {e}")))?;
        let nand_id_count = u16::from_be_bytes([count_bytes[0], count_bytes[1]]);
        if nand_id_count > LEGACY_FLASHINFO_MAX_NAND_IDS {
            return Err(ChannelError::Protocol(format!(
                "DA1 NAND id count {nand_id_count} exceeds the limit of {LEGACY_FLASHINFO_MAX_NAND_IDS}"
            )));
        }
        // IDs NAND (BE u16 cada uno, en una sola lectura).
        let nand_ids = if nand_id_count == 0 {
            Vec::new()
        } else {
            let id_bytes = self
                .channel
                .read_exact_timeout(2 * usize::from(nand_id_count), DA_INFO_TIMEOUT)
                .map_err(|e| ChannelError::Protocol(format!("DA1 NAND ids read failed: {e}")))?;
            let mut ids = Vec::with_capacity(usize::from(nand_id_count));
            for pair in id_bytes.chunks_exact(2) {
                ids.push(u16::from_be_bytes([pair[0], pair[1]]));
            }
            ids
        };
        // emmc_info BE u32 (mtkclient: "EMMC_INFO").
        let emmc_info = self.read_be_u32_info("DA1 emmc_info")?;
        // 4 IDs eMMC BE u32 (bucle fijo en mtkclient).
        let emmc_bytes = self
            .channel
            .read_exact_timeout(4 * LEGACY_DA1_EMMC_ID_COUNT, DA_INFO_TIMEOUT)
            .map_err(|e| ChannelError::Protocol(format!("DA1 eMMC ids read failed: {e}")))?;
        let mut emmc_ids = [0u32; LEGACY_DA1_EMMC_ID_COUNT];
        for (index, quad) in emmc_bytes.chunks_exact(4).enumerate() {
            emmc_ids[index] = u32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]);
        }
        // Tipo de flash, como en mtkclient upload_da1: NAND
        // si el PRIMER ID NAND es distinto de cero (mtkclient
        // mira solo nandids[0], no cualquiera), si no eMMC si
        // el primer ID eMMC es distinto de cero, si no NOR.
        let flash_type = if !nand_ids.is_empty() && nand_ids[0] != 0 {
            LegacyFlashType::Nand
        } else if emmc_ids[0] != 0 {
            LegacyFlashType::Emmc
        } else {
            LegacyFlashType::Nor
        };
        Ok(Da1FlashInfo {
            nand_info,
            nand_ids,
            emmc_info,
            emmc_ids,
            flash_type,
        })
    }

    /// Lee un BE u32 de la fase de info de la DA1 con
    /// DA_INFO_TIMEOUT, con el nombre del campo en el error
    /// para saber qué lectura falló (nand_info o emmc_info).
    fn read_be_u32_info(&mut self, field: &'static str) -> Result<u32, ChannelError> {
        let bytes = self
            .channel
            .read_exact_timeout(4, DA_INFO_TIMEOUT)
            .map_err(|e| ChannelError::Protocol(format!("{field} read failed: {e}")))?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Devuelve el canal bulk, para seguir con otra sesión.
    pub fn into_channel(self) -> MtkChannel {
        self.channel
    }

    /// Cambia el storage y la partición hardware por defecto.
    pub fn set_storage(&mut self, storage: u8, part: u8) {
        self.storage = storage;
        self.part = part;
    }

    /// Cambia el tamaño de paquete de los comandos de flash.
    pub fn set_packet_size(&mut self, size: usize) {
        self.packet_size = size;
    }

    /// Fija la información del flash a mano (para pruebas sin
    /// DA2, o cuando el que llama ya la conoce por otro medio).
    /// read_flash_info() hace lo mismo desde el equipo.
    pub fn set_flash_info(&mut self, info: FlashInfo) {
        self.flash_info = Some(info);
    }

    /// Tamaño total conocido del flash (área de usuario), si
    /// read_flash_info() o set_flash_info() ya lo dejaron.
    /// None = sin límite conocido: las escrituras/borrados por
    /// dirección cruda se rechazan (ver check_write_bounds).
    fn flash_total(&self) -> Option<u64> {
        self.flash_info
            .as_ref()
            .and_then(|info| info.total_size_bytes)
    }

    /// Opt-in explícito para escrituras/borrados por dirección
    /// cruda sin tamaño de flash conocido. Por defecto false:
    /// sin read_flash_info() (o set_flash_info) no se escribe
    /// ni se borra por dirección cruda. Solo lo pone a true
    /// quien llama a conciencia y asume el riesgo; la GUI y
    /// la consola no lo activan nunca. Las vías por nombre de
    /// partición no lo necesitan (la partición ya limita).
    pub fn set_allow_unbounded(&mut self, allow: bool) {
        self.allow_unbounded = allow;
    }

    /// Activa o desactiva el dry-run (§13.6 punto 9): con el
    /// dry-run activo, write_reg32 / write_flash / erase
    /// validan todo y anotan la acción en el plan, sin mandar
    /// nada al equipo. Desactivarlo es la confirmación
    /// explícita del que llama para escribir de verdad (§13.4).
    pub fn set_dry_run(&mut self, enabled: bool) {
        self.dry_run.set_enabled(enabled);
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

    /// Lee un byte de respuesta y exige que sea ACK (0x5A).
    /// Un NACK (0xA5) es un error claro del equipo.
    fn expect_ack(&mut self) -> Result<(), ChannelError> {
        let byte = self.channel.read_exact_timeout(1, DA_CMD_TIMEOUT)?;
        match byte[0] {
            RSP_ACK => Ok(()),
            RSP_NACK => Err(ChannelError::Protocol("device NACK (0xa5)".to_string())),
            other => Err(ChannelError::Protocol(format!(
                "expected ACK (0x5a), got 0x{other:02x}"
            ))),
        }
    }

    /// Lee un byte de respuesta y exige que sea CONT (0x69).
    fn expect_cont(&mut self) -> Result<(), ChannelError> {
        let byte = self.channel.read_exact_timeout(1, DA_PACKET_TIMEOUT)?;
        match byte[0] {
            RSP_CONT => Ok(()),
            RSP_NACK => Err(ChannelError::Protocol("device NACK (0xa5)".to_string())),
            other => Err(ChannelError::Protocol(format!(
                "expected CONT (0x69), got 0x{other:02x}"
            ))),
        }
    }

    /// Manda el bloque de setup de la DA1 legacy y valida la
    /// respuesta (mtkclient set_stage2_config): tras el bloque,
    /// pausa de 350 ms y lectura de 4 bytes BE errorcode (0 = ok).
    /// Para hwcode 0x6592 con errorcode 0, la DA manda además 5
    /// u32 que se leen y descartan. Si errorcode es 0xBC3, la DA
    /// pide configuración DRAM (blob EMI del preloader, comando
    /// ENABLE_DRAM 0xE8): no implementado, se devuelve un error
    /// claro en vez de seguir a ciegas. Tras el setup, la DA
    /// debería contestar SOC_OK 0xC1 (véase expect_soc_ok()).
    /// brom_ver es la versión del BROM (BromSession::brom_version)
    /// y bl_ver la del bootloader; flash_type es el tipo de flash
    /// (de la fase de info; Unknown usa los valores por defecto).
    /// Manda el bloque de setup y devuelve el errorcode BE u32
    /// que contesta la DA (0 = OK). Es el principio común de
    /// `send_setup` y `send_setup_with_dram`.
    fn send_setup_errorcode(
        &mut self,
        hw_code: u16,
        brom_ver: u8,
        bl_ver: u8,
        flash_type: LegacyFlashType,
    ) -> Result<u32, ChannelError> {
        let setup = build_stage2_setup(hw_code, brom_ver, bl_ver, flash_type);
        self.channel.write(&setup)?;
        std::thread::sleep(DA_SETUP_PAUSE);
        let error_bytes = self.channel.read_exact_timeout(4, DA_CMD_TIMEOUT)?;
        let errorcode = u32::from_be_bytes([
            error_bytes[0],
            error_bytes[1],
            error_bytes[2],
            error_bytes[3],
        ]);
        if errorcode == 0 && hw_code == 0x6592 {
            // 5 u32 extra que la DA manda tras el errorcode 0
            // (mtkclient set_stage2_config).
            let _extra = self.channel.read_exact_timeout(20, DA_CMD_TIMEOUT)?;
        }
        Ok(errorcode)
    }

    pub fn send_setup(
        &mut self,
        hw_code: u16,
        brom_ver: u8,
        bl_ver: u8,
        flash_type: LegacyFlashType,
    ) -> Result<(), ChannelError> {
        let errorcode = self.send_setup_errorcode(hw_code, brom_ver, bl_ver, flash_type)?;
        if errorcode == 0 {
            return Ok(());
        }
        if errorcode == LEGACY_SETUP_ERROR_DRAM_CONFIG {
            return Err(ChannelError::Protocol(
                "legacy setup needs DRAM config (errorcode 0xBC3): provide a preloader EMI blob (EmiBlob from extract_emi) and use send_setup_with_dram"
                    .to_string(),
            ));
        }
        Err(ChannelError::Protocol(format!(
            "legacy setup rejected: errorcode 0x{errorcode:08x}"
        )))
    }

    /// Como `send_setup`, pero si la DA pide configuración
    /// DRAM (errorcode 0xBC3) ejecuta el flujo ENABLE_DRAM de
    /// mtkclient `set_stage2_config` (dalegacy_lib.py) con el
    /// blob EMI dado. Devuelve `Ok(None)` si no hizo falta
    /// DRAM, `Ok(Some(DramConfig))` con lo que devolvió la DA
    /// tras aceptar el EMI, o un error claro.
    ///
    /// Flujo 0xBC3, en orden: 4 bytes extra (se descartan),
    /// 16 bytes de `draminfo` (identidad del equipo), 4 bytes
    /// que deben ser 0xBC4, contador BE u16 de IDs NAND + esos
    /// IDs (se descartan), ENABLE_DRAM (0xE8) + `emiver` BE u32
    /// (0xFFFFFFFF si es 0) + ACK de la DA (un NACK es "EMI
    /// Config not accepted"), envío del EMI según `emiver`,
    /// checksum BE u16 (solo se guarda), ACK del host, palabra
    /// 0x80000001, `M_EXT_RAM_RET` (debe ser 0), `M_EXT_RAM_TYPE`
    /// (1 B), `M_EXT_RAM_CHIP_SELECT` (1 B) y `M_EXT_RAM_SIZE`
    /// (BE u64). Con `emiver` 0x0D se leen además 5 u32 que se
    /// descartan.
    ///
    /// Envío del EMI por versión (mtkclient):
    ///   - 0x0F..=0x15: se lee `dramlength` BE u32, el host
    ///     manda ACK y (salvo hwcode 0x8127) la longitud del
    ///     EMI BE u32; el EMI se manda entero.
    ///   - 0x0A/0x0B: se leen 16 bytes de info y `dramlength`
    ///     BE u32, el host manda ACK; el EMI se manda entero.
    ///   - 0x0C/0x0D: se lee `dramlength` BE u32, el host manda
    ///     ACK; el EMI se recorta a `dramlength` y sus 4
    ///     primeros bytes se sustituyen por BE u32 0x100.
    ///   - 0x00: se lee `dramlength` BE u32, el host manda ACK;
    ///     el EMI se recorta a `dramlength` y se manda
    ///     `dramlength` BE u32.
    ///   - otra versión: error "Unknown emi version".
    ///
    /// El rango 0x0F..=0x15 es el mismo de mtkclient
    /// (dalegacy_lib.py, `emiver in [0xF, ..., 0x15]`): un
    /// `emiver` 35 (0x23) también lo rechaza la referencia, así
    /// que no se extiende la tabla sin una fuente que diga qué
    /// flujo sigue esa versión. El MT6765 usa XFlash, no
    /// legacy, así que queda fuera de alcance aquí.
    /// Sin `emi` (None) el flujo se para tras leer el
    /// `draminfo` y devuelve un error con el id DRAM (el mismo
    /// hex que registra mtkclient), para que el que llama
    /// busque el preloader que corresponde. mtkclient busca
    /// solo en su carpeta `Loader/Preloader` el fichero que
    /// contenga los primeros 9 bytes del `draminfo` (tal cual
    /// o invertidos por u32); esta herramienta no tiene esa
    /// carpeta, así que el EMI se pasa ya extraído
    /// (`extract_emi` en `mtk::da::emi`, y
    /// `dram_match_keys` para buscar el preloader a mano).
    ///
    /// Divergencias defensivas frente a mtkclient: el contador
    /// de IDs NAND se limita a LEGACY_FLASHINFO_MAX_NAND_IDS
    /// (mtkclient no pone tope); un byte de respuesta distinto
    /// de ACK tras ENABLE_DRAM es error (mtkclient lo ignora
    /// en silencio y sigue sin configurar la DRAM); un
    /// `dramlength` que no cabe en el EMI es error en vez de
    /// mandar un blob recortado a ciegas.
    pub fn send_setup_with_dram(
        &mut self,
        hw_code: u16,
        brom_ver: u8,
        bl_ver: u8,
        flash_type: LegacyFlashType,
        emi: Option<&EmiBlob>,
    ) -> Result<Option<DramConfig>, ChannelError> {
        let errorcode = self.send_setup_errorcode(hw_code, brom_ver, bl_ver, flash_type)?;
        if errorcode == 0 {
            return Ok(None);
        }
        if errorcode != LEGACY_SETUP_ERROR_DRAM_CONFIG {
            return Err(ChannelError::Protocol(format!(
                "legacy setup rejected: errorcode 0x{errorcode:08x}"
            )));
        }
        // La DA pide configuración DRAM: 4 bytes extra que
        // mtkclient añade al buffer y no usa.
        let _extra = self.channel.read_exact_timeout(4, DA_CMD_TIMEOUT)?;
        let dram_info = self.channel.read_exact_timeout(16, DA_CMD_TIMEOUT)?;
        let dram_info: [u8; 16] = [
            dram_info[0],
            dram_info[1],
            dram_info[2],
            dram_info[3],
            dram_info[4],
            dram_info[5],
            dram_info[6],
            dram_info[7],
            dram_info[8],
            dram_info[9],
            dram_info[10],
            dram_info[11],
            dram_info[12],
            dram_info[13],
            dram_info[14],
            dram_info[15],
        ];
        let Some(emi) = emi else {
            return Err(ChannelError::Protocol(format!(
                "legacy setup needs DRAM config (errorcode 0xBC3) for DRAM id {}: provide a preloader EMI blob (EmiBlob from extract_emi) to send_setup_with_dram",
                format_dram_id(&dram_info)
            )));
        };
        let return_bytes = self.channel.read_exact_timeout(4, DA_CMD_TIMEOUT)?;
        let return_value = u32::from_be_bytes([
            return_bytes[0],
            return_bytes[1],
            return_bytes[2],
            return_bytes[3],
        ]);
        if return_value != LEGACY_DRAM_EXPECTED_RETURN {
            return Err(ChannelError::Protocol(format!(
                "DRAM config rejected: expected return 0x{LEGACY_DRAM_EXPECTED_RETURN:04x}, got 0x{return_value:08x}"
            )));
        }
        let count_bytes = self.channel.read_exact_timeout(2, DA_CMD_TIMEOUT)?;
        let nand_id_count = u16::from_be_bytes([count_bytes[0], count_bytes[1]]);
        if nand_id_count > LEGACY_FLASHINFO_MAX_NAND_IDS {
            return Err(ChannelError::Protocol(format!(
                "DRAM NAND id count {nand_id_count} exceeds the limit of {LEGACY_FLASHINFO_MAX_NAND_IDS}"
            )));
        }
        // Los IDs NAND solo se registran en mtkclient; aquí se
        // leen y se descartan.
        let _nand_ids = self
            .channel
            .read_exact_timeout(2 * usize::from(nand_id_count), DA_CMD_TIMEOUT)?;
        self.channel.write(&[LEGACY_ENABLE_DRAM_CMD])?;
        let emiver = if emi.version == 0 {
            0xFFFF_FFFF
        } else {
            emi.version
        };
        self.channel.write(&emiver.to_be_bytes())?;
        self.expect_ack()?;
        // Envío del EMI según la versión (ver la doc de arriba).
        let mut prefixed = Vec::new();
        let emi_bytes: &[u8] = match emi.version {
            0x0F..=0x15 => {
                let _dramlength = self.read_be_u32()?;
                self.channel.write(&[RSP_ACK])?;
                if hw_code != 0x8127 {
                    if emi.data.len() > u32::MAX as usize {
                        return Err(ChannelError::Protocol(format!(
                            "EMI blob too large: {} bytes",
                            emi.data.len()
                        )));
                    }
                    self.channel.write(&(emi.data.len() as u32).to_be_bytes())?;
                }
                &emi.data
            }
            0x0A | 0x0B => {
                let _info = self.channel.read_exact_timeout(16, DA_CMD_TIMEOUT)?;
                let _dramlength = self.read_be_u32()?;
                self.channel.write(&[RSP_ACK])?;
                &emi.data
            }
            0x0C | 0x0D => {
                let dramlength = self.read_be_u32()?;
                self.channel.write(&[RSP_ACK])?;
                let dramlength = usize::try_from(dramlength).map_err(|_| {
                    ChannelError::Protocol(format!("DRAM length {dramlength} out of range"))
                })?;
                if dramlength < 4 || dramlength > emi.data.len() {
                    return Err(ChannelError::Protocol(format!(
                        "DRAM length {dramlength} does not fit the EMI blob of {} bytes",
                        emi.data.len()
                    )));
                }
                prefixed.extend_from_slice(&0x100u32.to_be_bytes());
                prefixed.extend_from_slice(&emi.data[4..dramlength]);
                &prefixed
            }
            0x00 => {
                let dramlength = self.read_be_u32()?;
                self.channel.write(&[RSP_ACK])?;
                let dramlength = usize::try_from(dramlength).map_err(|_| {
                    ChannelError::Protocol(format!("DRAM length {dramlength} out of range"))
                })?;
                if dramlength > emi.data.len() {
                    return Err(ChannelError::Protocol(format!(
                        "DRAM length {dramlength} does not fit the EMI blob of {} bytes",
                        emi.data.len()
                    )));
                }
                self.channel.write(&(dramlength as u32).to_be_bytes())?;
                &emi.data[..dramlength]
            }
            other => {
                return Err(ChannelError::Protocol(format!(
                    "unknown EMI version: 0x{other:x}"
                )));
            }
        };
        if emi_bytes.is_empty() {
            return Err(ChannelError::Protocol("EMI blob is empty".to_string()));
        }
        self.channel.write(emi_bytes)?;
        let checksum_bytes = self.channel.read_exact_timeout(2, DA_CMD_TIMEOUT)?;
        let checksum = u16::from_be_bytes([checksum_bytes[0], checksum_bytes[1]]);
        self.channel.write(&[RSP_ACK])?;
        self.channel
            .write(&LEGACY_DRAM_CONFIG_MAGIC.to_be_bytes())?;
        let ret = self.read_be_u32()?;
        if ret != 0 {
            return Err(ChannelError::Protocol(format!(
                "DRAM config failed: M_EXT_RAM_RET = 0x{ret:08x}"
            )));
        }
        let ram_type = self.channel.read_exact_timeout(1, DA_CMD_TIMEOUT)?[0];
        let chip_select = self.channel.read_exact_timeout(1, DA_CMD_TIMEOUT)?[0];
        let size_bytes = self.channel.read_exact_timeout(8, DA_CMD_TIMEOUT)?;
        let size = u64::from_be_bytes([
            size_bytes[0],
            size_bytes[1],
            size_bytes[2],
            size_bytes[3],
            size_bytes[4],
            size_bytes[5],
            size_bytes[6],
            size_bytes[7],
        ]);
        if emi.version == 0x0D {
            // 5 u32 extra que la DA manda con emiver 0x0D
            // (mtkclient los lee y los descarta).
            let _extra = self.channel.read_exact_timeout(20, DA_CMD_TIMEOUT)?;
        }
        Ok(Some(DramConfig {
            checksum,
            ret,
            ram_type,
            chip_select,
            size,
        }))
    }

    /// Lee un BE u32 de respuesta de la DA.
    fn read_be_u32(&mut self) -> Result<u32, ChannelError> {
        let bytes = self.channel.read_exact_timeout(4, DA_CMD_TIMEOUT)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Espera el SOC_OK 0xC1 que la DA manda cuando el setup
    /// del host ha ido bien (log del MT6261: "SOC_VERIFY : 0xC1").
    pub fn expect_soc_ok(&mut self) -> Result<(), ChannelError> {
        let byte = self.channel.read_exact_timeout(1, DA_CMD_TIMEOUT)?;
        if byte[0] == DA_SOC_OK {
            Ok(())
        } else {
            Err(ChannelError::Protocol(format!(
                "expected SOC_OK (0xc1), got 0x{:02x}",
                byte[0]
            )))
        }
    }

    /// Carga la DA2 desde la DA1 con brom_send (mtkclient
    /// dalegacy_lib.py): dirección BE u32, tamaño BE u32,
    /// packetsize BE u32 (0x1000), ACK, chunks de 4 KiB con ACK
    /// cada uno, pausa de 0,5 s, ACK del host y ACK final. El
    /// boot_to legacy de mtkclient es un stub vacío (pass): la
    /// DA2 NO se carga con ningún cmd_boot_to. La dirección de
    /// carga se queda en u32 a propósito: es una dirección DRAM
    /// (el cable la manda BE u32), no una dirección de flash;
    /// el ensanchado a u64 solo cubre la API de flash
    /// (read/write/erase y particiones).
    pub fn boot_to_da2(&mut self, da2: &[u8], address: u32) -> Result<(), ChannelError> {
        if da2.is_empty() {
            return Err(ChannelError::Protocol("empty DA2".to_string()));
        }
        if da2.len() > u32::MAX as usize {
            return Err(ChannelError::Protocol(format!(
                "DA2 too large: {} bytes",
                da2.len()
            )));
        }
        self.channel.write(&address.to_be_bytes())?;
        self.channel.write(&(da2.len() as u32).to_be_bytes())?;
        self.channel
            .write(&(LEGACY_DA2_CHUNK_SIZE as u32).to_be_bytes())?;
        self.expect_ack()?;
        for chunk in da2.chunks(LEGACY_DA2_CHUNK_SIZE) {
            self.channel.write(chunk)?;
            self.expect_ack()?;
        }
        std::thread::sleep(DA_BROM_SEND_SETTLE);
        self.channel.write(&[RSP_ACK])?;
        self.expect_ack()
    }

    /// Lee un u32 de una dirección de memoria (READ_REG32 0x7A).
    /// Flujo verificado en mtkclient (dalegacy_lib.py read_reg32):
    /// opcode, dirección BE u32, valor BE u32 y LUEGO 1 byte ACK.
    /// El ACK final antes quedaba en el canal y corrompía la
    /// siguiente lectura.
    pub fn read_reg32(&mut self, address: u32) -> Result<u32, ChannelError> {
        self.channel.write(&[LEGACY_READ_REG32_CMD])?;
        self.channel.write(&address.to_be_bytes())?;
        let value = self.channel.read_exact_timeout(4, DA_CMD_TIMEOUT)?;
        let value = u32::from_be_bytes([value[0], value[1], value[2], value[3]]);
        self.expect_ack()?;
        Ok(value)
    }

    /// Escribe un u32 en una dirección de memoria (WRITE_REG32
    /// 0x7B): opcode, dirección BE, dato BE, y se espera el
    /// ACK 0x5A (flujo verificado en da-boot). En dry-run solo
    /// se anota la acción, sin mandar nada al equipo.
    pub fn write_reg32(&mut self, address: u32, value: u32) -> Result<(), ChannelError> {
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "legacy write_reg32",
                format!("0x{address:08x} = 0x{value:08x}"),
                4,
            );
            return Ok(());
        }
        self.write_reg32_live(address, value)
    }

    /// Escribe un u32 en una dirección de memoria (WRITE_REG32
    /// 0x7B) SIN pasar por la guarda de dry-run: manda el
    /// comando siempre y espera el ACK 0x5A.
    ///
    /// Solo para registros VOLÁTILES del motor de cripto
    /// (SEJ/HACC, `mtk::da::sej`): programar el motor,
    /// correr una operación y limpiarlo con terminate() no
    /// deja ningún estado persistente ni toca la flash, y la
    /// verificación HW tiene que correr en vivo incluso en
    /// dry-run para que el plan se valide de verdad. NO usar
    /// para nada que pueda persistir o alterar flash: para
    /// eso está `write_reg32`, con su guarda.
    pub fn write_reg32_live(&mut self, address: u32, value: u32) -> Result<(), ChannelError> {
        self.channel.write(&[LEGACY_WRITE_REG32_CMD])?;
        self.channel.write(&address.to_be_bytes())?;
        self.channel.write(&value.to_be_bytes())?;
        self.expect_ack()
    }

    /// Elige la partición hardware (SDMMC_SWITCH_PART 0x60).
    /// Flujo verificado en mtkclient (dalegacy_lib.py
    /// sdmmc_switch_part): opcode, ACK, byte de partición, ACK
    /// (dos ACKs: el primero ANTES de mandar el byte).
    pub fn switch_partition(&mut self, part: u8) -> Result<(), ChannelError> {
        self.channel.write(&[LEGACY_SWITCH_PART_CMD])?;
        self.expect_ack()?;
        self.channel.write(&[part])?;
        self.expect_ack()
    }

    /// Lee flash eMMC (READ_CMD 0xD6) en el storage y la
    /// partición por defecto de la sesión. Dirección y longitud
    /// en u64: el cable ya las lleva en BE u64 (mtkclient
    /// readflash: `pack(">Q", addr)` y `pack(">Q", length)`),
    /// así que no hay techo de protocolo en 4 GiB. El resultado
    /// entero vive en RAM: para particiones grandes, usar
    /// read_flash_to_writer.
    pub fn read_flash(&mut self, address: u64, length: u64) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::with_capacity(usize::try_from(length).map_err(|_| {
            ChannelError::Protocol(format!(
                "legacy read length {length} does not fit in usize"
            ))
        })?);
        self.read_flash_to_writer(address, length, self.storage, self.part, &mut out)?;
        Ok(out)
    }

    /// Lee flash eMMC (READ_CMD 0xD6) con storage y partición
    /// explícitos. La dirección es un byte offset dentro de la
    /// partición hardware, en u64: el cable lleva dirección y
    /// longitud en BE u64, así que una sola operación puede
    /// cubrir flash mayor de 4 GiB. El resultado entero vive en
    /// RAM: para volcar sin cargarlo todo, read_flash_to_writer.
    pub fn read_flash_in(
        &mut self,
        address: u64,
        length: u64,
        storage: u8,
        part: u8,
    ) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::with_capacity(usize::try_from(length).map_err(|_| {
            ChannelError::Protocol(format!(
                "legacy read length {length} does not fit in usize"
            ))
        })?);
        self.read_flash_to_writer(address, length, storage, part, &mut out)?;
        Ok(out)
    }

    /// Lee flash eMMC (READ_CMD 0xD6) volcando los datos en el
    /// writer que se pase (para particiones grandes sin cargar
    /// todo en RAM). Flujo verificado en mtkclient (dalegacy_lib.py
    /// readflash): opcode, host byte 0x0B (Windows), storage,
    /// dirección BE u64, longitud BE u64, packetsize BE u32 y
    /// ACK DESPUÉS de toda la cabecera; luego paquetes de hasta
    /// 1 MiB, cada uno con su checksum BE u16, y el host manda
    /// ACK por paquete. El checksum solo se REGISTRA (se guarda
    /// en last_read_checksum): mtkclient lo lee y lo anota en
    /// debug, no lo verifica (`crc_word`, suma & 0xFFFF, existe
    /// en dalegacy_lib.py:42 pero no se llama en ningún sitio;
    /// verificado en bkerler/mtkclient @ f591dcf), así que aquí
    /// tampoco se verifica: verificarlo sería inventar un
    /// comportamiento que la referencia no tiene. Techo de
    /// protocolo: ninguno en dirección/longitud (BE u64); el
    /// packetsize sí es BE u32 (se comprueba) y el comando
    /// NAND_READPAGE (0xDF) de mtkclient usa BE u32, pero esta
    /// vía legacy solo implementa el READ_CMD eMMC (0xD6).
    pub fn read_flash_to_writer(
        &mut self,
        address: u64,
        length: u64,
        storage: u8,
        part: u8,
        writer: &mut dyn Write,
    ) -> Result<u64, ChannelError> {
        // La partición hardware se elige con su propio comando
        // (0x60); solo se cambia si no es la que ya está activa.
        if part != self.part {
            self.switch_partition(part)?;
            self.part = part;
        }
        self.channel.write(&[LEGACY_READ_CMD])?;
        // Cabecera completa antes del ACK: host, storage,
        // dirección BE u64, longitud BE u64, packetsize BE u32.
        let mut params = Vec::with_capacity(18);
        params.push(LEGACY_HOST_ID_WINDOWS);
        params.push(storage);
        params.extend_from_slice(&address.to_be_bytes());
        params.extend_from_slice(&length.to_be_bytes());
        // El packetsize es BE u32 en el cable: conversión
        // comprobada, como en la escritura (antes era un `as`
        // silencioso).
        let packet_size = u32::try_from(self.packet_size).map_err(|_| {
            ChannelError::Protocol(format!(
                "legacy packet size {} does not fit in u32",
                self.packet_size
            ))
        })?;
        params.extend_from_slice(&packet_size.to_be_bytes());
        self.channel.write(&params)?;
        // ACK tras la cabecera; si no llega, se manda NACK y se
        // intenta leer el status de 4 bytes (mtkclient readflash).
        if let Err(error) = self.expect_ack() {
            let _ = self.channel.write(&[RSP_NACK]);
            if let Ok(status) = self.channel.read_exact_timeout(4, DA_CMD_TIMEOUT) {
                let status = u32::from_le_bytes([status[0], status[1], status[2], status[3]]);
                return Err(ChannelError::Protocol(format!(
                    "legacy READ_CMD rejected ({error}), device status 0x{status:08x}"
                )));
            }
            return Err(error);
        }
        let mut remaining = usize::try_from(length).map_err(|_| {
            ChannelError::Protocol(format!(
                "legacy read length {length} does not fit in usize"
            ))
        })?;
        let mut total: u64 = 0;
        while remaining > 0 {
            let chunk = remaining.min(self.packet_size);
            // Datos + checksum BE u16 del paquete.
            let packet = self
                .channel
                .read_exact_timeout(chunk + 2, DA_PACKET_TIMEOUT)?;
            let (data, checksum) = packet.split_at(chunk);
            let received = u16::from_be_bytes([checksum[0], checksum[1]]);
            // Solo se registra, no se verifica (mtkclient
            // readflash: debug "Checksum: %04X").
            self.last_read_checksum = Some(received);
            writer
                .write_all(data)
                .map_err(|e| ChannelError::Protocol(format!("write failed: {e}")))?;
            total += chunk as u64;
            remaining -= chunk;
            // ACK por paquete: el host confirma el chunk.
            self.channel.write(&[RSP_ACK])?;
        }
        Ok(total)
    }

    /// Escribe flash eMMC (SDMMC_WRITE_DATA 0x62) en el storage
    /// y la partición por defecto de la sesión. Dirección en
    /// u64: el cable la lleva en BE u64 (mtkclient
    /// sdmmc_write_data: `pack(">Q", addr)` y `pack(">Q",
    /// length)`), sin techo de protocolo en 4 GiB.
    pub fn write_flash(&mut self, address: u64, data: &[u8]) -> Result<(), ChannelError> {
        self.write_flash_in(address, data, self.storage, self.part)
    }

    /// Escribe flash eMMC (SDMMC_WRITE_DATA 0x62) con storage y
    /// partición explícitos. Flujo verificado en mtkclient
    /// (dalegacy_lib.py sdmmc_write_data): opcode, storage, part,
    /// dirección BE u64, longitud BE u64, packetsize BE u32
    /// (0x100000) y ACK DESPUÉS de toda la cabecera; por paquete
    /// de hasta 1 MiB: el host manda ACK, luego los datos y el
    /// checksum BE u16 (suma aditiva & 0xFFFF, crc_word), y el
    /// equipo contesta CONT. Sin ACK final tras el bucle. La
    /// longitud se rellena a múltiplo de 512. Tras escribir, se
    /// lee de vuelta lo escrito y se compara (readback): si
    /// difiere, la escritura se da por fallida.
    pub fn write_flash_in(
        &mut self,
        address: u64,
        data: &[u8],
        storage: u8,
        part: u8,
    ) -> Result<(), ChannelError> {
        self.write_flash_in_checked(address, data, storage, part, BoundsMode::Strict)
    }

    /// Como write_flash_in, pero con el modo de límites que se
    /// pase: las vías por nombre de partición usan
    /// PartitionResolved (la partición ya limita la operación
    /// y sin tamaño total conocido no se puede exigir más);
    /// las vías por dirección cruda usan Strict.
    fn write_flash_in_checked(
        &mut self,
        address: u64,
        data: &[u8],
        storage: u8,
        part: u8,
        bounds: BoundsMode,
    ) -> Result<(), ChannelError> {
        if data.is_empty() {
            return Err(ChannelError::Protocol("empty write".to_string()));
        }
        // Longitud rellenada a múltiplo de 512.
        let padded_len = data.len().div_ceil(512) * 512;
        // Límite de tamaño conocido (punto 7): se comprueba
        // antes de mandar nada al equipo.
        match bounds {
            BoundsMode::Strict => self.check_write_bounds(part, address, padded_len as u64)?,
            BoundsMode::PartitionResolved => {
                self.check_partition_bounds(part, address, padded_len as u64)?
            }
        }
        // Dry-run (punto 9): la validación ya pasó (tamaño,
        // límites); se anota lo que se habría escrito y se
        // vuelve sin mandar nada al equipo (tampoco el
        // readback: leer de vuelta también es tráfico USB).
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "legacy write_flash",
                format!("0x{address:08x} (storage 0x{storage:02x}, part 0x{part:02x})"),
                padded_len as u64,
            );
            return Ok(());
        }
        self.channel.write(&[LEGACY_WRITE_DATA_CMD])?;
        let mut params = Vec::with_capacity(18);
        params.push(storage);
        params.push(part);
        params.extend_from_slice(&address.to_be_bytes());
        params.extend_from_slice(&(padded_len as u64).to_be_bytes());
        // La cabecera anuncia el mismo tamaño de paquete que el
        // bucle manda por chunk (self.packet_size): antes
        // anunciaba siempre LEGACY_PACKET_SIZE (1 MiB) y el
        // bucle usaba self.packet_size, que hoy siempre es
        // 1 MiB pero nada lo garantiza si set_packet_size cambia.
        let packet_size = u32::try_from(self.packet_size).map_err(|_| {
            ChannelError::Protocol(format!(
                "legacy packet size {} does not fit in u32",
                self.packet_size
            ))
        })?;
        params.extend_from_slice(&packet_size.to_be_bytes());
        self.channel.write(&params)?;
        // ACK tras la cabecera completa.
        self.expect_ack()?;
        let mut offset = 0usize;
        while offset < padded_len {
            let chunk_len = (padded_len - offset).min(self.packet_size);
            // El host avisa de que está listo para el paquete.
            self.channel.write(&[RSP_ACK])?;
            // Datos del chunk (con ceros de relleno al final).
            let mut chunk = vec![0u8; chunk_len];
            let from_data = data.len().saturating_sub(offset).min(chunk_len);
            if from_data > 0 {
                chunk[..from_data].copy_from_slice(&data[offset..offset + from_data]);
            }
            self.channel.write(&chunk)?;
            // Checksum BE u16: suma aditiva de los bytes del chunk
            // (mtkclient sdmmc_write_data: `chksum = sum(data) &
            // 0xFFFF`, en línea; `crc_word` es la misma suma con
            // semilla, pero no se llama en ningún sitio).
            let checksum = chunk.iter().fold(0u32, |acc, &b| acc + b as u32) & 0xFFFF;
            self.channel.write(&(checksum as u16).to_be_bytes())?;
            // El equipo confirma el paquete con CONT.
            self.expect_cont()?;
            offset += chunk_len;
        }
        // Sin ACK final tras el bucle (mtkclient sdmmc_write_data).
        // Readback: leer de vuelta lo escrito y comparar, para no
        // dar por buena una escritura a medias.
        let back = self.read_flash_in(address, data.len() as u64, storage, part)?;
        if back.as_slice() != data {
            return Err(ChannelError::Protocol(format!(
                "legacy write verification failed: readback of {} bytes at 0x{address:08x} differs from written data",
                data.len()
            )));
        }
        Ok(())
    }

    /// Borra / formatea un rango de flash (FORMAT_CMD 0xD4).
    /// Llama a erase_with_progress sin callback. Dirección y
    /// tamaño en u64: el cable los lleva en BE u64 (mtkclient
    /// formatflash: `pack(">Q", addr)` y `pack(">Q", length)`),
    /// sin techo de protocolo en 4 GiB.
    pub fn erase(&mut self, address: u64, size: u64) -> Result<(), ChannelError> {
        self.erase_with_progress(address, size, &mut |_| {})
    }

    /// Borra / formatea un rango de flash (FORMAT_CMD 0xD4) con
    /// informe de progreso. Flujo verificado en mtkclient
    /// (dalegacy_lib.py formatflash): primero check_status
    /// (0x72), luego opcode, storage 0x02, 3 bytes de flags
    /// (0x00 erase, 0x00 validación, 0x00 dirección lógica),
    /// dirección BE u64 y longitud BE u64; bomba de progreso:
    /// ACK, ACK, 4 bytes PROGRESS_INIT, 1 byte de progreso,
    /// mandar ACK; al 100: ACK, ACK. Sin ACK tras la cabecera.
    pub fn erase_with_progress(
        &mut self,
        address: u64,
        size: u64,
        progress: &mut dyn FnMut(u32),
    ) -> Result<(), ChannelError> {
        self.erase_with_progress_checked(address, size, progress, BoundsMode::Strict)
    }

    /// Como erase_with_progress, pero con el modo de límites
    /// que se pase (ver write_flash_in_checked): las vías por
    /// nombre de partición usan PartitionResolved.
    fn erase_with_progress_checked(
        &mut self,
        address: u64,
        size: u64,
        progress: &mut dyn FnMut(u32),
        bounds: BoundsMode,
    ) -> Result<(), ChannelError> {
        // Límite de tamaño conocido (punto 7): se comprueba
        // antes de mandar nada al equipo.
        match bounds {
            BoundsMode::Strict => {
                self.check_write_bounds(self.part, address, size)?
            }
            BoundsMode::PartitionResolved => {
                self.check_partition_bounds(self.part, address, size)?
            }
        }
        // Dry-run (punto 9): la validación ya pasó; se anota
        // lo que se habría borrado y se vuelve sin mandar nada
        // al equipo (ni siquiera el check_status previo).
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "legacy erase",
                format!("0x{address:08x} (part 0x{:02x})", self.part),
                size,
            );
            return Ok(());
        }
        // mtkclient formatflash llama antes a check_usb_cmd.
        let _speed = self.check_status()?;
        self.channel.write(&[LEGACY_FORMAT_CMD])?;
        let mut params = Vec::with_capacity(19);
        params.push(self.storage);
        params.push(0x00);
        params.push(0x00);
        params.push(0x00);
        params.extend_from_slice(&address.to_be_bytes());
        params.extend_from_slice(&size.to_be_bytes());
        self.channel.write(&params)?;
        // Pump de progreso: ACK, ACK, PROGRESS_INIT (4 B),
        // porcentaje (1 B), ACK del host; al 100, ACK y ACK.
        loop {
            self.expect_ack()?;
            self.expect_ack()?;
            let _init = self.channel.read_exact_timeout(4, DA_FORMAT_TIMEOUT)?;
            let pct_byte = self.channel.read_exact_timeout(1, DA_FORMAT_TIMEOUT)?;
            let pct = pct_byte[0] as u32;
            self.channel.write(&[RSP_ACK])?;
            if pct == 100 {
                self.expect_ack()?;
                self.expect_ack()?;
                progress(100);
                return Ok(());
            }
            if pct > 100 {
                return Err(ChannelError::Protocol(format!(
                    "unexpected FORMAT_CMD progress value: {pct}"
                )));
            }
            progress(pct);
        }
    }

    /// Pregunta el estado del DA (USB_CHECK_STATUS 0x72) y
    /// devuelve la velocidad USB: 0 full, 1 high, 2 ultra high
    /// (mtkclient check_usb_cmd: ACK y luego 1 byte de velocidad;
    /// si es > 0, mtkclient activa el modo rápido). El byte antes
    /// se descartaba y quedaba en el canal.
    pub fn check_status(&mut self) -> Result<LegacyUsbSpeed, ChannelError> {
        self.channel.write(&[LEGACY_CHECK_STATUS_CMD])?;
        self.expect_ack()?;
        let speed = self.channel.read_exact_timeout(1, DA_CMD_TIMEOUT)?;
        LegacyUsbSpeed::from_byte(speed[0]).ok_or_else(|| {
            ChannelError::Protocol(format!("unexpected USB speed byte: 0x{:02x}", speed[0]))
        })
    }

    /// Pide alta velocidad USB (USB_SETUP_PORT 0x70 + 0x01,
    /// mtkclient set_usb_cmd): tras esto el equipo re-enumera y
    /// hay que reconectar. Es el par de check_status(): si
    /// reporta FullSpeed, aquí se pide el cambio.
    pub fn set_usb_high_speed(&mut self) -> Result<(), ChannelError> {
        self.channel.write(&[LEGACY_USB_SETUP_PORT_CMD])?;
        self.channel.write(&[LEGACY_USB_SPEED_HIGH])?;
        self.expect_ack()
    }

    /// Aplica el cambio de velocidad serie del DA pedido para
    /// este canal (ver SerialChannel::apply_requested_da_baud):
    /// Some(460800) si la DA contestó al sync a esa velocidad,
    /// None si no se pidió o el transporte no es serie. Solo
    /// tiene sentido tras start(): el D2 es un comando del DA,
    /// no del BROM. Un intento fallido deja el puerto a 115200
    /// y devuelve el error; quien llama lo informa y sigue a
    /// 115200. Par serie de set_usb_high_speed(): el cambio de
    /// velocidad por USB es otro comando (0x70) y va por otro
    /// camino; este solo actúa en serie.
    pub fn apply_requested_da_baud(&mut self) -> Result<Option<u32>, ChannelError> {
        self.channel.apply_requested_da_baud()
    }

    /// Cierra la sesión del DA (FINISH 0xD9) con bootmode normal
    /// (0). Véase finish_with_bootmode().
    pub fn finish(&mut self) -> Result<(), ChannelError> {
        self.finish_with_bootmode(DaBootMode::Normal)
    }

    /// Cierra la sesión del DA (FINISH 0xD9, verificado en
    /// mtkclient dalegacy_lib.py finish): ACK, bootmode BE u32
    /// (0 normal, 1 home screen, 2 fastboot) y segundo ACK.
    pub fn finish_with_bootmode(&mut self, bootmode: DaBootMode) -> Result<(), ChannelError> {
        self.channel.write(&[LEGACY_FINISH_CMD])?;
        self.expect_ack()?;
        self.channel.write(&bootmode.value().to_be_bytes())?;
        self.expect_ack()
    }

    /// Lee la información del flash (punto 7 de la §13.6).
    /// Flujo verificado en mtkclient (dalegacy_lib.py
    /// read_flash_info, dalegacy_flash_param.py): es un método
    /// de la DA2, no de la DA1 — hay que llamarlo DESPUÉS de
    /// boot_to_da2 (y del setup), no tras start(). Si se llama
    /// contra la DA1, la primera lectura agota el timeout de
    /// comando (60 s) y devuelve error: no escribe nada y el
    /// canal queda usable para finish().
    /// Orden de lectura: NOR (0x1C), NAND (0x11) + códigos de
    /// dispositivo + NandInfo2 (9 B), eMMC (0x5C), SDC (0x1C),
    /// flashconfig (0x26), 4 bytes extra solo si hw_code es
    /// 0x8127/0x8163/0x8590, y PassInfo (10 B: ack 1 B,
    /// m_download_status BE u32, m_boot_style BE u32, soc_ok
    /// 1 B). Éxito si ack == 0x5A, o si (status & 0xFF) == 0x5A
    /// (entonces se lee y se descarta 1 byte más, como
    /// mtkclient). El tipo de flash se deduce como en
    /// upload_da1: eMMC si ua_size != 0, si no NAND si su
    /// tamaño != 0, si no NOR, si no SDC; la DA1 no mandó el
    /// tipo en start(), así que es una heurística documentada.
    /// Guarda el resultado en flash_info y lo devuelve.
    pub fn read_flash_info(&mut self) -> Result<FlashInfo, ChannelError> {
        // NOR (Legacy_NorInfo, 0x1C): flash_size BE u32 @8.
        let nor = self
            .channel
            .read_exact_timeout(LEGACY_FLASHINFO_NOR_SIZE, DA_CMD_TIMEOUT)?;
        let nor_flash_size = be_u32(&nor, 8).unwrap_or(0) as u64;
        // NAND (0x11): primero como Legacy_NandInfo64
        // (flash_size BE u64 @7, id_count BE u16 @15); si el
        // contador es 0, se reinterpreta como
        // Legacy_NandInfo32 (flash_size BE u32 @7, id_count
        // BE u16 @11). Los códigos de dispositivo (BE u16 ×
        // count) se leen para no desfasar el canal, pero no se
        // guardan en FlashInfo.
        let nand = self
            .channel
            .read_exact_timeout(LEGACY_FLASHINFO_NAND_SIZE, DA_CMD_TIMEOUT)?;
        let mut nand_count = be_u16(&nand, 15).unwrap_or(0);
        let nand_64bit = nand_count != 0;
        let nand_flash_size: u64;
        if nand_64bit {
            nand_flash_size = be_u64(&nand, 7).unwrap_or(0);
        } else {
            nand_flash_size = be_u32(&nand, 7).unwrap_or(0) as u64;
            nand_count = be_u16(&nand, 11).unwrap_or(0);
        }
        if nand_count > LEGACY_FLASHINFO_MAX_NAND_IDS {
            return Err(ChannelError::Protocol(format!(
                "read_flash_info: implausible NAND id count: {nand_count}"
            )));
        }
        let dev_bytes = nand_count as usize * 2;
        // En modo 32 bits, los primeros 4 bytes de los códigos
        // ya vienen en la cola del bloque 0x11 (bytes 13..17).
        let already = if nand_64bit { 0 } else { dev_bytes.min(4) };
        let to_read = dev_bytes - already;
        if to_read > 0 {
            let _dev_codes = self.channel.read_exact_timeout(to_read, DA_CMD_TIMEOUT)?;
        }
        // NandInfo2 (9 B): pagesize u16 @0, sparesize u16 @2,
        // pages_per_block u16 @4, io_interface 1 B @6,
        // addr_cycle 1 B @7, bmt_exist 1 B @8.
        let nand2 = self
            .channel
            .read_exact_timeout(LEGACY_FLASHINFO_NAND2_SIZE, DA_CMD_TIMEOUT)?;
        let nand_page_size = be_u16(&nand2, 0).unwrap_or(0) as u64;
        let nand_pages_per_block = be_u16(&nand2, 4).unwrap_or(0) as u64;
        let nand_block_size = nand_page_size.checked_mul(nand_pages_per_block);
        // eMMC (Legacy_EmmcInfo, 0x5C): boot1 u64 @4, boot2
        // u64 @12, rpmb u64 @20, gp[4] u64 @28..60, ua_size
        // u64 @60, cid 2×u64 @68, fwver 8 B @84.
        let emmc = self
            .channel
            .read_exact_timeout(LEGACY_FLASHINFO_EMMC_SIZE, DA_CMD_TIMEOUT)?;
        let emmc_boot1 = be_u64(&emmc, 4).unwrap_or(0);
        let emmc_boot2 = be_u64(&emmc, 12).unwrap_or(0);
        let emmc_rpmb = be_u64(&emmc, 20).unwrap_or(0);
        let emmc_ua_size = be_u64(&emmc, 60).unwrap_or(0);
        let emmc_cid = emmc_cid(&emmc);
        // SDC (Legacy_SdcInfo, 0x1C): ua_size u64 @4.
        let sdc = self
            .channel
            .read_exact_timeout(LEGACY_FLASHINFO_SDC_SIZE, DA_CMD_TIMEOUT)?;
        let sdc_ua_size = be_u64(&sdc, 4).unwrap_or(0);
        // flashconfig (Legacy_ConfigInfo, 0x26): no se usa
        // para FlashInfo, pero hay que leerlo para no desfasar
        // el canal.
        let _config = self
            .channel
            .read_exact_timeout(LEGACY_FLASHINFO_CONFIG_SIZE, DA_CMD_TIMEOUT)?;
        // 4 bytes extra solo para 0x8127, 0x8163 y 0x8590.
        if matches!(self.hw_code, Some(0x8127 | 0x8163 | 0x8590)) {
            let _extra = self.channel.read_exact_timeout(4, DA_CMD_TIMEOUT)?;
        }
        // PassInfo (10 B): ack 1 B, m_download_status BE u32,
        // m_boot_style BE u32, soc_ok 1 B.
        let pass = self
            .channel
            .read_exact_timeout(LEGACY_FLASHINFO_PASSINFO_SIZE, DA_CMD_TIMEOUT)?;
        let ack = pass[0];
        let download_status = be_u32(&pass, 1).unwrap_or(0);
        let boot_style = be_u32(&pass, 5).unwrap_or(0);
        let soc_ok = pass[9] != 0;
        let ok = ack == RSP_ACK || (download_status & 0xFF) == RSP_ACK as u32;
        if !ok {
            return Err(ChannelError::Protocol(format!(
                "read_flash_info rejected: pass ack 0x{ack:02x}, download status 0x{download_status:08x}"
            )));
        }
        // Segunda vía de éxito: un byte más, que se descarta
        // (mtkclient read_flash_info).
        if ack != RSP_ACK {
            let _extra = self.channel.read_exact_timeout(1, DA_CMD_TIMEOUT)?;
        }
        // Tipo y tamaño, como mtkclient upload_da1 (con el
        // tipo de la fase de info de la DA1 desconocido aquí).
        let mut info = FlashInfo::unknown();
        info.download_status = Some(download_status);
        info.boot_style = Some(boot_style);
        info.soc_ok = Some(soc_ok);
        if emmc_ua_size != 0 {
            info.kind = FlashKind::Emmc;
            info.total_size_bytes = Some(emmc_ua_size);
            info.boot1_size_bytes = Some(emmc_boot1);
            info.boot2_size_bytes = Some(emmc_boot2);
            info.rpmb_size_bytes = Some(emmc_rpmb);
            info.cid = emmc_cid;
        } else if nand_flash_size != 0 {
            info.kind = FlashKind::Nand;
            info.total_size_bytes = Some(nand_flash_size);
            info.block_size_bytes = nand_block_size;
        } else if nor_flash_size != 0 {
            info.kind = FlashKind::Nor;
            info.total_size_bytes = Some(nor_flash_size);
        } else if sdc_ua_size != 0 {
            info.kind = FlashKind::Sdc;
            info.total_size_bytes = Some(sdc_ua_size);
        }
        self.flash_info = Some(info);
        Ok(info)
    }

    /// Lee la Partition Management Table (PMT) de MTK
    /// (SDMMC_READ_PMT 0xA5). Es un método de la DA2, como
    /// read_flash_info: hay que llamarlo DESPUÉS de
    /// boot_to_da2, no tras start(). En mtkclient lo usa la
    /// clase Partition (partition.py) cuando el preloader
    /// empieza por EMMC_BOOT/UFS_BOOT o hay firma MBR, y
    /// mtk_daloader lo llama para listar particiones en
    /// equipos sin GPT (típico en NAND).
    ///
    /// Flujo verificado en mtkclient (dalegacy_lib.py
    /// read_pmt y get_part_info): opcode 0xA5, 1 byte ACK
    /// (0x5A; un NACK es error), longitud BE u32 de los datos
    /// PMT, ACK del host, los datos (datalength bytes) y ACK
    /// del host. Los datos se parsean con
    /// `crate::core::pmt::parse_pmt` (tres variantes de
    /// entrada: 0x60, 0x58 y 0x4C bytes).
    ///
    /// La longitud se limita a PMT_MAX_DATA_LEN (128 entradas
    /// como mucho): mtkclient lee sin tope lo que diga la DA
    /// y un datalength corrupto pediría leer gigabytes.
    pub fn read_pmt(&mut self) -> Result<PmtTable, ChannelError> {
        self.channel.write(&[LEGACY_READ_PMT_CMD])?;
        self.expect_ack()?;
        let length_bytes = self.channel.read_exact_timeout(4, DA_CMD_TIMEOUT)?;
        let datalength = u32::from_be_bytes([
            length_bytes[0],
            length_bytes[1],
            length_bytes[2],
            length_bytes[3],
        ]);
        let datalength = usize::try_from(datalength).map_err(|_| {
            ChannelError::Protocol(format!("PMT data length {datalength} out of range"))
        })?;
        if datalength == 0 || datalength > crate::core::pmt::PMT_MAX_DATA_LEN {
            return Err(ChannelError::Protocol(format!(
                "implausible PMT data length: {datalength} bytes (max {})",
                crate::core::pmt::PMT_MAX_DATA_LEN
            )));
        }
        self.channel.write(&[RSP_ACK])?;
        let partdata = self
            .channel
            .read_exact_timeout(datalength, DA_CMD_TIMEOUT)?;
        self.channel.write(&[RSP_ACK])?;
        parse_pmt(&partdata).map_err(|e| ChannelError::Protocol(e.to_string()))
    }

    /// Límite de escritura (punto 7, endurecido): si la sesión
    /// conoce el tamaño del flash (read_flash_info o
    /// set_flash_info), la escritura no puede pasar del final del
    /// área de usuario. Se RECHAZA con error claro, nunca se
    /// trunca en silencio: un flasheo parcial que se reporta como
    /// éxito es peor que un error. Solo se aplica al área de
    /// usuario (part 0x08): boot1/boot2/rpmb tienen su propio
    /// espacio de direcciones y su tamaño no está en FlashInfo.
    /// Cuando el tamaño NO se conoce, la escritura por dirección
    /// cruda se RECHAZA (antes seguía sin límite): hay que llamar
    /// a read_flash_info() primero, o activar el opt-in explícito
    /// con set_allow_unbounded(true). Las vías por nombre de
    /// partición no pasan por aquí (ver check_partition_bounds).
    fn check_write_bounds(
        &self,
        part: u8,
        address: u64,
        length: u64,
    ) -> Result<(), ChannelError> {
        check_bounds_against_total(
            part,
            address,
            length,
            self.flash_total(),
            self.allow_unbounded,
        )
    }

    /// Límite para las vías por nombre de partición
    /// (write_partition / erase_partition y familia): si el
    /// tamaño total se conoce, el rango tiene que caber en él;
    /// si no se conoce, la partición misma (resuelta por GPT/PMT)
    /// ya limita la operación y no se exige más.
    fn check_partition_bounds(
        &self,
        part: u8,
        address: u64,
        length: u64,
    ) -> Result<(), ChannelError> {
        match self.flash_total() {
            Some(total) => {
                check_bounds_against_total(part, address, length, Some(total), true)
            }
            None => Ok(()),
        }
    }

    /// Resuelve una partición por nombre a dirección legacy
    /// u64, exigiendo que `needed` bytes quepan en ella. Es
    /// el paso común de write_partition / read_partition y de
    /// sus variantes PMT y `_any`: la dirección nunca se
    /// calcula a mano en cada método. El tamaño se rechaza,
    /// nunca se trunca en silencio (como check_write_bounds).
    fn partition_address(
        name: &str,
        offset: u64,
        size: u64,
        needed: u64,
    ) -> Result<u64, ChannelError> {
        if needed > size {
            return Err(ChannelError::Protocol(format!(
                "partition {name} is too small: {size} bytes, need {needed} bytes"
            )));
        }
        Ok(offset)
    }

    /// Escribe datos en una partición por nombre (punto 8):
    /// resuelve el nombre en la GPT (resolve_partition), exige
    /// que los datos quepan en la partición y escribe por
    /// dirección, con el readback de write_flash_in. Nunca se
    /// escribe por dirección cruda sin resolver antes.
    /// Antes de escribir la partición "preloader", se
    /// comprueba la cabecera UFS_BOOT/EMMC_BOOT de los datos
    /// (check_preloader_header; Antumbra CLI avisa de que
    /// escribir el preloader por otro camino es un brick): sin
    /// cabecera válida no se escribe nada.
    pub fn write_partition(
        &mut self,
        name: &str,
        table: &GptTable,
        data: &[u8],
    ) -> Result<(), ChannelError> {
        check_preloader_header(name, data)?;
        let (offset, size) =
            resolve_partition(name, table).map_err(|e| ChannelError::Protocol(e.to_string()))?;
        let address = Self::partition_address(name, offset, size, data.len() as u64)?;
        self.write_flash_in_checked(address, data, self.storage, self.part, BoundsMode::PartitionResolved)
    }

    /// Como write_partition, pero resuelve el nombre en una
    /// tabla PMT (read_pmt) en vez de en una GPT: para equipos
    /// sin GPT (típico en NAND). Las comprobaciones son las
    /// mismas (cabe en la partición, readback de
    /// write_flash_in, cabecera del preloader); solo cambia
    /// la tabla.
    pub fn write_partition_pmt(
        &mut self,
        name: &str,
        table: &PmtTable,
        data: &[u8],
    ) -> Result<(), ChannelError> {
        check_preloader_header(name, data)?;
        let (offset, size) = resolve_pmt_partition(name, table)
            .map_err(|e| ChannelError::Protocol(e.to_string()))?;
        let address = Self::partition_address(name, offset, size, data.len() as u64)?;
        self.write_flash_in_checked(address, data, self.storage, self.part, BoundsMode::PartitionResolved)
    }

    /// Escribe datos en una partición por nombre, probando
    /// primero la GPT y, si no hay GPT o el nombre no está en
    /// ella, la PMT. Es la vía recomendada cuando no se sabe
    /// de antemano qué tabla trae el equipo: el comportamiento
    /// con GPT no cambia (si el nombre está en la GPT, se usa
    /// la GPT y la PMT ni se mira). Al menos una de las dos
    /// tablas tiene que pasarse; si el nombre no está en
    /// ninguna, el error dice en cuál se buscó.
    pub fn write_partition_any(
        &mut self,
        name: &str,
        gpt: Option<&GptTable>,
        pmt: Option<&PmtTable>,
        data: &[u8],
    ) -> Result<(), ChannelError> {
        if let Some(table) = gpt {
            if table.find(name).is_some() {
                return self.write_partition(name, table, data);
            }
        }
        if let Some(table) = pmt {
            if table.find(name).is_some() {
                return self.write_partition_pmt(name, table, data);
            }
        }
        if gpt.is_none() && pmt.is_none() {
            return Err(ChannelError::Protocol(
                "write_partition_any needs a GPT table, a PMT table, or both".to_string(),
            ));
        }
        Err(ChannelError::Protocol(format!(
            "partition {name} not found in the GPT table or the PMT table"
        )))
    }

    /// Lee `length` bytes desde el inicio de una partición
    /// por nombre, resuelta en la GPT. La longitud se exige
    /// que quepa en la partición (nunca se lee más de lo que
    /// la partición mide). Se lee una longitud explícita, no la
    /// partición entera: una partición de sistema puede medir
    /// gigabytes y cargarla entera en RAM no es lo que se
    /// quiere; para volcarla entera, llamar en bucle o usar
    /// read_flash_to_writer con el offset resuelto.
    pub fn read_partition(
        &mut self,
        name: &str,
        table: &GptTable,
        length: u64,
    ) -> Result<Vec<u8>, ChannelError> {
        let (offset, size) =
            resolve_partition(name, table).map_err(|e| ChannelError::Protocol(e.to_string()))?;
        let address = Self::partition_address(name, offset, size, length)?;
        self.read_flash_in(address, length, self.storage, self.part)
    }

    /// Como read_partition, pero resuelve el nombre en una
    /// tabla PMT (read_pmt) en vez de en una GPT: para equipos
    /// sin GPT (típico en NAND). Las comprobaciones son las
    /// mismas (la longitud cabe en la partición).
    pub fn read_partition_pmt(
        &mut self,
        name: &str,
        table: &PmtTable,
        length: u64,
    ) -> Result<Vec<u8>, ChannelError> {
        let (offset, size) = resolve_pmt_partition(name, table)
            .map_err(|e| ChannelError::Protocol(e.to_string()))?;
        let address = Self::partition_address(name, offset, size, length)?;
        self.read_flash_in(address, length, self.storage, self.part)
    }

    /// Lee `length` bytes desde el inicio de una partición
    /// por nombre, probando primero la GPT y, si no hay GPT o
    /// el nombre no está en ella, la PMT. Misma regla que
    /// write_partition_any: con GPT el comportamiento no
    /// cambia, y si el nombre no está en ninguna tabla el
    /// error lo dice.
    pub fn read_partition_any(
        &mut self,
        name: &str,
        gpt: Option<&GptTable>,
        pmt: Option<&PmtTable>,
        length: u64,
    ) -> Result<Vec<u8>, ChannelError> {
        if let Some(table) = gpt {
            if table.find(name).is_some() {
                return self.read_partition(name, table, length);
            }
        }
        if let Some(table) = pmt {
            if table.find(name).is_some() {
                return self.read_partition_pmt(name, table, length);
            }
        }
        if gpt.is_none() && pmt.is_none() {
            return Err(ChannelError::Protocol(
                "read_partition_any needs a GPT table, a PMT table, or both".to_string(),
            ));
        }
        Err(ChannelError::Protocol(format!(
            "partition {name} not found in the GPT table or the PMT table"
        )))
    }

    /// Lee una partición entera volcando los datos en el
    /// writer que se pase (para particiones grandes sin cargar
    /// todo en RAM): resuelve el nombre en la GPT y vuelca
    /// por read_flash_to_writer. Sin techo de 4 GiB: el cable
    /// lleva dirección y longitud en BE u64, así que una
    /// partición mayor (p. ej. userdata de 64 GB) se vuelca
    /// entera por tramos.
    pub fn read_partition_to_writer(
        &mut self,
        name: &str,
        table: &GptTable,
        writer: &mut dyn Write,
    ) -> Result<u64, ChannelError> {
        let (offset, size) =
            resolve_partition(name, table).map_err(|e| ChannelError::Protocol(e.to_string()))?;
        let address = Self::partition_address(name, offset, size, size)?;
        self.read_flash_to_writer(address, size, self.storage, self.part, writer)
    }

    /// Borra / formatea una partición por nombre, resuelta en
    /// la GPT (FORMAT_CMD 0xD4, como erase): el rango es el de
    /// la partición entera, con las mismas comprobaciones que
    /// resolve_erase_range (nombre, tamaño 0, total conocido).
    /// En dry-run valida y anota el plan, sin mandar nada al
    /// equipo.
    pub fn erase_partition(
        &mut self,
        name: &str,
        table: &GptTable,
    ) -> Result<(), ChannelError> {
        let (address, size) =
            resolve_erase_range(name, Some(table), None, self.flash_total())?;
        self.erase_with_progress_checked(
            address,
            size,
            &mut |_| {},
            BoundsMode::PartitionResolved,
        )
    }

    /// Como erase_partition, pero resuelve el nombre en una
    /// tabla PMT (read_pmt) en vez de en una GPT: para equipos
    /// sin GPT (típico en NAND). Las comprobaciones son las
    /// mismas; solo cambia la tabla.
    pub fn erase_partition_pmt(
        &mut self,
        name: &str,
        table: &PmtTable,
    ) -> Result<(), ChannelError> {
        let (address, size) =
            resolve_erase_range(name, None, Some(table), self.flash_total())?;
        self.erase_with_progress_checked(
            address,
            size,
            &mut |_| {},
            BoundsMode::PartitionResolved,
        )
    }

    /// Borra / formatea una partición por nombre, probando
    /// primero la GPT y, si no hay GPT o el nombre no está en
    /// ella, la PMT. Misma regla que write_partition_any: con
    /// GPT el comportamiento no cambia, y si el nombre no está
    /// en ninguna tabla el error dice en cuál se buscó.
    pub fn erase_partition_any(
        &mut self,
        name: &str,
        gpt: Option<&GptTable>,
        pmt: Option<&PmtTable>,
    ) -> Result<(), ChannelError> {
        let (address, size) =
            resolve_erase_range(name, gpt, pmt, self.flash_total())?;
        self.erase_with_progress_checked(
            address,
            size,
            &mut |_| {},
            BoundsMode::PartitionResolved,
        )
    }

    /// Borra la partición userdata por nombre (FORMAT_CMD 0xD4
    /// sobre su rango entero). Es un borrado por rango, NO el
    /// NandErase dedicado 0x64/0x07 de Samsung Odin: ese es
    /// otro comando, de otro protocolo (OdinSession::
    /// erase_userdata), y no existe equivalente en el DA
    /// legacy. Borrar userdata es un factory reset: todos los
    /// datos de usuario se pierden.
    pub fn erase_userdata(
        &mut self,
        gpt: Option<&GptTable>,
        pmt: Option<&PmtTable>,
    ) -> Result<(), ChannelError> {
        self.erase_partition_any(USERDATA_PARTITION_NAME, gpt, pmt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::gpt::GptPartition;
    use crate::core::pmt::{PmtPartition, PmtVariant};

    /// Tabla GPT sintética con las particiones dadas
    /// (nombre, offset, tamaño).
    fn gpt_table(parts: &[(&str, u64, u64)]) -> GptTable {
        GptTable {
            sector_size: 512,
            partitions: parts
                .iter()
                .map(|(name, offset, size)| GptPartition {
                    name: name.to_string(),
                    type_guid: [0u8; 16],
                    unique_guid: [0u8; 16],
                    first_lba: offset / 512,
                    last_lba: (offset + size) / 512 - 1,
                    size_bytes: *size,
                    offset_bytes: *offset,
                })
                .collect(),
            disk_guid: [0u8; 16],
            first_usable_lba: 34,
            last_usable_lba: 0,
            header_lba: 1,
            alternate_lba: 0,
            backup: false,
        }
    }

    /// Tabla PMT sintética con las particiones dadas
    /// (nombre, offset, tamaño).
    fn pmt_table(parts: &[(&str, u64, u64)]) -> PmtTable {
        PmtTable {
            variant: PmtVariant::Entry60,
            partitions: parts
                .iter()
                .map(|(name, offset, size)| PmtPartition {
                    name: name.to_string(),
                    offset_bytes: *offset,
                    size_bytes: *size,
                    flags: 0,
                    extra: None,
                })
                .collect(),
        }
    }

    #[test]
    fn erase_resolution_finds_frp_and_userdata_in_gpt() {
        let gpt = gpt_table(&[
            ("frp", 0x100000, 0x100000),
            ("userdata", 0x1000000, 0x10000000),
        ]);
        assert_eq!(
            resolve_erase_range("frp", Some(&gpt), None, None).ok(),
            Some((0x100000, 0x100000))
        );
        assert_eq!(
            resolve_erase_range("userdata", Some(&gpt), None, None).ok(),
            Some((0x1000000, 0x10000000))
        );
        // La búsqueda no distingue mayúsculas.
        assert_eq!(
            resolve_erase_range("FRP", Some(&gpt), None, None).ok(),
            Some((0x100000, 0x100000))
        );
    }

    #[test]
    fn erase_resolution_falls_back_to_pmt() {
        let gpt = gpt_table(&[("boot", 0x0, 0x100000)]);
        let pmt = pmt_table(&[("frp", 0x200000, 0x80000)]);
        assert_eq!(
            resolve_erase_range("frp", Some(&gpt), Some(&pmt), None).ok(),
            Some((0x200000, 0x80000))
        );
        assert_eq!(
            resolve_erase_range("frp", None, Some(&pmt), None).ok(),
            Some((0x200000, 0x80000))
        );
    }

    #[test]
    fn erase_resolution_missing_name_names_tables_searched() {
        let gpt = gpt_table(&[("boot", 0x0, 0x100000)]);
        let pmt = pmt_table(&[("boot", 0x0, 0x100000)]);
        let error = resolve_erase_range("frp", Some(&gpt), Some(&pmt), None)
            .expect_err("missing partition must error");
        let message = error.to_string();
        assert!(
            message.contains("GPT table") && message.contains("PMT table"),
            "error must name the tables searched: {message}"
        );
        let error = resolve_erase_range("frp", Some(&gpt), None, None)
            .expect_err("missing partition must error");
        assert!(
            error.to_string().contains("GPT table"),
            "error must name the GPT table: {error}"
        );
        let error = resolve_erase_range("frp", None, None, None)
            .expect_err("no tables at all must error");
        assert!(
            error.to_string().contains("GPT table"),
            "error must ask for a table: {error}"
        );
    }

    #[test]
    fn erase_resolution_rejects_size_zero() {
        let gpt = gpt_table(&[("frp", 0x100000, 0)]);
        let error = resolve_erase_range("frp", Some(&gpt), None, None)
            .expect_err("size-0 partition must error");
        assert!(
            error.to_string().contains("size 0"),
            "error must say size 0: {error}"
        );
    }

    #[test]
    fn erase_resolution_accepts_ranges_beyond_u32() {
        // Offset fuera de u32: antes era error, ahora se
        // resuelve (el cable de FORMAT_CMD lleva BE u64).
        let gpt = gpt_table(&[("frp", 0x1_0000_0000, 0x100000)]);
        assert_eq!(
            resolve_erase_range("frp", Some(&gpt), None, None).ok(),
            Some((0x1_0000_0000, 0x100000))
        );
        // Tamaño fuera de u32 (userdata de 64 GB): también
        // se resuelve.
        let gpt = gpt_table(&[("userdata", 0x1000000, 0x1_0000_0000)]);
        assert_eq!(
            resolve_erase_range("userdata", Some(&gpt), None, None).ok(),
            Some((0x1000000, 0x1_0000_0000))
        );
    }

    #[test]
    fn erase_resolution_rejects_range_beyond_known_total() {
        let gpt = gpt_table(&[("userdata", 0x1000000, 0x10000000)]);
        // Total conocido menor que el final de la partición.
        assert!(
            resolve_erase_range("userdata", Some(&gpt), None, Some(0x2000000)).is_err(),
            "range beyond known flash size must error"
        );
        // Total conocido justo al final: vale.
        assert!(
            resolve_erase_range("userdata", Some(&gpt), None, Some(0x11000000)).is_ok(),
            "range ending exactly at the known total must pass"
        );
    }

    #[test]
    fn bounds_refuse_unknown_total_for_raw_writes() {
        // Sin tamaño conocido y sin opt-in: error claro.
        let error = check_bounds_against_total(LEGACY_PART_USER, 0x1000, 0x1000, None, false)
            .expect_err("unknown flash size must refuse a raw write");
        assert!(
            error.to_string().contains("read_flash_info"),
            "error must say how to get a known size: {error}"
        );
        // Con el opt-in explícito: pasa.
        assert!(
            check_bounds_against_total(LEGACY_PART_USER, 0x1000, 0x1000, None, true).is_ok(),
            "explicit opt-in must allow the raw write"
        );
    }

    #[test]
    fn bounds_enforce_known_total_and_never_truncate() {
        // Dentro del total: vale.
        assert!(
            check_bounds_against_total(LEGACY_PART_USER, 0x1000, 0x1000, Some(0x10000), false)
                .is_ok()
        );
        // Justo al final: vale.
        assert!(
            check_bounds_against_total(LEGACY_PART_USER, 0xF000, 0x1000, Some(0x10000), false)
                .is_ok()
        );
        // Un byte más allá: error, nunca truncado.
        assert!(
            check_bounds_against_total(LEGACY_PART_USER, 0xF000, 0x1001, Some(0x10000), false)
                .is_err()
        );
        // Dirección grande + longitud que pasa del total:
        // error, aunque la suma quepa en u64.
        assert!(
            check_bounds_against_total(LEGACY_PART_USER, u32::MAX as u64, 2, Some(0xFFFF_FFFF), false)
                .is_err()
        );
        // Otras particiones hardware (boot1/rpmb) no se
        // limitan con el total del área de usuario.
        assert!(
            check_bounds_against_total(0x01, 0x0, 0x1000, Some(0x1000), false).is_ok(),
            "non-user partitions are not bounded by the user-area total"
        );
    }

    #[test]
    fn preloader_header_check_accepts_both_magics() {
        let emmc = b"EMMC_BOOT rest of the preloader".to_vec();
        assert!(check_preloader_header("preloader", &emmc).is_ok());
        let ufs = b"UFS_BOOT rest of the preloader".to_vec();
        assert!(check_preloader_header("preloader", &ufs).is_ok());
        // El nombre no distingue mayúsculas.
        assert!(check_preloader_header("PRELOADER", &emmc).is_ok());
    }

    #[test]
    fn preloader_header_check_refuses_bad_data() {
        assert!(check_preloader_header("preloader", b"NOT_A_PRELOADER").is_err());
        assert!(check_preloader_header("preloader", b"").is_err());
        assert!(check_preloader_header("preloader", b"EMMC_BO").is_err());
        // Otras particiones no se comprueban.
        assert!(check_preloader_header("boot", b"NOT_A_PRELOADER").is_ok());
        assert!(check_preloader_header("frp", b"").is_ok());
    }

    #[test]
    fn emmc_cid_reads_the_16_bytes_at_offset_68() {
        // Bloque Legacy_EmmcInfo sintético (0x5C bytes): CID
        // con producto "GX6BAB" en 68..84.
        let mut block = vec![0u8; 0x5C];
        block[68..84].copy_from_slice(&[
            0x15, 0x01, 0x00, b'G', b'X', b'6', b'B', b'A', b'B', 0x00, 0x01, 0x02, 0x03,
            0x04, 0x89, 0x91,
        ]);
        assert_eq!(
            emmc_cid(&block),
            Some([
                0x15, 0x01, 0x00, b'G', b'X', b'6', b'B', b'A', b'B', 0x00, 0x01, 0x02,
                0x03, 0x04, 0x89, 0x91,
            ])
        );
        assert_eq!(emmc_cid(&vec![0u8; 0x5C]), None);
        assert_eq!(emmc_cid(&[0u8; 67]), None);
    }
}
