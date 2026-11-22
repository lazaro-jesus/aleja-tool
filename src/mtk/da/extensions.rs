// mtk/da/extensions.rs — Arranque de las extensiones DA
// (`da_x.bin` para XFlash, `da_xml.bin` para XML) con el framing
// de Penumbra.
//
// Qué son las extensiones: payloads precompilados que se cargan
// encima de la DA2 (con la DA2 parcheada, para que el chequeo de
// hash no las rechace) y registran comandos nuevos en la DA2,
// entre ellos `sej_aes` (ExtSej). El host las sube con el mismo
// BootTo que carga la DA2, a 0x68000000 (Penumbra; mtkclient usa
// 0x4FFF0000 en XFlash para equipos de poca memoria), y luego
// les pasa el contexto del equipo (ExtSetupDaCtx en XFlash,
// CMD:EXT-DA-CTX en XML).
//
// Flujo completo (Penumbra `xflash/exts.rs` y `xml/exts.rs`,
// `boot_extensions`):
//   XFlash:
//     1. Parchear el binario `da_x.bin` con la tabla de punteros
//        (ExtPointerTable, magic "PTRT"): las direcciones de
//        free, register_device_ctrl, malloc y mmc_get_card se
//        sacan de la DA2 por análisis binario (strings + BL),
//        no van hardcodeadas.
//     2. boot_to(0x68000000, ext_patched): el BootTo que ya
//        existe en `XFlashSession::boot_to_da2`.
//     3. DeviceCtrl + ExtAck (0x0F0000): la extensión contesta.
//     4. DeviceCtrl + ExtSetupDaCtx (0x0F0001) + DaCtx (8×u32
//        LE): sej_base, tzcc_base, da2_base, da2_size,
//        write_pkt_len, read_pkt_len, storage_type, usb_log.
//   XML:
//     1. Elegir la variante (ARM o ARM64) del contenedor
//        `da_xml.bin` (magic "PENUMBRAV6P") y parchear su tabla
//        de punteros (reg_cmd, clear_err_msg, set_err_msg,
//        malloc, free, mmc_get_card).
//     2. boot_to(0x68000000, ext_patched):
//        `XmlSession::boot_to_da2`.
//     3. CMD:EXT-ACK y leer el fichero de respuesta: <status>
//        tiene que ser "OK".
//     4. CMD:EXT-DA-CTX con sej_base, tzcc_base, ssr_base,
//        da2_base, da2_size, storage y usb_log.
//
// Qué NO trae esta herramienta (y por qué `boot_extensions`
// falla con un error claro si falta):
//   - El binario de la extensión (`da_x.bin` / `da_xml.bin`):
//     es un payload ARM precompilado de Penumbra (AGPL-3.0,
//     repo shomykohai/mtk-payloads); no se puede copiar aquí
//     ni compilar desde este proyecto. El que llama lo pasa
//     como bytes o como fichero (`load_from_file`).
//   - El analizador binario de la DA2 que resuelve las
//     direcciones de la tabla de punteros (Thumb2 para XFlash,
//     ARM/AArch64 para XML): buscar strings ("allocation was
//     %zd bytes long at ptr %p", "dagent_register_commands",
//     "CMD:REBOOT", "Bad %s", "Unsupported command.") y seguir
//     BLs. Sin una DA2 real no se puede verificar: queda fuera
//     de este módulo; el que llama pasa la tabla ya resuelta
//     (`patch_xflash_pointer_table` / `patch_xml_pointer_table`
//     son el parcheo puro, verificable sin hardware).
//   - El parcheo de la DA2 con el extloader (extloader_v5.bin
//     / extloader_v6.bin, también payloads AGPL
//     precompilados): solo hace falta en DAs de finales de
//     2023 en adelante, donde se quitó el comando BootTo;
//     `patch_da2_with_extloader` es el empalme puro (el offset
//     lo da el analizador) y el re-firmado del hash de la DA2
//     en la DA1 no está implementado (falta el layout del hash
//     por versión de DA, sin verificar).
//
// ¡Ojo con los ids!: son de cada payload, no del protocolo.
// mtkclient usa OTRO binario `da_x.bin` con OTROS ids
// (CUSTOM_ACK, CUSTOM_READMEM = 0x0F0001, CUSTOM_SEJ_HW =
// 0x0F000B) y OTRO mecanismo de parcheo (patrones 0x11111111…).
// Este host habla el framing de Penumbra (ExtAck = 0x0F0000,
// ExtSetupDaCtx = 0x0F0001, ExtSej = 0x0F0007): el binario de
// mtkclient NO vale aquí y se rechaza en `from_binary` porque
// no trae la tabla PTRT al final.
//
// Sin verificar en el cable (comprobar en la primera prueba con
// hardware, en este orden):
//   1. El orden de los 8 campos de DaCtx (se deduce del struct
//      #[repr(C)] + derive ToBytes de Penumbra: campos en
//      orden, LE, sin relleno; el derive se verificó en el
//      código del macro, no en el cable).
//   2. Los nombres CMD:EXT-ACK y CMD:EXT-DA-CTX (se deducen
//      del derive XmlCommand de Penumbra: CamelCase a
//      UPPER-KEBAB-CASE con prefijo CMD:).
//   3. El intercambio de ExtAck en XFlash: aquí se usa el
//      flujo de mtkclient (`device_control`: status tras cada
//      envío + datos + status final), como en el resto del
//      módulo; Penumbra manda los dos ids seguidos sin leer
//      los status intermedios. Si la extensión no contesta,
//      probar la variante de Penumbra.
//   4. ExtSetupDaCtx se manda como `sej_aes`: tres paquetes
//      seguidos sin lecturas de status (Penumbra `devctrl`
//      con parámetros); la variante de mtkclient lee un status
//      tras cada envío (`send_devctrl` + `send_param`).

use std::error::Error;
use std::fmt;

use crate::core::bulk_channel::ChannelError;

use super::flash_info::FlashKind;
use super::sej::sej_base_for_hw_code;

/// Dirección de carga de las extensiones (Penumbra, XFlash y
/// XML): 0x68000000, en el heap lejano de la DA2, para no
/// pisar la DA2 original.
pub const EXT_LOAD_ADDRESS: u32 = 0x68000000;
/// Dirección de carga alternativa para equipos de poca memoria
/// (mtkclient XFlash, `extensions_address = 0x4FFF0000`).
pub const EXT_LOAD_ADDRESS_LOW_MEM: u32 = 0x4FFF0000;
/// Magic de la tabla de punteros al final del binario de la
/// extensión: "PTRT" (0x54525450), Penumbra.
pub const EXT_POINTER_TABLE_MAGIC: u32 = 0x54525450;
/// Fichero que se espera para las extensiones XFlash
/// (payload de Penumbra, no incluido en esta herramienta).
pub const EXT_BINARY_XFLASH_FILE: &str = "da_x.bin";
/// Fichero que se espera para las extensiones XML (payload de
/// Penumbra, no incluido en esta herramienta).
pub const EXT_BINARY_XML_FILE: &str = "da_xml.bin";
/// Fichero del extloader XFlash (payload de Penumbra, solo
/// necesario en DAs sin comando BootTo).
pub const EXTLOADER_V5_FILE: &str = "extloader_v5.bin";
/// Fichero del extloader XML (contenedor v6, payload de
/// Penumbra, solo necesario en DAs sin CMD:BOOT-TO).
pub const EXTLOADER_V6_FILE: &str = "extloader_v6.bin";
/// Magic del contenedor v6 de Penumbra ("PENUMBRAV6P", 11
/// bytes): `da_xml.bin` y `extloader_v6.bin` llevan dentro las
/// variantes ARM y ARM64.
pub const V6_PAYLOAD_MAGIC: &[u8; 11] = b"PENUMBRAV6P";

/// Lee un LE u32 en `offset` (None si no hay 4 bytes).
fn le_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

/// Escribe un LE u32 en `out` (4 bytes).
fn put_u32(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Qué familia de extensiones: XFlash (V5) o XML (V6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionKind {
    XFlash,
    Xml,
}

impl ExtensionKind {
    /// Fichero que se espera para esta familia.
    pub fn file_name(self) -> &'static str {
        match self {
            ExtensionKind::XFlash => EXT_BINARY_XFLASH_FILE,
            ExtensionKind::Xml => EXT_BINARY_XML_FILE,
        }
    }

    /// Tamaño de la tabla de punteros de esta familia.
    pub fn pointer_table_size(self) -> usize {
        match self {
            ExtensionKind::XFlash => XFlashPointerTable::SIZE,
            ExtensionKind::Xml => XmlPointerTable::SIZE,
        }
    }
}

impl fmt::Display for ExtensionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExtensionKind::XFlash => f.write_str("XFlash"),
            ExtensionKind::Xml => f.write_str("XML"),
        }
    }
}

/// Errores del arranque de extensiones DA.
#[derive(Debug)]
pub enum DaExtError {
    /// El fichero del binario de la extensión no existe: el
    /// mensaje dice qué fichero se espera, de dónde debe
    /// venir y qué contiene. Sin él no hay extensiones.
    BinaryMissing { kind: ExtensionKind, path: String },
    /// El fichero existe pero no se pudo leer (permisos, …).
    BinaryUnreadable {
        kind: ExtensionKind,
        path: String,
        reason: String,
    },
    /// El binario es más corto que la tabla de punteros.
    BinaryTooShort {
        kind: ExtensionKind,
        len: usize,
        min: usize,
    },
    /// El binario no trae la tabla de punteros al final
    /// (magic "PTRT" ausente): no está parcheado con las
    /// direcciones de la DA2, o no es un binario de la
    /// familia Penumbra (el de mtkclient usa otro protocolo
    /// de extensiones y no vale para este host).
    PointerTableMissing { kind: ExtensionKind },
    /// El contenedor v6 (`da_xml.bin` / `extloader_v6.bin`)
    /// no se entiende: magic, cabecera o offsets fuera de
    /// rango. El motivo dice qué falló.
    InvalidContainer { kind: ExtensionKind, reason: String },
    /// El empalme del extloader en la DA2 se sale del
    /// binario (offset + longitud > tamaño de la DA2).
    PatchOutOfBounds {
        offset: usize,
        extloader_len: usize,
        da2_len: usize,
    },
    /// La extensión XML contestó al ExtAck con un <status>
    /// distinto de "OK" (o sin <status>): el texto es la
    /// respuesta tal cual (recortada a 256 caracteres).
    AckFailed(String),
    /// Error de transporte (canal USB / protocolo).
    Channel(ChannelError),
}

impl fmt::Display for DaExtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DaExtError::BinaryMissing { kind, path } => write!(
                f,
                "DA extension binary for {kind} not found: expected file \"{}\" at \"{path}\" — \
                the precompiled {kind} extension payload (da_x.bin / da_xml.bin) from Penumbra \
                (shomykohai/mtk-payloads, AGPL-3.0) is not shipped with this tool; \
                supply the file and patch its pointer table first",
                kind.file_name()
            ),
            DaExtError::BinaryUnreadable { kind, path, reason } => write!(
                f,
                "DA extension binary for {kind} could not be read at \"{path}\": {reason}"
            ),
            DaExtError::BinaryTooShort { kind, len, min } => write!(
                f,
                "DA extension binary for {kind} is too short: {len} bytes, need at least {min} \
                (the pointer table alone)"
            ),
            DaExtError::PointerTableMissing { kind } => write!(
                f,
                "DA extension binary for {kind} has no pointer table (magic \"PTRT\" not found \
                at the end): patch it with the DA2 function addresses first \
                (patch_xflash_pointer_table / patch_xml_pointer_table); \
                mtkclient's da_x.bin uses a different extension protocol and is not \
                compatible with this host"
            ),
            DaExtError::InvalidContainer { kind, reason } => {
                write!(f, "invalid v6 extension container for {kind}: {reason}")
            }
            DaExtError::PatchOutOfBounds {
                offset,
                extloader_len,
                da2_len,
            } => write!(
                f,
                "extloader patch out of bounds: offset 0x{offset:x} + {extloader_len} bytes \
                exceeds DA2 size {da2_len}"
            ),
            DaExtError::AckFailed(text) => {
                write!(f, "DA extension did not acknowledge (status != OK): {text}")
            }
            DaExtError::Channel(error) => write!(f, "{error}"),
        }
    }
}

impl Error for DaExtError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            DaExtError::Channel(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ChannelError> for DaExtError {
    fn from(error: ChannelError) -> Self {
        DaExtError::Channel(error)
    }
}

/// Lee el fichero del binario de la extensión: un fichero
/// ausente es `BinaryMissing` (con el nombre esperado y la
/// procedencia); cualquier otro error de lectura es
/// `BinaryUnreadable`.
fn read_extension_file(kind: ExtensionKind, path: &str) -> Result<Vec<u8>, DaExtError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(DaExtError::BinaryMissing {
                kind,
                path: path.to_string(),
            })
        }
        Err(error) => Err(DaExtError::BinaryUnreadable {
            kind,
            path: path.to_string(),
            reason: error.to_string(),
        }),
    }
}

/// Valida un fichero de extensión en el host, sin USB: lo
/// lee y comprueba su estructura (la tabla de punteros PTRT
/// al final de `da_x.bin`; el contenedor v6 con sus dos
/// variantes en `da_xml.bin`). Ok con un resumen en una
/// línea ("da_x.bin OK, PTRT presente"); Err con el motivo
/// claro (ausente, ilegible, corto, sin tabla, contenedor
/// inválido). Un fichero inválido no bloquea nada: quien lo
/// llama solo lo reporta en el log; los flujos legacy no
/// usan extensiones. No comprueba que la tabla esté
/// parcheada con las direcciones de la DA2 (eso lo hace
/// `from_binary` al arrancar la extensión).
pub fn validate_extension_file(kind: ExtensionKind, path: &str) -> Result<String, DaExtError> {
    let bytes = read_extension_file(kind, path)?;
    match kind {
        ExtensionKind::XFlash => {
            if bytes.len() < XFlashPointerTable::SIZE {
                return Err(DaExtError::BinaryTooShort {
                    kind,
                    len: bytes.len(),
                    min: XFlashPointerTable::SIZE,
                });
            }
            if !has_pointer_table(&bytes, XFlashPointerTable::SIZE) {
                return Err(DaExtError::PointerTableMissing { kind });
            }
            Ok(format!(
                "{} OK, PTRT presente ({} bytes)",
                kind.file_name(),
                bytes.len()
            ))
        }
        ExtensionKind::Xml => {
            let arm = select_v6_variant(&bytes, false)?;
            let arm64 = select_v6_variant(&bytes, true)?;
            Ok(format!(
                "{} OK, variantes ARM ({} bytes) y ARM64 ({} bytes) presentes",
                kind.file_name(),
                arm.len(),
                arm64.len()
            ))
        }
    }
}

/// Código de tipo de storage para DaCtx (Penumbra
/// `StorageType`): eMMC 0x1, NAND 0x10, UFS 0x30; el resto
/// (NOR, SDC, desconocido) es 0 = Unknown.
pub fn storage_type_code(kind: FlashKind) -> u32 {
    match kind {
        FlashKind::Emmc => 0x1,
        FlashKind::Nand => 0x10,
        FlashKind::Ufs => 0x30,
        FlashKind::Nor | FlashKind::Sdc | FlashKind::Unknown => 0,
    }
}

/// Nombre de storage para el DaCtx XML (Penumbra: el string
/// que devuelve `get_storage`): "EMMC", "UFS", "NAND" o
/// "Unknown".
pub fn storage_name(kind: FlashKind) -> &'static str {
    match kind {
        FlashKind::Emmc => "EMMC",
        FlashKind::Ufs => "UFS",
        FlashKind::Nand => "NAND",
        FlashKind::Nor | FlashKind::Sdc | FlashKind::Unknown => "Unknown",
    }
}

// ---------------------------------------------------------------------
// Tablas de punteros (al final del binario de la extensión).
// ---------------------------------------------------------------------

/// Tabla de punteros XFlash (Penumbra `ExtPointerTable`, 24
/// bytes): magic "PTRT" + uart_base, reg_devc
/// (register_device_ctrl), malloc, free y mmc_get_card. Las
/// direcciones son VAs de la DA2 (bit 0 a 1 en Thumb) y se
/// resuelven por análisis binario de la DA2:
///   - free: string "allocation was %zd bytes long at ptr %p"
///     → va de la función.
///   - reg_devc: string "\n***10.dagent_register_commands.\n"
///     → siguiente BL tras el dprintf → objetivo → siguiente
///     BL → objetivo.
///   - malloc: siguiente BL tras reg_devc.
///   - mmc_get_card: string "%s, mmc_set_part_config done!!"
///     → siguiente BL tras el dprintf → objetivo.
///   - uart_base: base UART0 del SoC (0 si no se conoce).
/// mmc_get_card puede ser 0 en equipos nuevos sin MMC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XFlashPointerTable {
    pub uart_base: u32,
    pub reg_devc: u32,
    pub malloc: u32,
    pub free: u32,
    pub mmc_get_card: u32,
}

impl XFlashPointerTable {
    /// Tamaño en bytes (magic + 5×u32).
    pub const SIZE: usize = 24;

    /// Serializa la tabla (magic + campos, todo LE u32).
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        put_u32(&mut out, 0, EXT_POINTER_TABLE_MAGIC);
        put_u32(&mut out, 4, self.uart_base);
        put_u32(&mut out, 8, self.reg_devc);
        put_u32(&mut out, 12, self.malloc);
        put_u32(&mut out, 16, self.free);
        put_u32(&mut out, 20, self.mmc_get_card);
        out
    }

    /// Lee la tabla de `data` (mínimo SIZE bytes): None si es
    /// más corta o el magic no es "PTRT".
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < Self::SIZE {
            return None;
        }
        if le_u32(data, 0)? != EXT_POINTER_TABLE_MAGIC {
            return None;
        }
        Some(Self {
            uart_base: le_u32(data, 4)?,
            reg_devc: le_u32(data, 8)?,
            malloc: le_u32(data, 12)?,
            free: le_u32(data, 16)?,
            mmc_get_card: le_u32(data, 20)?,
        })
    }
}

/// Tabla de punteros XML (Penumbra `ExtPointerTable`, 32
/// bytes): magic "PTRT" + uart_base, reg_cmd (register_xml_
/// command), clear_err_msg, set_err_msg, malloc, free y
/// mmc_get_card. Las direcciones se resuelven por análisis
/// binario de la DA2 (ARM/AArch64):
///   - reg_cmd: string "CMD:REBOOT" → siguiente BL.
///   - malloc: siguiente BL tras reg_cmd.
///   - free: string "Bad %s" → siguiente BL → siguiente BL+4.
///   - mmc_get_card: string "mmc_switch_part" → siguiente BL
///     (0 si falta: en equipos nuevos MMC ni está compilado).
///   - set_err_msg: string "Unsupported command." →
///     siguiente BL.
///   - clear_err_msg: mismo string − 0x10 → siguiente BL.
///   - uart_base: base UART0 del SoC (0 si no se conoce).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XmlPointerTable {
    pub uart_base: u32,
    pub reg_cmd: u32,
    pub clear_err_msg: u32,
    pub set_err_msg: u32,
    pub malloc: u32,
    pub free: u32,
    pub mmc_get_card: u32,
}

impl XmlPointerTable {
    /// Tamaño en bytes (magic + 7×u32).
    pub const SIZE: usize = 32;

    /// Serializa la tabla (magic + campos, todo LE u32).
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        put_u32(&mut out, 0, EXT_POINTER_TABLE_MAGIC);
        put_u32(&mut out, 4, self.uart_base);
        put_u32(&mut out, 8, self.reg_cmd);
        put_u32(&mut out, 12, self.clear_err_msg);
        put_u32(&mut out, 16, self.set_err_msg);
        put_u32(&mut out, 20, self.malloc);
        put_u32(&mut out, 24, self.free);
        put_u32(&mut out, 28, self.mmc_get_card);
        out
    }

    /// Lee la tabla de `data` (mínimo SIZE bytes): None si es
    /// más corta o el magic no es "PTRT".
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < Self::SIZE {
            return None;
        }
        if le_u32(data, 0)? != EXT_POINTER_TABLE_MAGIC {
            return None;
        }
        Some(Self {
            uart_base: le_u32(data, 4)?,
            reg_cmd: le_u32(data, 8)?,
            clear_err_msg: le_u32(data, 12)?,
            set_err_msg: le_u32(data, 16)?,
            malloc: le_u32(data, 20)?,
            free: le_u32(data, 24)?,
            mmc_get_card: le_u32(data, 28)?,
        })
    }
}

/// ¿Trae `binary` la tabla de punteros al final? (magic
/// "PTRT" en len − `table_size`). Falso si es más corto.
pub fn has_pointer_table(binary: &[u8], table_size: usize) -> bool {
    if binary.len() < table_size {
        return false;
    }
    let start = binary.len() - table_size;
    le_u32(binary, start) == Some(EXT_POINTER_TABLE_MAGIC)
}

/// Escribe la tabla de punteros XFlash al final del binario
/// (len − SIZE). El binario ya parcheado es lo que se sube
/// con `boot_to_da2`.
pub fn patch_xflash_pointer_table(
    binary: &mut [u8],
    table: &XFlashPointerTable,
) -> Result<(), DaExtError> {
    if binary.len() < XFlashPointerTable::SIZE {
        return Err(DaExtError::BinaryTooShort {
            kind: ExtensionKind::XFlash,
            len: binary.len(),
            min: XFlashPointerTable::SIZE,
        });
    }
    let start = binary.len() - XFlashPointerTable::SIZE;
    binary[start..].copy_from_slice(&table.to_bytes());
    Ok(())
}

/// Escribe la tabla de punteros XML al final del binario
/// (len − SIZE). Para `da_xml.bin` se parchea la variante ya
/// seleccionada (`select_v6_variant`), no el contenedor.
pub fn patch_xml_pointer_table(
    binary: &mut [u8],
    table: &XmlPointerTable,
) -> Result<(), DaExtError> {
    if binary.len() < XmlPointerTable::SIZE {
        return Err(DaExtError::BinaryTooShort {
            kind: ExtensionKind::Xml,
            len: binary.len(),
            min: XmlPointerTable::SIZE,
        });
    }
    let start = binary.len() - XmlPointerTable::SIZE;
    binary[start..].copy_from_slice(&table.to_bytes());
    Ok(())
}

// ---------------------------------------------------------------------
// Contenedor v6 (da_xml.bin / extloader_v6.bin).
// ---------------------------------------------------------------------

/// Elige la variante (ARM o ARM64) de un contenedor v6 de
/// Penumbra (magic "PENUMBRAV6P", 11 bytes). Layout de la
/// cabecera (verificado en Penumbra `get_v6_payload`):
/// magic[11] + 5 bytes de relleno, y luego 4× LE u32 en los
/// offsets 16, 20, 24 y 28: offset ARM7, longitud ARM7, offset
/// ARM64 y longitud ARM64. Cada valor lleva 8 bytes de más
/// (el offset real es campo + 8 y la longitud real es campo
/// − 8). Devuelve la vista a la variante, sin copiar.
pub fn select_v6_variant(data: &[u8], arm64: bool) -> Result<&[u8], DaExtError> {
    const HEADER_LEN: usize = 32;
    let kind = ExtensionKind::Xml;
    if data.len() < HEADER_LEN {
        return Err(DaExtError::InvalidContainer {
            kind,
            reason: format!(
                "v6 container is {} bytes, need at least {HEADER_LEN}",
                data.len()
            ),
        });
    }
    if &data[..V6_PAYLOAD_MAGIC.len()] != V6_PAYLOAD_MAGIC {
        return Err(DaExtError::InvalidContainer {
            kind,
            reason: "bad v6 container magic (expected PENUMBRAV6P)".to_string(),
        });
    }
    let (off_field, len_field) = if arm64 { (24, 28) } else { (16, 20) };
    let offset = match le_u32(data, off_field) {
        Some(value) => match (value as usize).checked_add(8) {
            Some(offset) => offset,
            None => {
                return Err(DaExtError::InvalidContainer {
                    kind,
                    reason: "v6 variant offset overflows".to_string(),
                })
            }
        },
        None => {
            return Err(DaExtError::InvalidContainer {
                kind,
                reason: "v6 container header is truncated".to_string(),
            })
        }
    };
    let length = match le_u32(data, len_field) {
        Some(value) => match (value as usize).checked_sub(8) {
            Some(length) => length,
            None => {
                return Err(DaExtError::InvalidContainer {
                    kind,
                    reason: "v6 variant length is smaller than 8".to_string(),
                })
            }
        },
        None => {
            return Err(DaExtError::InvalidContainer {
                kind,
                reason: "v6 container header is truncated".to_string(),
            })
        }
    };
    let end = match offset.checked_add(length) {
        Some(end) => end,
        None => {
            return Err(DaExtError::InvalidContainer {
                kind,
                reason: "v6 variant range overflows".to_string(),
            })
        }
    };
    if end > data.len() {
        return Err(DaExtError::InvalidContainer {
            kind,
            reason: format!(
                "v6 variant range 0x{offset:x}..0x{end:x} exceeds container size {}",
                data.len()
            ),
        });
    }
    match data.get(offset..end) {
        Some(variant) => Ok(variant),
        None => Err(DaExtError::InvalidContainer {
            kind,
            reason: "v6 variant range is out of bounds".to_string(),
        }),
    }
}

// ---------------------------------------------------------------------
// Contexto de la DA (DaCtx): lo que la extensión necesita saber
// del equipo para trabajar.
// ---------------------------------------------------------------------

/// Contexto XFlash para ExtSetupDaCtx (Penumbra `DaCtx`, 32
/// bytes: 8× LE u32). El orden de los campos es el de la
/// declaración del struct en Penumbra (derive ToBytes: campos
/// en orden, LE, sin relleno): sej_base, tzcc_base, da2_base,
/// da2_size, write_pkt_len, read_pkt_len, storage_type,
/// usb_log. NO verificado en el cable: si la extensión
/// rechaza el contexto, el orden es el primer sospechoso.
///
///   - sej_base: base del motor SEJ/HACC del SoC
///     (`sej_base_for_hw_code`, o 0 si no se conoce).
///   - tzcc_base: base del TZCC (0 si no se conoce: este
///     proyecto no tiene tabla de TZCC por SoC).
///   - da2_base / da2_size: dirección de carga y tamaño del
///     código de la DA2 (sin la firma: `region_length` del
///     parser).
///   - write_pkt_len / read_pkt_len: longitudes de paquete
///     de la sesión (`write_packet_length` /
///     `read_packet_length`).
///   - storage_type: código de Penumbra (`storage_type_code`).
///   - usb_log: true si los logs de la DA van por USB (esta
///     herramienta usa el canal USB).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XFlashDaCtx {
    pub sej_base: u32,
    pub tzcc_base: u32,
    pub da2_base: u32,
    pub da2_size: u32,
    pub write_pkt_len: u32,
    pub read_pkt_len: u32,
    pub storage_type: u32,
    pub usb_log: bool,
}

impl XFlashDaCtx {
    /// Construye el contexto con todos los campos explícitos.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sej_base: u32,
        tzcc_base: u32,
        da2_base: u32,
        da2_size: u32,
        write_pkt_len: u32,
        read_pkt_len: u32,
        storage_type: u32,
        usb_log: bool,
    ) -> Self {
        Self {
            sej_base,
            tzcc_base,
            da2_base,
            da2_size,
            write_pkt_len,
            read_pkt_len,
            storage_type,
            usb_log,
        }
    }

    /// Construye el contexto para un hw_code conocido: la
    /// base SEJ sale de la tabla (`sej_base_for_hw_code`),
    /// tzcc_base queda en 0 (sin tabla de TZCC) y usb_log en
    /// true (canal USB). None si el hw_code no tiene base
    /// SEJ conocida: el que llama debe pasarla a mano con
    /// `new`.
    pub fn for_hw_code(
        hw_code: u16,
        da2_base: u32,
        da2_size: u32,
        write_pkt_len: u32,
        read_pkt_len: u32,
        storage: FlashKind,
    ) -> Option<Self> {
        let sej_base = sej_base_for_hw_code(hw_code)?;
        Some(Self {
            sej_base,
            tzcc_base: 0,
            da2_base,
            da2_size,
            write_pkt_len,
            read_pkt_len,
            storage_type: storage_type_code(storage),
            usb_log: true,
        })
    }

    /// Serializa los 32 bytes del cable (8× LE u32, usb_log
    /// como 0/1).
    pub fn to_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        put_u32(&mut out, 0, self.sej_base);
        put_u32(&mut out, 4, self.tzcc_base);
        put_u32(&mut out, 8, self.da2_base);
        put_u32(&mut out, 12, self.da2_size);
        put_u32(&mut out, 16, self.write_pkt_len);
        put_u32(&mut out, 20, self.read_pkt_len);
        put_u32(&mut out, 24, self.storage_type);
        put_u32(&mut out, 28, self.usb_log as u32);
        out
    }
}

/// Contexto XML para CMD:EXT-DA-CTX (Penumbra `ExtDaCtx`):
/// los mismos datos que el DaCtx XFlash, en XML, más
/// ssr_base y con storage y usb_log como texto. El orden de
/// los tags es el de los campos del struct en Penumbra:
/// sej_base, tzcc_base, ssr_base, da2_base, da2_size,
/// storage, usb_log. Las bases van en hex con prefijo 0x
/// (mayúsculas, como el derive de Penumbra), storage es
/// "EMMC"/"UFS"/"NAND"/"Unknown" y usb_log "yes"/"no".
///
///   - ssr_base: base del SSR (0 si no se conoce: este
///     proyecto no tiene tabla de SSR por SoC).
///   - usb_log: "no" aquí: el setup XML de esta herramienta
///     pone el log por UART (`set_runtime_parameter`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XmlDaCtx {
    pub sej_base: u32,
    pub tzcc_base: u32,
    pub ssr_base: u32,
    pub da2_base: u32,
    pub da2_size: u32,
    pub storage: FlashKind,
    pub usb_log: bool,
}

impl XmlDaCtx {
    /// Construye el contexto con todos los campos explícitos.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sej_base: u32,
        tzcc_base: u32,
        ssr_base: u32,
        da2_base: u32,
        da2_size: u32,
        storage: FlashKind,
        usb_log: bool,
    ) -> Self {
        Self {
            sej_base,
            tzcc_base,
            ssr_base,
            da2_base,
            da2_size,
            storage,
            usb_log,
        }
    }

    /// Construye el contexto para un hw_code conocido: la
    /// base SEJ sale de la tabla (`sej_base_for_hw_code`),
    /// tzcc_base y ssr_base quedan en 0 (sin tablas) y
    /// usb_log en false (log por UART). None si el hw_code
    /// no tiene base SEJ conocida.
    pub fn for_hw_code(
        hw_code: u16,
        da2_base: u32,
        da2_size: u32,
        storage: FlashKind,
    ) -> Option<Self> {
        let sej_base = sej_base_for_hw_code(hw_code)?;
        Some(Self {
            sej_base,
            tzcc_base: 0,
            ssr_base: 0,
            da2_base,
            da2_size,
            storage,
            usb_log: false,
        })
    }

    /// El cuerpo <arg> del CMD:EXT-DA-CTX.
    pub fn to_args(&self) -> String {
        format!(
            "<sej_base>0x{:X}</sej_base><tzcc_base>0x{:X}</tzcc_base><ssr_base>0x{:X}</ssr_base><da2_base>0x{:X}</da2_base><da2_size>0x{:X}</da2_size><storage>{}</storage><usb_log>{}</usb_log>",
            self.sej_base,
            self.tzcc_base,
            self.ssr_base,
            self.da2_base,
            self.da2_size,
            storage_name(self.storage),
            if self.usb_log { "yes" } else { "no" },
        )
    }
}

// ---------------------------------------------------------------------
// Extensión preparada: binario (ya parcheado) + dirección + ctx.
// ---------------------------------------------------------------------

/// Extensión XFlash lista para subir: el binario `da_x.bin`
/// ya parcheado con su tabla de punteros, la dirección de
/// carga y el contexto. `from_binary` rechaza un binario sin
/// tabla (hay que parchearlo primero) y uno más corto que la
/// tabla.
pub struct XFlashExtension {
    binary: Vec<u8>,
    load_address: u32,
    ctx: XFlashDaCtx,
}

impl XFlashExtension {
    /// Valida el binario y lo deja listo para subir a la
    /// dirección por defecto (0x68000000).
    pub fn from_binary(binary: Vec<u8>, ctx: XFlashDaCtx) -> Result<Self, DaExtError> {
        Self::from_binary_at(binary, ctx, EXT_LOAD_ADDRESS)
    }

    /// Valida el binario y lo deja listo para subir a
    /// `load_address` (0x4FFF0000 en equipos de poca
    /// memoria).
    pub fn from_binary_at(
        binary: Vec<u8>,
        ctx: XFlashDaCtx,
        load_address: u32,
    ) -> Result<Self, DaExtError> {
        let kind = ExtensionKind::XFlash;
        if binary.len() < XFlashPointerTable::SIZE {
            return Err(DaExtError::BinaryTooShort {
                kind,
                len: binary.len(),
                min: XFlashPointerTable::SIZE,
            });
        }
        if !has_pointer_table(&binary, XFlashPointerTable::SIZE) {
            return Err(DaExtError::PointerTableMissing { kind });
        }
        Ok(Self {
            binary,
            load_address,
            ctx,
        })
    }

    /// Lee el binario de `path` y lo deja listo para subir
    /// (dirección por defecto). Un fichero ausente es
    /// `BinaryMissing`, con el nombre esperado y la
    /// procedencia.
    pub fn load_from_file(path: &str, ctx: XFlashDaCtx) -> Result<Self, DaExtError> {
        let bytes = read_extension_file(ExtensionKind::XFlash, path)?;
        Self::from_binary(bytes, ctx)
    }

    /// Cambia la dirección de carga (p. ej. 0x4FFF0000).
    pub fn with_load_address(mut self, load_address: u32) -> Self {
        self.load_address = load_address;
        self
    }

    /// El binario parcheado, listo para subir.
    pub fn binary(&self) -> &[u8] {
        &self.binary
    }

    /// La dirección de carga.
    pub fn load_address(&self) -> u32 {
        self.load_address
    }

    /// El contexto que se manda con ExtSetupDaCtx.
    pub fn ctx(&self) -> &XFlashDaCtx {
        &self.ctx
    }
}

/// Extensión XML lista para subir: la variante (ARM o ARM64)
/// del contenedor `da_xml.bin`, ya parcheada con su tabla de
/// punteros, la dirección de carga y el contexto.
pub struct XmlExtension {
    binary: Vec<u8>,
    load_address: u32,
    ctx: XmlDaCtx,
}

impl XmlExtension {
    /// Valida la variante ya seleccionada y la deja lista
    /// para subir a la dirección por defecto (0x68000000).
    pub fn from_binary(binary: Vec<u8>, ctx: XmlDaCtx) -> Result<Self, DaExtError> {
        Self::from_binary_at(binary, ctx, EXT_LOAD_ADDRESS)
    }

    /// Valida la variante ya seleccionada y la deja lista
    /// para subir a `load_address`.
    pub fn from_binary_at(
        binary: Vec<u8>,
        ctx: XmlDaCtx,
        load_address: u32,
    ) -> Result<Self, DaExtError> {
        let kind = ExtensionKind::Xml;
        if binary.len() < XmlPointerTable::SIZE {
            return Err(DaExtError::BinaryTooShort {
                kind,
                len: binary.len(),
                min: XmlPointerTable::SIZE,
            });
        }
        if !has_pointer_table(&binary, XmlPointerTable::SIZE) {
            return Err(DaExtError::PointerTableMissing { kind });
        }
        Ok(Self {
            binary,
            load_address,
            ctx,
        })
    }

    /// Lee el contenedor `da_xml.bin` de `path`, elige la
    /// variante (`arm64 = true` en equipos ARM64) y la deja
    /// lista para subir (dirección por defecto).
    pub fn load_from_file(path: &str, arm64: bool, ctx: XmlDaCtx) -> Result<Self, DaExtError> {
        let bytes = read_extension_file(ExtensionKind::Xml, path)?;
        let variant = select_v6_variant(&bytes, arm64)?;
        Self::from_binary(variant.to_vec(), ctx)
    }

    /// Cambia la dirección de carga.
    pub fn with_load_address(mut self, load_address: u32) -> Self {
        self.load_address = load_address;
        self
    }

    /// La variante parcheada, lista para subir.
    pub fn binary(&self) -> &[u8] {
        &self.binary
    }

    /// La dirección de carga.
    pub fn load_address(&self) -> u32 {
        self.load_address
    }

    /// El contexto que se manda con CMD:EXT-DA-CTX.
    pub fn ctx(&self) -> &XmlDaCtx {
        &self.ctx
    }
}

// ---------------------------------------------------------------------
// Parcheo de la DA2 con el extloader (solo DAs sin BootTo).
// ---------------------------------------------------------------------

/// Empalma el extloader en la DA2, en `offset`: escribe los
/// bytes del extloader sobre la DA2, con comprobación de
/// límites (nunca escribe fuera del binario).
///
/// El extloader es un payload precompilado de Penumbra
/// (`extloader_v5.bin`, 66 bytes, para XFlash;
/// `extloader_v6.bin`, contenedor v6, para XML) que añade el
/// comando BootTo a la DA2. Solo hace falta en DAs de finales
/// de 2023 en adelante, donde se quitó el BootTo; en DAs más
/// viejas el comando ya existe y no hay nada que parchear.
///
/// El `offset` lo da el analizador binario de la DA2 (no
/// implementado aquí): en XFlash, el inicio de la función
/// `cmd_boot_to` si existe el string, o de la función RSC
/// ("RSC file") en XML. Tras parchear la DA2 hay que
/// re-firmar su hash en la DA1, o la DA1 rechazará la DA2:
/// ese re-firmado NO está implementado (falta el layout del
/// hash por versión de DA, sin verificar).
pub fn patch_da2_with_extloader(
    da2: &mut [u8],
    extloader: &[u8],
    offset: usize,
) -> Result<(), DaExtError> {
    let end = match offset.checked_add(extloader.len()) {
        Some(end) => end,
        None => {
            return Err(DaExtError::PatchOutOfBounds {
                offset,
                extloader_len: extloader.len(),
                da2_len: da2.len(),
            })
        }
    };
    if end > da2.len() {
        return Err(DaExtError::PatchOutOfBounds {
            offset,
            extloader_len: extloader.len(),
            da2_len: da2.len(),
        });
    }
    da2[offset..end].copy_from_slice(extloader);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u32_le(buf: &mut [u8], offset: usize, value: u32) {
        buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn xflash_table() -> XFlashPointerTable {
        XFlashPointerTable {
            uart_base: 0x11000000,
            reg_devc: 0x10001001,
            malloc: 0x10002001,
            free: 0x10003001,
            mmc_get_card: 0x10004001,
        }
    }

    fn xml_table() -> XmlPointerTable {
        XmlPointerTable {
            uart_base: 0x11000000,
            reg_cmd: 0x10001000,
            clear_err_msg: 0x10002000,
            set_err_msg: 0x10003000,
            malloc: 0x10004000,
            free: 0x10005000,
            mmc_get_card: 0,
        }
    }

    #[test]
    fn xflash_da_ctx_to_bytes_order() {
        // Orden deducido de Penumbra: sej, tzcc, da2_base,
        // da2_size, write_pkt_len, read_pkt_len, storage_type,
        // usb_log, todo LE u32.
        let ctx = XFlashDaCtx::new(
            0x1000A000, 0x20000000, 0x40000000, 0x00080000, 0x00100000, 0x00100000, 0x1, true,
        );
        let bytes = ctx.to_bytes();
        assert_eq!(bytes.len(), 32);
        assert_eq!(le_u32(&bytes, 0), Some(0x1000A000));
        assert_eq!(le_u32(&bytes, 4), Some(0x20000000));
        assert_eq!(le_u32(&bytes, 8), Some(0x40000000));
        assert_eq!(le_u32(&bytes, 12), Some(0x00080000));
        assert_eq!(le_u32(&bytes, 16), Some(0x00100000));
        assert_eq!(le_u32(&bytes, 20), Some(0x00100000));
        assert_eq!(le_u32(&bytes, 24), Some(0x1));
        assert_eq!(le_u32(&bytes, 28), Some(1));
    }

    #[test]
    fn xflash_da_ctx_for_hw_code_resolves_sej_base() {
        // 0x6582 tiene base SEJ 0x1000A000 en la tabla.
        let ctx = XFlashDaCtx::for_hw_code(
            0x6582,
            0x40000000,
            0x80000,
            0x100000,
            0x100000,
            FlashKind::Emmc,
        );
        assert!(ctx.is_some());
        if let Some(ctx) = ctx {
            assert_eq!(ctx.sej_base, 0x1000A000);
            assert_eq!(ctx.tzcc_base, 0);
            assert_eq!(ctx.storage_type, 0x1);
            assert!(ctx.usb_log);
        }
        // Hw_code desconocido: sin base SEJ.
        assert!(XFlashDaCtx::for_hw_code(
            0xFFFF,
            0x40000000,
            0x80000,
            0x100000,
            0x100000,
            FlashKind::Emmc
        )
        .is_none());
    }

    #[test]
    fn xml_da_ctx_args_format() {
        let ctx = XmlDaCtx::new(0x1000A000, 0, 0, 0x40000000, 0x80000, FlashKind::Ufs, false);
        assert_eq!(
            ctx.to_args(),
            "<sej_base>0x1000A000</sej_base><tzcc_base>0x0</tzcc_base><ssr_base>0x0</ssr_base><da2_base>0x40000000</da2_base><da2_size>0x80000</da2_size><storage>UFS</storage><usb_log>no</usb_log>"
        );
    }

    #[test]
    fn storage_type_codes_match_penumbra() {
        assert_eq!(storage_type_code(FlashKind::Emmc), 0x1);
        assert_eq!(storage_type_code(FlashKind::Nand), 0x10);
        assert_eq!(storage_type_code(FlashKind::Ufs), 0x30);
        assert_eq!(storage_type_code(FlashKind::Unknown), 0);
        assert_eq!(storage_type_code(FlashKind::Nor), 0);
        assert_eq!(storage_name(FlashKind::Emmc), "EMMC");
        assert_eq!(storage_name(FlashKind::Unknown), "Unknown");
    }

    #[test]
    fn xflash_pointer_table_round_trip() {
        let table = xflash_table();
        let bytes = table.to_bytes();
        assert_eq!(bytes.len(), XFlashPointerTable::SIZE);
        assert_eq!(le_u32(&bytes, 0), Some(EXT_POINTER_TABLE_MAGIC));
        let back = XFlashPointerTable::from_bytes(&bytes);
        assert!(back.is_some());
        if let Some(back) = back {
            assert_eq!(back, table);
        }
        // Magic distinto: no es una tabla.
        let mut bad = bytes;
        bad[0] = 0;
        assert!(XFlashPointerTable::from_bytes(&bad).is_none());
        // Más corta que SIZE: None.
        assert!(XFlashPointerTable::from_bytes(&bytes[..10]).is_none());
    }

    #[test]
    fn xml_pointer_table_round_trip() {
        let table = xml_table();
        let bytes = table.to_bytes();
        assert_eq!(bytes.len(), XmlPointerTable::SIZE);
        let back = XmlPointerTable::from_bytes(&bytes);
        assert!(back.is_some());
        if let Some(back) = back {
            assert_eq!(back, table);
        }
    }

    #[test]
    fn patch_pointer_table_writes_at_end() {
        let mut binary = vec![0u8; 100];
        assert!(patch_xflash_pointer_table(&mut binary, &xflash_table()).is_ok());
        assert!(has_pointer_table(&binary, XFlashPointerTable::SIZE));
        let table = XFlashPointerTable::from_bytes(&binary[100 - XFlashPointerTable::SIZE..]);
        assert!(table.is_some());
        if let Some(table) = table {
            assert_eq!(table, xflash_table());
        }
        // Los bytes antes de la tabla no se tocan.
        assert_eq!(binary[0], 0);
        // Binario más corto que la tabla: error.
        let mut short = vec![0u8; 10];
        assert!(matches!(
            patch_xflash_pointer_table(&mut short, &xflash_table()),
            Err(DaExtError::BinaryTooShort { .. })
        ));
        // XML igual, con su tamaño.
        let mut binary = vec![0u8; 64];
        assert!(patch_xml_pointer_table(&mut binary, &xml_table()).is_ok());
        assert!(has_pointer_table(&binary, XmlPointerTable::SIZE));
        assert!(!has_pointer_table(&binary, XFlashPointerTable::SIZE));
    }

    #[test]
    fn extension_from_binary_rejects_unpatched() {
        let ctx = XFlashDaCtx::new(
            0x1000A000, 0, 0x40000000, 0x80000, 0x100000, 0x100000, 0x1, true,
        );
        // Sin tabla al final: PointerTableMissing.
        let plain = vec![0u8; 100];
        assert!(matches!(
            XFlashExtension::from_binary(plain, ctx),
            Err(DaExtError::PointerTableMissing { .. })
        ));
        // Con tabla: Ok.
        let mut patched = vec![0u8; 100];
        assert!(patch_xflash_pointer_table(&mut patched, &xflash_table()).is_ok());
        assert!(XFlashExtension::from_binary(patched, ctx).is_ok());
        // Más corto que la tabla: BinaryTooShort.
        let short = vec![0u8; 10];
        assert!(matches!(
            XFlashExtension::from_binary(short, ctx),
            Err(DaExtError::BinaryTooShort { .. })
        ));
    }

    #[test]
    fn load_from_file_missing_names_the_file() {
        let ctx = XFlashDaCtx::new(
            0x1000A000, 0, 0x40000000, 0x80000, 0x100000, 0x100000, 0x1, true,
        );
        let result = XFlashExtension::load_from_file("/no/existe/da_x.bin", ctx);
        assert!(matches!(result, Err(DaExtError::BinaryMissing { .. })));
        if let Err(error) = result {
            let text = error.to_string();
            assert!(text.contains("da_x.bin"));
            assert!(text.contains("/no/existe/da_x.bin"));
        }
    }

    #[test]
    fn v6_variant_selection() {
        // Contenedor sintético: magic + relleno, offsets y
        // longitudes (campo = real ∓ 8), variante ARM en
        // 40..56 y ARM64 en 64..72.
        let mut container = vec![0u8; 72];
        container[..11].copy_from_slice(V6_PAYLOAD_MAGIC);
        put_u32_le(&mut container, 16, 32); // ARM7 off 40
        put_u32_le(&mut container, 20, 24); // ARM7 len 16
        put_u32_le(&mut container, 24, 56); // ARM64 off 64
        put_u32_le(&mut container, 28, 16); // ARM64 len 8
        for (i, byte) in container[40..56].iter_mut().enumerate() {
            *byte = i as u8;
        }
        for byte in container[64..72].iter_mut() {
            *byte = 0xAA;
        }
        let arm = select_v6_variant(&container, false);
        assert!(arm.is_ok());
        if let Ok(arm) = arm {
            assert_eq!(arm.len(), 16);
            assert_eq!(arm[0], 0);
            assert_eq!(arm[15], 15);
        }
        let arm64 = select_v6_variant(&container, true);
        assert!(arm64.is_ok());
        if let Ok(arm64) = arm64 {
            assert_eq!(arm64.len(), 8);
            assert_eq!(arm64[0], 0xAA);
        }
        // Magic malo, corto y rango fuera: error.
        let mut bad_magic = container.clone();
        bad_magic[0] = b'X';
        assert!(matches!(
            select_v6_variant(&bad_magic, false),
            Err(DaExtError::InvalidContainer { .. })
        ));
        assert!(matches!(
            select_v6_variant(&container[..20], false),
            Err(DaExtError::InvalidContainer { .. })
        ));
        let mut bad_range = container.clone();
        put_u32_le(&mut bad_range, 16, 0xFFFF0000);
        assert!(matches!(
            select_v6_variant(&bad_range, false),
            Err(DaExtError::InvalidContainer { .. })
        ));
    }

    #[test]
    fn patch_da2_with_extloader_bounds() {
        let mut da2 = vec![0u8; 64];
        let extloader = [0xAAu8; 16];
        assert!(patch_da2_with_extloader(&mut da2, &extloader, 32).is_ok());
        assert_eq!(da2[32], 0xAA);
        assert_eq!(da2[47], 0xAA);
        assert_eq!(da2[48], 0);
        // Fuera de rango: error, sin escribir nada.
        assert!(matches!(
            patch_da2_with_extloader(&mut da2, &extloader, 60),
            Err(DaExtError::PatchOutOfBounds { .. })
        ));
        assert_eq!(da2[60], 0);
    }

    fn write_temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "aleja-tool-test-ext-{name}-{}",
            std::process::id()
        ));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn v6_container() -> Vec<u8> {
        // Contenedor sintético: magic + relleno, offsets y
        // longitudes (campo = real ∓ 8), variante ARM en
        // 40..56 y ARM64 en 64..72 (igual que en
        // v6_variant_selection).
        let mut container = vec![0u8; 72];
        container[..11].copy_from_slice(V6_PAYLOAD_MAGIC);
        put_u32_le(&mut container, 16, 32); // ARM7 off 40
        put_u32_le(&mut container, 20, 24); // ARM7 len 16
        put_u32_le(&mut container, 24, 56); // ARM64 off 64
        put_u32_le(&mut container, 28, 16); // ARM64 len 8
        container
    }

    #[test]
    fn validate_extension_file_xflash() {
        // Con tabla PTRT al final: Ok.
        let mut patched = vec![0u8; 100];
        assert!(patch_xflash_pointer_table(&mut patched, &xflash_table()).is_ok());
        let path = write_temp_file("da-x-ok", &patched);
        let result = validate_extension_file(ExtensionKind::XFlash, path.to_str().unwrap());
        assert!(result.is_ok());
        if let Ok(summary) = result {
            assert!(summary.contains("da_x.bin OK, PTRT presente"));
        }
        let _ = std::fs::remove_file(&path);
        // Sin tabla: PointerTableMissing (es el caso del
        // da_x.bin estilo mtkclient, que usa otro protocolo
        // de extensiones y no vale para este host).
        let path = write_temp_file("da-x-plain", &[0u8; 100]);
        assert!(matches!(
            validate_extension_file(ExtensionKind::XFlash, path.to_str().unwrap()),
            Err(DaExtError::PointerTableMissing { .. })
        ));
        let _ = std::fs::remove_file(&path);
        // Más corto que la tabla: BinaryTooShort.
        let path = write_temp_file("da-x-short", &[0u8; 10]);
        assert!(matches!(
            validate_extension_file(ExtensionKind::XFlash, path.to_str().unwrap()),
            Err(DaExtError::BinaryTooShort { .. })
        ));
        let _ = std::fs::remove_file(&path);
        // Ausente: BinaryMissing.
        assert!(matches!(
            validate_extension_file(ExtensionKind::XFlash, "/no/existe/da_x.bin"),
            Err(DaExtError::BinaryMissing { .. })
        ));
    }

    #[test]
    fn validate_extension_file_xml() {
        // Contenedor v6 con las dos variantes: Ok.
        let container = v6_container();
        let path = write_temp_file("da-xml-ok", &container);
        let result = validate_extension_file(ExtensionKind::Xml, path.to_str().unwrap());
        assert!(result.is_ok());
        if let Ok(summary) = result {
            assert!(summary.contains("da_xml.bin OK"));
            assert!(summary.contains("ARM (16 bytes)"));
            assert!(summary.contains("ARM64 (8 bytes)"));
        }
        let _ = std::fs::remove_file(&path);
        // Magic malo: InvalidContainer.
        let mut bad = container.clone();
        bad[0] = b'X';
        let path = write_temp_file("da-xml-bad", &bad);
        assert!(matches!(
            validate_extension_file(ExtensionKind::Xml, path.to_str().unwrap()),
            Err(DaExtError::InvalidContainer { .. })
        ));
        let _ = std::fs::remove_file(&path);
        // Ausente: BinaryMissing.
        assert!(matches!(
            validate_extension_file(ExtensionKind::Xml, "/no/existe/da_xml.bin"),
            Err(DaExtError::BinaryMissing { .. })
        ));
    }

    #[test]
    fn validate_extension_file_real_shipped_files() {
        // Los ficheros reales de assets/mtk-da/ (los que
        // build.rs descarga) validan: da_x trae la tabla
        // PTRT y da_xml es un contenedor v6 con las dos
        // variantes. Es lo que el panel DA muestra por
        // defecto, así que si esto falla el panel reporta
        // error con los valores por defecto.
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let base = manifest.join("assets").join("mtk-da").join("payloads");
        let da_x = base.join("da_x.bin");
        let result = validate_extension_file(ExtensionKind::XFlash, da_x.to_str().unwrap());
        assert!(result.is_ok(), "da_x.bin real no valida: {result:?}");
        let da_xml = base.join("da_xml.bin");
        let result = validate_extension_file(ExtensionKind::Xml, da_xml.to_str().unwrap());
        assert!(result.is_ok(), "da_xml.bin real no valida: {result:?}");
    }
}
