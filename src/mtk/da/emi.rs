// mtk/da/emi.rs — Extracción del blob EMI del preloader y
// resultado de la configuración DRAM (DA legacy).
//
// La DA legacy devuelve el errorcode 0xBC3 cuando el equipo
// necesita configuración DRAM antes de seguir: sin la RAM
// externa configurada la DA no puede trabajar. El blob EMI
// (External Memory Interface) sale del preloader del equipo y
// se manda a la DA con ENABLE_DRAM (0xE8).
//
// Extracción verificada contra mtkclient
// `Library/DA/daconfig.py`, `m_extract_emi` / `extract_emi`
// (bkerler/mtkclient, GPL-3.0: solo referencia, reescrito aquí
// con funciones propias, sin copiar su código):
//   1. Buscar el marcador `4D 4D 4D 01 38 00 00 00` ("MMM\x01\x38...").
//      Si aparece: `mlen` = LE u32 en +0x20, `siglen` = LE u32 en
//      +0x2C; quedarse con los primeros `mlen - siglen` bytes.
//      `dramsize` = LE u32 de los últimos 4 bytes; si es 0,
//      quitar los últimos 0x800 bytes y releerlo. El EMI es
//      `data[-dramsize-4:-4]`.
//   2. Buscar `MTK_BLOADER_INFO_v`. Si no está, no hay EMI.
//      Si está en el offset 0 y el modo es XFlash, el EMI es
//      el blob entero y la versión son los 2 bytes ASCII
//      decimales que siguen a la cadena. Si no, buscar
//      `MTK_BIN`: el EMI empieza 0xC bytes después de esa
//      cadena y la versión se lee igual (2 bytes ASCII tras
//      `MTK_BLOADER_INFO_v`).
//
// Diferencias defensivas frente a mtkclient (que confía en el
// preloader): si el marcador está pero `mlen < siglen`, los
// offsets se salen del fichero o `dramsize` sigue siendo 0 tras
// el fallback, se devuelve `None` en vez de recortar a ciegas
// (en Python un índice negativo recorta por el final, y un
// `dramsize` 0 deja el EMI vacío). Un `None` aquí nunca escribe
// nada: el flujo DRAM devuelve un error claro.
//
// Parseo del contenido del EMI (`EmiSettings`, debajo):
// mtkclient NUNCA interpreta el blob — lo manda opaco a la DA
// (`dalegacy_lib.py` `set_stage2_config`, `xflash_lib.py`
// `send_emi`). El contenido es el array `EMI_SETTINGS` del
// preloader de MediaTek (generado por `emigen` a partir de
// `custom_MemoryDevice.h`): una entrada por cada combinación
// eMMC+DRAM que trae el equipo. El layout de 160 bytes por
// entrada está verificado contra el preloader real del
// A125U1 (MT6765, `preloader.img` de su BL, `emiver` 35):
// 10 entradas de 0xA0 bytes, con el mismo orden de campos
// del ejemplo MT6735 de `custom_Emi.h` (sub_version, TYPE,
// longitud de chequeo del ID, longitud del FW, NAND_EMMC_ID,
// FW_ID, EMI_CONA_VAL y registros DRAMC) y con los valores
// `EMI_CONA 0xF053F154`, `EMI_CONH 0x44440003` y `EMI_CONF
// 0x00421000` en los mismos offsets que los `sdram_params`
// de coreboot para MT8183. Los huecos que en ese blob son
// cero o cuyo significado no se pudo verificar (+0x30..0x4C,
// +0x7C, +0x80..0x94, +0x98, +0x9C) se exponen en crudo, sin
// inventarles nombre. Un blob cuya longitud no es múltiplo
// de 160 o cuyas entradas no pasan la validación se rechaza
// con `EmiError` en vez de interpretarse a ciegas: otras
// generaciones (p. ej. MT6735, `emiver` 0x0C/0x0D) usan
// entradas de otro tamaño y quedan pendientes de verificar.

use std::fmt;

/// Marcador "MMM" del encabezado del preloader firmado.
pub const EMI_MARKER: [u8; 8] = [0x4D, 0x4D, 0x4D, 0x01, 0x38, 0x00, 0x00, 0x00];

/// Cadena que marca la versión del EMI en el preloader.
pub const EMI_BLOADER_INFO: &[u8] = b"MTK_BLOADER_INFO_v";

/// Cadena tras la que empieza el EMI en el preloader.
pub const EMI_MTK_BIN: &[u8] = b"MTK_BIN";

/// Offset del EMI tras `MTK_BIN` (mtkclient: `find + 0xC`,
/// medido desde el INICIO de la cadena, no desde su final:
/// "MTK_BIN" mide 7 bytes, así que entre el final de la
/// cadena y el EMI quedan 5 bytes).
pub const EMI_MTK_BIN_OFFSET: usize = 0xC;

/// Tamaño que se descarta del final cuando `dramsize` es 0
/// (mtkclient: `data[:-0x800]`).
pub const EMI_DRAMSIZE_FALLBACK_TRIM: usize = 0x800;

/// Blob EMI extraído de un preloader: la versión (`emiver`,
/// p. ej. 0x0F, 0x0C, 0x00) decide el framing del envío a la
/// DA, y `data` son los bytes EMI tal cual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmiBlob {
    pub version: u32,
    pub data: Vec<u8>,
}

/// Busca `needle` en `haystack` y devuelve su primer offset.
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Lee un LE u32 en `offset`; `None` si no hay 4 bytes.
fn read_u32_le_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Lee el LE u32 de los últimos 4 bytes; `None` si faltan.
fn read_u32_le_last(data: &[u8]) -> Option<u32> {
    let start = data.len().checked_sub(4)?;
    read_u32_le_at(data, start)
}

/// Lee la versión del EMI: 2 bytes ASCII decimales tras
/// `MTK_BLOADER_INFO_v`, sin los NUL de relleno (mtkclient:
/// `int(...rstrip(b"\x00"))`). `None` si no son dígitos.
fn parse_emi_version(data: &[u8], offset: usize) -> Option<u32> {
    let raw = data.get(offset..offset + 2)?;
    let mut value: u32 = 0;
    let mut digits = 0;
    for &byte in raw {
        if byte == 0 {
            break;
        }
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
        digits += 1;
    }
    if digits == 0 {
        return None;
    }
    Some(value)
}

/// Extrae el blob EMI de un preloader en memoria.
///
/// `for_xflash` es el `damode == XFLASH` de mtkclient: solo
/// cuando el marcador `MTK_BLOADER_INFO_v` está en el offset 0
/// Y el modo es XFlash se devuelve el blob entero; en legacy
/// (o con el marcador en otro offset) se busca `MTK_BIN`.
///
/// Devuelve `None` si el preloader no trae EMI o si el formato
/// está malformado (ver la nota de cabecera: mejor `None` que
/// un blob recortado a ciegas).
pub fn extract_emi(preloader: &[u8], for_xflash: bool) -> Option<EmiBlob> {
    let mut data: &[u8] = preloader;
    // Paso 1: marcador "MMM" (opcional: sin él se trabaja
    // sobre el preloader entero, como hace mtkclient).
    if let Some(idx) = find_subslice(data, &EMI_MARKER) {
        let slice = &data[idx..];
        let mlen = read_u32_le_at(slice, 0x20)?;
        let siglen = read_u32_le_at(slice, 0x2C)?;
        let end = (mlen as usize).checked_sub(siglen as usize)?;
        let slice = &slice[..end.min(slice.len())];
        let mut dramsize = read_u32_le_last(slice)?;
        let mut slice = slice;
        if dramsize == 0 {
            slice = slice.get(..slice.len().checked_sub(EMI_DRAMSIZE_FALLBACK_TRIM)?)?;
            dramsize = read_u32_le_last(slice)?;
        }
        if dramsize == 0 {
            return None;
        }
        let start = slice.len().checked_sub(dramsize as usize + 4)?;
        data = &slice[start..slice.len() - 4];
    }
    // Paso 2: versión y cuerpo del EMI.
    let idx = find_subslice(data, EMI_BLOADER_INFO)?;
    if idx == 0 && for_xflash {
        let version = parse_emi_version(data, idx + EMI_BLOADER_INFO.len())?;
        return Some(EmiBlob {
            version,
            data: data.to_vec(),
        });
    }
    let bin_idx = find_subslice(data, EMI_MTK_BIN)?;
    let emi_start = bin_idx.checked_add(EMI_MTK_BIN_OFFSET)?;
    let emi = data.get(emi_start..)?;
    let version = parse_emi_version(data, idx + EMI_BLOADER_INFO.len())?;
    Some(EmiBlob {
        version,
        data: emi.to_vec(),
    })
}

/// Invierte cada u32 del `draminfo` de 16 bytes, como hace
/// mtkclient antes de registrarlo (`draminfo[:4][::-1] + ...`).
/// La forma invertida es la que aparece en los logs de
/// mtkclient ("DRAM config needed for: ...") y la que se usa
/// para buscar el preloader.
pub fn reverse_dram_info(dram_info: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (chunk, target) in dram_info.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        target[0] = chunk[3];
        target[1] = chunk[2];
        target[2] = chunk[1];
        target[3] = chunk[0];
    }
    out
}

/// Los dos identificadores de 9 bytes con los que mtkclient
/// busca el preloader que corresponde al equipo: los primeros
/// 9 bytes del `draminfo` tal cual (`[0]`) y los primeros 9
/// bytes de la forma invertida (`[1]`).
pub fn dram_match_keys(dram_info: &[u8; 16]) -> ([u8; 9], [u8; 9]) {
    let reversed = reverse_dram_info(dram_info);
    let mut raw = [0u8; 9];
    let mut reversed_key = [0u8; 9];
    raw.copy_from_slice(&dram_info[..9]);
    reversed_key.copy_from_slice(&reversed[..9]);
    (raw, reversed_key)
}

/// Hex en minúsculas, sin espacios, del `draminfo` invertido
/// (el formato del log de mtkclient).
pub fn format_dram_id(dram_info: &[u8; 16]) -> String {
    let reversed = reverse_dram_info(dram_info);
    let mut out = String::with_capacity(32);
    for byte in reversed {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Resultado del intercambio ENABLE_DRAM: lo que la DA
/// devuelve tras aceptar la configuración (mtkclient
/// `set_stage2_config`: `M_EXT_RAM_*`). `ret` debe ser 0;
/// `ram_type` 0x02 = HW_RAM_DRAM; `chip_select` 0x00 = CS_0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DramConfig {
    /// Checksum BE u16 que devuelve la DA tras recibir el EMI
    /// (mtkclient solo lo registra; aquí se guarda para
    /// depurar, no se valida).
    pub checksum: u16,
    /// `M_EXT_RAM_RET`: 0 = S_DONE.
    pub ret: u32,
    /// `M_EXT_RAM_TYPE`: 0x02 = HW_RAM_DRAM.
    pub ram_type: u8,
    /// `M_EXT_RAM_CHIP_SELECT`: 0x00 = CS_0.
    pub chip_select: u8,
    /// `M_EXT_RAM_SIZE`: tamaño de la RAM en bytes.
    pub size: u64,
}

/// Tamaño de una entrada `EMI_SETTINGS` en el layout
/// verificado (160 bytes; ver la nota de cabecera).
pub const EMI_ENTRY_SIZE: usize = 0xA0;

/// Longitud del identificador eMMC (`NAND_EMMC_ID`) dentro
/// de una entrada: los 15 primeros bytes del CID eMMC (sin
/// el CRC final).
pub const EMI_EMMC_ID_LEN: usize = 15;

/// Longitud del identificador de firmware (`FW_ID`) dentro
/// de una entrada.
pub const EMI_FW_ID_LEN: usize = 8;

/// Tipo de DRAM del campo `TYPE` de una entrada EMI
/// (`emigen`: 0x0202 = LPDDR3 en el ejemplo MT6735 de
/// `custom_Emi.h`; 0x0206 = LPDDR4X en el blob real del
/// A125U1/MT6765). Los valores no verificados se conservan
/// tal cual en `Unknown` en vez de adivinarles un nombre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DramType {
    Lpddr3,
    Lpddr4x,
    Unknown(u32),
}

impl DramType {
    /// Interpreta el `TYPE` en crudo de una entrada.
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            0x0202 => DramType::Lpddr3,
            0x0206 => DramType::Lpddr4x,
            other => DramType::Unknown(other),
        }
    }

    /// El valor en crudo del que se construyó.
    pub fn raw(self) -> u32 {
        match self {
            DramType::Lpddr3 => 0x0202,
            DramType::Lpddr4x => 0x0206,
            DramType::Unknown(raw) => raw,
        }
    }
}

/// Error al interpretar un blob EMI como entradas
/// `EMI_SETTINGS` (ver `EmiSettings::parse`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmiError {
    /// El blob no trae ningún byte.
    Empty,
    /// La longitud no es múltiplo del tamaño de entrada
    /// (otra generación con entradas de otro tamaño, o blob
    /// recortado): no se puede trocear en entradas.
    BadLength { len: usize, entry_size: usize },
    /// Una entrada no trae `sub_version` 1 (el único
    /// layout verificado).
    InvalidSubVersion { entry: usize, sub_version: u32 },
    /// El `TYPE` de una entrada es 0 (sin inicializar).
    InvalidDramType { entry: usize, dram_type: u32 },
    /// La longitud de chequeo del ID eMMC no cabe en el
    /// campo `NAND_EMMC_ID` (debe ser 1..=15).
    InvalidIdCheckLen { entry: usize, id_check_len: u32 },
    /// La longitud del FW no cabe en el campo `FW_ID`
    /// (debe ser <= 8).
    InvalidFwLen { entry: usize, fw_len: u32 },
    /// Ningún rango de la entrada tiene tamaño (una
    /// entrada sin DRAM no tiene sentido).
    NoDram { entry: usize },
}

impl fmt::Display for EmiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EmiError::Empty => write!(f, "EMI blob is empty"),
            EmiError::BadLength { len, entry_size } => write!(
                f,
                "EMI blob length {len} is not a multiple of the entry size {entry_size}"
            ),
            EmiError::InvalidSubVersion {
                entry,
                sub_version,
            } => write!(
                f,
                "EMI entry {entry} has unsupported sub_version {sub_version} (expected 1)"
            ),
            EmiError::InvalidDramType { entry, dram_type } => write!(
                f,
                "EMI entry {entry} has invalid DRAM type 0x{dram_type:08x}"
            ),
            EmiError::InvalidIdCheckLen {
                entry,
                id_check_len,
            } => write!(
                f,
                "EMI entry {entry} has invalid eMMC id check length {id_check_len} (expected 1..=15)"
            ),
            EmiError::InvalidFwLen { entry, fw_len } => write!(
                f,
                "EMI entry {entry} has invalid FW length {fw_len} (expected <= 8)"
            ),
            EmiError::NoDram { entry } => {
                write!(f, "EMI entry {entry} has no DRAM rank with a size")
            }
        }
    }
}

impl std::error::Error for EmiError {}

/// Una entrada `EMI_SETTINGS` del blob: la configuración
/// DRAM para una combinación concreta de eMMC + DRAM. Todos
/// los enteros son LE, como los escribe `emigen` en el
/// preloader. Offsets dentro de la entrada de 160 bytes
/// (verificados contra el blob real del A125U1/MT6765).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmiEntry {
    /// +0x00: sub_version (1 en el layout verificado).
    pub sub_version: u32,
    /// +0x04: TYPE en crudo (p. ej. 0x0206).
    pub dram_type_raw: u32,
    /// +0x04: TYPE interpretado.
    pub dram_type: DramType,
    /// +0x08: cuántos bytes de `emmc_id` identifican la
    /// pieza (9 en el blob real: MID + OID + nombre).
    pub id_check_len: u32,
    /// +0x0C: longitud del FW que se comprueba (0 en el
    /// blob real: no se comprueba FW).
    pub fw_len: u32,
    /// +0x10: `NAND_EMMC_ID`, 15 bytes = CID eMMC sin el
    /// CRC final (MID, OID, nombre de producto, revisión,
    /// serie, fecha).
    pub emmc_id: [u8; EMI_EMMC_ID_LEN],
    /// +0x1F: `FW_ID`, 8 bytes (ceros en el blob real).
    pub fw_id: [u8; EMI_FW_ID_LEN],
    /// +0x28: `EMI_CONA_VAL`.
    pub emi_cona: u32,
    /// +0x2C: `EMI_CONH_VAL`.
    pub emi_conh: u32,
    /// +0x30..0x4C: 8 u32 en crudo (ceros en el blob real;
    /// huecos de registros DRAMC de esta generación, sin
    /// nombre verificado).
    pub reserved_0x30: [u32; 8],
    /// +0x50..0x70: tamaño de cada rango DRAM en bytes
    /// (`DRAM_RANK_SIZE[4]`, u64 LE por rango; 0 = rango
    /// ausente).
    pub rank_size: [u64; 4],
    /// +0x70: `EMI_CONF_VAL`.
    pub emi_conf: u32,
    /// +0x74/0x78: `CHN_EMI_CONA_VAL` por canal (los dos
    /// canales llevan el mismo valor en el blob real).
    pub chn_emi_cona: [u32; 2],
    /// +0x7C: u32 en crudo (0 en el blob real salvo 2 en
    /// las entradas de rangos asimétricos; significado sin
    /// verificar).
    pub raw_0x7c: u32,
    /// +0x80..0x94: 6 u32 en crudo (ceros en el blob real).
    pub reserved_0x80: [u32; 6],
    /// +0x98: u32 en crudo (1 en las entradas Samsung,
    /// 6 en la Hynix y 0xFF en las Micron del blob real;
    /// significado sin verificar).
    pub raw_0x98: u32,
    /// +0x9C: u32 en crudo (0 en el blob real).
    pub reserved_0x9c: u32,
}

/// Lee un LE u64 en `offset`; `None` si no hay 8 bytes.
fn read_u64_le_at(data: &[u8], offset: usize) -> Option<u64> {
    let bytes = data.get(offset..offset + 8)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

impl EmiEntry {
    /// Interpreta una entrada de `EMI_ENTRY_SIZE` bytes.
    /// `index` es solo para los errores (qué entrada del
    /// blob falló).
    pub fn parse(data: &[u8], index: usize) -> Result<Self, EmiError> {
        let entry = data.get(..EMI_ENTRY_SIZE).ok_or(EmiError::BadLength {
            len: data.len(),
            entry_size: EMI_ENTRY_SIZE,
        })?;
        let sub_version = read_u32_le_at(entry, 0x00).unwrap_or(0);
        if sub_version != 1 {
            return Err(EmiError::InvalidSubVersion {
                entry: index,
                sub_version,
            });
        }
        let dram_type_raw = read_u32_le_at(entry, 0x04).unwrap_or(0);
        if dram_type_raw == 0 {
            return Err(EmiError::InvalidDramType {
                entry: index,
                dram_type: dram_type_raw,
            });
        }
        let id_check_len = read_u32_le_at(entry, 0x08).unwrap_or(0);
        if id_check_len == 0 || id_check_len as usize > EMI_EMMC_ID_LEN {
            return Err(EmiError::InvalidIdCheckLen {
                entry: index,
                id_check_len,
            });
        }
        let fw_len = read_u32_le_at(entry, 0x0C).unwrap_or(0);
        if fw_len as usize > EMI_FW_ID_LEN {
            return Err(EmiError::InvalidFwLen {
                entry: index,
                fw_len,
            });
        }
        let mut emmc_id = [0u8; EMI_EMMC_ID_LEN];
        emmc_id.copy_from_slice(&entry[0x10..0x10 + EMI_EMMC_ID_LEN]);
        let mut fw_id = [0u8; EMI_FW_ID_LEN];
        fw_id.copy_from_slice(&entry[0x1F..0x1F + EMI_FW_ID_LEN]);
        let mut reserved_0x30 = [0u32; 8];
        for (i, slot) in reserved_0x30.iter_mut().enumerate() {
            *slot = read_u32_le_at(entry, 0x30 + i * 4).unwrap_or(0);
        }
        let mut rank_size = [0u64; 4];
        for (i, slot) in rank_size.iter_mut().enumerate() {
            *slot = read_u64_le_at(entry, 0x50 + i * 8).unwrap_or(0);
        }
        if rank_size.iter().all(|size| *size == 0) {
            return Err(EmiError::NoDram { entry: index });
        }
        let mut chn_emi_cona = [0u32; 2];
        for (i, slot) in chn_emi_cona.iter_mut().enumerate() {
            *slot = read_u32_le_at(entry, 0x74 + i * 4).unwrap_or(0);
        }
        let mut reserved_0x80 = [0u32; 6];
        for (i, slot) in reserved_0x80.iter_mut().enumerate() {
            *slot = read_u32_le_at(entry, 0x80 + i * 4).unwrap_or(0);
        }
        Ok(EmiEntry {
            sub_version,
            dram_type_raw,
            dram_type: DramType::from_raw(dram_type_raw),
            id_check_len,
            fw_len,
            emmc_id,
            fw_id,
            emi_cona: read_u32_le_at(entry, 0x28).unwrap_or(0),
            emi_conh: read_u32_le_at(entry, 0x2C).unwrap_or(0),
            reserved_0x30,
            rank_size,
            emi_conf: read_u32_le_at(entry, 0x70).unwrap_or(0),
            chn_emi_cona,
            raw_0x7c: read_u32_le_at(entry, 0x7C).unwrap_or(0),
            reserved_0x80,
            raw_0x98: read_u32_le_at(entry, 0x98).unwrap_or(0),
            reserved_0x9c: read_u32_le_at(entry, 0x9C).unwrap_or(0),
        })
    }

    /// Suma de los tamaños de los rangos DRAM, en bytes.
    pub fn total_size(&self) -> u64 {
        self.rank_size.iter().sum()
    }

    /// Cuántos rangos DRAM trae la entrada (los de tamaño
    /// distinto de cero).
    pub fn rank_count(&self) -> usize {
        self.rank_size.iter().filter(|size| **size != 0).count()
    }

    /// El identificador del fabricante eMMC (byte 0 del
    /// CID: 0x15 Samsung, 0x90 Hynix, 0x13 Micron en el
    /// blob real).
    pub fn emmc_manufacturer_id(&self) -> u8 {
        self.emmc_id[0]
    }

    /// Los bytes de `emmc_id` que identifican la pieza
    /// (los primeros `id_check_len` bytes).
    pub fn checked_emmc_id(&self) -> &[u8] {
        &self.emmc_id[..self.id_check_len as usize]
    }

    /// El nombre de producto del CID eMMC (bytes 3..9,
    /// 6 caracteres ASCII, p. ej. "DX68MB"); `None` si no
    /// son ASCII imprimible.
    pub fn emmc_product_name(&self) -> Option<&str> {
        let name = &self.emmc_id[3..9];
        if name.iter().all(|byte| byte.is_ascii_graphic()) {
            std::str::from_utf8(name).ok()
        } else {
            None
        }
    }

    /// Si esta entrada es la que corresponde al equipo que
    /// describe `dram_info` (los 16 bytes que manda la DA
    /// cuando pide configuración DRAM): el prefijo
    /// comprobado del ID eMMC coincide con los primeros
    /// bytes del `dram_info` tal cual o invertido por u32
    /// (las dos claves de `dram_match_keys`: la DA manda
    /// el CID y el preloader lo guarda en el otro orden
    /// según el chip).
    pub fn matches_dram_info(&self, dram_info: &[u8; 16]) -> bool {
        let checked = self.checked_emmc_id();
        let reversed = reverse_dram_info(dram_info);
        checked == &dram_info[..checked.len()] || checked == &reversed[..checked.len()]
    }
}

/// El contenido interpretado de un blob EMI: su versión
/// (`emiver`) y la lista de configuraciones DRAM que trae.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmiSettings {
    pub version: u32,
    pub entries: Vec<EmiEntry>,
}

impl EmiSettings {
    /// Interpreta el blob entero como entradas
    /// `EMI_SETTINGS` de `EMI_ENTRY_SIZE` bytes. Rechaza
    /// blobs vacíos, con longitud no múltiplo del tamaño
    /// de entrada, o con alguna entrada inválida (ver
    /// `EmiError`): mejor un error claro que una entrada
    /// interpretada a ciegas.
    pub fn parse(blob: &EmiBlob) -> Result<Self, EmiError> {
        if blob.data.is_empty() {
            return Err(EmiError::Empty);
        }
        if blob.data.len() % EMI_ENTRY_SIZE != 0 {
            return Err(EmiError::BadLength {
                len: blob.data.len(),
                entry_size: EMI_ENTRY_SIZE,
            });
        }
        let mut entries = Vec::with_capacity(blob.data.len() / EMI_ENTRY_SIZE);
        for (index, chunk) in blob.data.chunks_exact(EMI_ENTRY_SIZE).enumerate() {
            entries.push(EmiEntry::parse(chunk, index)?);
        }
        Ok(EmiSettings {
            version: blob.version,
            entries,
        })
    }

    /// La entrada que corresponde al equipo que describe
    /// `dram_info` (ver `EmiEntry::matches_dram_info`);
    /// `None` si el blob no trae ninguna para ese equipo.
    pub fn find_for_dram_info(&self, dram_info: &[u8; 16]) -> Option<&EmiEntry> {
        self.entries
            .iter()
            .find(|entry| entry.matches_dram_info(dram_info))
    }
}

impl EmiBlob {
    /// Interpreta el contenido del blob como entradas
    /// `EMI_SETTINGS` (ver `EmiSettings::parse`).
    pub fn parse_settings(&self) -> Result<EmiSettings, EmiError> {
        EmiSettings::parse(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Preloader sintético mínimo con marcador MMM, dramsize
    /// y bloque `MTK_BLOADER_INFO_v` + `MTK_BIN` (solo para
    /// probar el parseo, sin hardware).
    fn synthetic_preloader() -> Vec<u8> {
        // EMI real de 0x20 bytes.
        let emi: Vec<u8> = (0..0x20).map(|i| (0x40 + i) as u8).collect();
        // Cuerpo tras el marcador: BLOADER + versión "16" +
        // relleno + MTK_BIN + 0xC bytes + EMI + dramsize.
        let mut body: Vec<u8> = Vec::new();
        body.extend_from_slice(EMI_BLOADER_INFO);
        body.extend_from_slice(b"16");
        body.extend_from_slice(&[0u8; 4]);
        body.extend_from_slice(EMI_MTK_BIN);
        // El EMI empieza 0xC bytes después del INICIO de
        // "MTK_BIN" (mtkclient: find + 0xC): la cadena mide 7
        // bytes, así que el relleno entre su final y el EMI
        // son solo 5 bytes.
        body.extend_from_slice(&[0xAA; EMI_MTK_BIN_OFFSET - EMI_MTK_BIN.len()]);
        body.extend_from_slice(&emi);
        // dramsize (LE u32) al final: cubre el cuerpo entero
        // menos este campo, para que el recorte
        // `data[-dramsize-4:-4]` empiece en el BLOADER.
        let dramsize = body.len() as u32;
        body.extend_from_slice(&dramsize.to_le_bytes());
        // mlen = cabecera 0x30 + cuerpo; siglen = 0.
        let mlen = (body.len() + 0x30) as u32;
        let mut data: Vec<u8> = Vec::new();
        data.extend_from_slice(&EMI_MARKER);
        data.extend_from_slice(&[0u8; 0x20 - EMI_MARKER.len()]);
        data.extend_from_slice(&mlen.to_le_bytes()); // @0x20
        data.extend_from_slice(&[0u8; 8]); // @0x24..0x2C
        data.extend_from_slice(&0u32.to_le_bytes()); // siglen @0x2C
        data.extend_from_slice(&body);
        data
    }

    #[test]
    fn extract_emi_finds_mtk_bin_blob() {
        let preloader = synthetic_preloader();
        let emi = extract_emi(&preloader, false);
        assert!(emi.is_some(), "EMI must be extracted");
        let emi = emi.unwrap_or(EmiBlob {
            version: 0,
            data: Vec::new(),
        });
        assert_eq!(emi.version, 16);
        assert_eq!(emi.data.len(), 0x20);
        assert_eq!(emi.data[0], 0x40);
    }

    #[test]
    fn extract_emi_xflash_whole_blob_at_zero() {
        let mut data = Vec::new();
        data.extend_from_slice(EMI_BLOADER_INFO);
        data.extend_from_slice(b"20");
        data.extend_from_slice(&[0x55; 16]);
        let emi = extract_emi(&data, true);
        assert!(emi.is_some(), "XFlash mode must return the whole blob");
        let emi = emi.unwrap_or(EmiBlob {
            version: 0,
            data: Vec::new(),
        });
        assert_eq!(emi.version, 20);
        assert_eq!(emi.data, data);
        // En legacy, sin MTK_BIN, no hay EMI.
        assert!(extract_emi(&data, false).is_none());
    }

    #[test]
    fn extract_emi_rejects_garbage() {
        assert!(extract_emi(b"not a preloader", false).is_none());
        assert!(extract_emi(&[], false).is_none());
    }

    #[test]
    fn dram_id_reverses_each_u32() {
        let info: [u8; 16] = [
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E,
            0x0F, 0x10,
        ];
        assert_eq!(
            reverse_dram_info(&info),
            [
                0x04, 0x03, 0x02, 0x01, 0x08, 0x07, 0x06, 0x05, 0x0C, 0x0B, 0x0A, 0x09, 0x10, 0x0F,
                0x0E, 0x0D
            ]
        );
        assert_eq!(format_dram_id(&info), "04030201080706050c0b0a09100f0e0d");
        let (raw, reversed) = dram_match_keys(&info);
        assert_eq!(raw, [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09]);
        assert_eq!(
            reversed,
            [0x04, 0x03, 0x02, 0x01, 0x08, 0x07, 0x06, 0x05, 0x0C]
        );
    }

    /// Entrada 0 real del blob EMI del preloader del A125U1
    /// (MT6765, `preloader.img` de su BL, `emiver` 35):
    /// Samsung DX68MB, LPDDR4X, rangos de 1,5 + 1,5 GiB.
    /// Bytes literales del preloader, solo como fixture de
    /// lectura para el parseo (sin hardware). Verificada byte
    /// a byte contra el preloader.img del BL A125U1 (CXJ2):
    /// los bytes de los rangos iban 2 posiciones antes por
    /// un error de transcripción y se corrigieron (2026-12-07).
    const REAL_ENTRY_0: [u8; EMI_ENTRY_SIZE] = [
        0x01, 0x00, 0x00, 0x00, 0x06, 0x02, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x15, 0x01, 0x00, 0x44, 0x58, 0x36, 0x38, 0x4d, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x54, 0xf1, 0x53, 0xf0, 0x03,
        0x00, 0x33, 0x33, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x60, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x60, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x42, 0x00, 0x51, 0xf0, 0x33, 0x04,
        0x51, 0xf0, 0x33, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    /// Entrada 8 real del mismo blob: Micron G1J9R8, un
    /// solo rango de 4 GiB (el otro en 0). Verificada igual
    /// que la entrada 0 (el byte 0x01 del rango iba en 0x52
    /// y va en 0x54). El nombre es G1J9R8, no NG1J9R: el CID
    /// eMMC lleva MID (1) + OID (2) + nombre (6), así que el
    /// nombre empieza en emmc_id[3], como en la entrada 0
    /// ("DX68MB"); NG1J9R era leerlo desde [2].
    const REAL_ENTRY_8: [u8; EMI_ENTRY_SIZE] = [
        0x01, 0x00, 0x00, 0x00, 0x06, 0x02, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x13, 0x01, 0x4e, 0x47, 0x31, 0x4a, 0x39, 0x52, 0x38, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x01, 0x10, 0x01, 0x13,
        0x00, 0x88, 0x88, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x42, 0x00, 0x14, 0x00, 0x88, 0x04,
        0x14, 0x00, 0x88, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    /// Entrada sintética válida con el layout verificado
    /// (2 rangos de 2 GiB), para variar el ID eMMC y los
    /// campos que se quieran probar.
    fn synthetic_entry(emmc_id: [u8; EMI_EMMC_ID_LEN]) -> [u8; EMI_ENTRY_SIZE] {
        let mut entry = [0u8; EMI_ENTRY_SIZE];
        entry[0x00..0x04].copy_from_slice(&1u32.to_le_bytes());
        entry[0x04..0x08].copy_from_slice(&0x0206u32.to_le_bytes());
        entry[0x08..0x0C].copy_from_slice(&9u32.to_le_bytes());
        entry[0x10..0x10 + EMI_EMMC_ID_LEN].copy_from_slice(&emmc_id);
        entry[0x28..0x2C].copy_from_slice(&0xF053_F154u32.to_le_bytes());
        entry[0x2C..0x30].copy_from_slice(&0x4444_0003u32.to_le_bytes());
        entry[0x50..0x58].copy_from_slice(&0x8000_0000u64.to_le_bytes());
        entry[0x58..0x60].copy_from_slice(&0x8000_0000u64.to_le_bytes());
        entry[0x70..0x74].copy_from_slice(&0x0042_1000u32.to_le_bytes());
        entry[0x74..0x78].copy_from_slice(&0x0444_F051u32.to_le_bytes());
        entry[0x78..0x7C].copy_from_slice(&0x0444_F051u32.to_le_bytes());
        entry[0x98..0x9C].copy_from_slice(&1u32.to_le_bytes());
        entry
    }

    fn blob_of(entries: &[&[u8; EMI_ENTRY_SIZE]]) -> EmiBlob {
        let mut data = Vec::new();
        for entry in entries {
            data.extend_from_slice(entry.as_slice());
        }
        EmiBlob { version: 35, data }
    }

    #[test]
    fn parse_settings_reads_real_entries() {
        let settings = blob_of(&[&REAL_ENTRY_0, &REAL_ENTRY_8])
            .parse_settings()
            .expect("real entries must parse");
        assert_eq!(settings.version, 35);
        assert_eq!(settings.entries.len(), 2);

        let first = &settings.entries[0];
        assert_eq!(first.sub_version, 1);
        assert_eq!(first.dram_type_raw, 0x0206);
        assert_eq!(first.dram_type, DramType::Lpddr4x);
        assert_eq!(first.id_check_len, 9);
        assert_eq!(first.fw_len, 0);
        assert_eq!(
            first.emmc_id,
            [
                0x15, 0x01, 0x00, 0x44, 0x58, 0x36, 0x38, 0x4d, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00
            ]
        );
        assert_eq!(first.fw_id, [0u8; EMI_FW_ID_LEN]);
        assert_eq!(first.emi_cona, 0xF053_F154);
        assert_eq!(first.emi_conh, 0x3333_0003);
        assert_eq!(first.reserved_0x30, [0u32; 8]);
        assert_eq!(first.rank_size, [0x6000_0000, 0x6000_0000, 0, 0]);
        assert_eq!(first.total_size(), 0xC000_0000);
        assert_eq!(first.rank_count(), 2);
        assert_eq!(first.emi_conf, 0x0042_1000);
        assert_eq!(first.chn_emi_cona, [0x0433_F051, 0x0433_F051]);
        assert_eq!(first.raw_0x7c, 0);
        assert_eq!(first.reserved_0x80, [0u32; 6]);
        assert_eq!(first.raw_0x98, 1);
        assert_eq!(first.reserved_0x9c, 0);
        assert_eq!(first.emmc_manufacturer_id(), 0x15);
        assert_eq!(
            first.checked_emmc_id(),
            [0x15, 0x01, 0x00, 0x44, 0x58, 0x36, 0x38, 0x4d, 0x42]
        );
        assert_eq!(first.emmc_product_name(), Some("DX68MB"));

        let second = &settings.entries[1];
        assert_eq!(second.dram_type, DramType::Lpddr4x);
        assert_eq!(second.emi_cona, 0x0110_0114);
        assert_eq!(second.emi_conh, 0x8888_0013);
        assert_eq!(second.rank_size, [0x1_0000_0000, 0, 0, 0]);
        assert_eq!(second.total_size(), 0x1_0000_0000);
        assert_eq!(second.rank_count(), 1);
        assert_eq!(second.chn_emi_cona, [0x0488_0014, 0x0488_0014]);
        assert_eq!(second.raw_0x98, 0xFF);
        assert_eq!(second.emmc_manufacturer_id(), 0x13);
        assert_eq!(second.emmc_product_name(), Some("G1J9R8"));
    }

    #[test]
    fn parse_settings_reads_ten_entries() {
        // El blob real del A125U1 trae 10 entradas: el
        // parseo tiene que trocearlas todas.
        let mut entries: Vec<[u8; EMI_ENTRY_SIZE]> = Vec::new();
        for i in 0..10u8 {
            let mut id = [0u8; EMI_EMMC_ID_LEN];
            id[0] = 0x15;
            id[1] = 0x01;
            id[3] = b'D';
            id[4] = b'X';
            id[5] = b'0' + i;
            id[6] = b'0';
            id[7] = b'0';
            id[8] = b'0';
            entries.push(synthetic_entry(id));
        }
        let refs: Vec<&[u8; EMI_ENTRY_SIZE]> = entries.iter().collect();
        let settings = blob_of(&refs)
            .parse_settings()
            .expect("10 entries must parse");
        assert_eq!(settings.entries.len(), 10);
        assert_eq!(settings.entries[9].emmc_product_name(), Some("DX9000"));
    }

    #[test]
    fn parse_settings_rejects_bad_blobs() {
        // Vacío.
        assert_eq!(
            EmiBlob {
                version: 35,
                data: Vec::new()
            }
            .parse_settings(),
            Err(EmiError::Empty)
        );
        // Longitud que no es múltiplo de 160.
        for len in [1, 100, 161, 320 + 1] {
            assert_eq!(
                EmiBlob {
                    version: 35,
                    data: vec![0u8; len],
                }
                .parse_settings(),
                Err(EmiError::BadLength {
                    len,
                    entry_size: EMI_ENTRY_SIZE
                }),
                "len {len} must be rejected"
            );
        }
        // 160 ceros: sub_version 0.
        assert_eq!(
            EmiBlob {
                version: 35,
                data: vec![0u8; EMI_ENTRY_SIZE],
            }
            .parse_settings(),
            Err(EmiError::InvalidSubVersion {
                entry: 0,
                sub_version: 0
            })
        );
        // El error dice qué entrada falló (la segunda).
        let mut data = synthetic_entry([0x15; EMI_EMMC_ID_LEN]).to_vec();
        let mut bad = synthetic_entry([0x15; EMI_EMMC_ID_LEN]);
        bad[0x00..0x04].copy_from_slice(&2u32.to_le_bytes());
        data.extend_from_slice(&bad);
        assert_eq!(
            EmiBlob { version: 35, data }.parse_settings(),
            Err(EmiError::InvalidSubVersion {
                entry: 1,
                sub_version: 2
            })
        );
    }

    #[test]
    fn parse_settings_rejects_invalid_fields() {
        let mut base = synthetic_entry([0x15; EMI_EMMC_ID_LEN]);
        // TYPE 0.
        let mut entry = base;
        entry[0x04..0x08].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            EmiEntry::parse(&entry, 0),
            Err(EmiError::InvalidDramType {
                entry: 0,
                dram_type: 0
            })
        );
        // id_check_len 0 y 16.
        for bad_len in [0u32, 16] {
            let mut entry = base;
            entry[0x08..0x0C].copy_from_slice(&bad_len.to_le_bytes());
            assert_eq!(
                EmiEntry::parse(&entry, 0),
                Err(EmiError::InvalidIdCheckLen {
                    entry: 0,
                    id_check_len: bad_len
                })
            );
        }
        // fw_len 9.
        let mut entry = base;
        entry[0x0C..0x10].copy_from_slice(&9u32.to_le_bytes());
        assert_eq!(
            EmiEntry::parse(&entry, 0),
            Err(EmiError::InvalidFwLen {
                entry: 0,
                fw_len: 9
            })
        );
        // Sin ningún rango con tamaño.
        base[0x50..0x70].fill(0);
        assert_eq!(
            EmiEntry::parse(&base, 0),
            Err(EmiError::NoDram { entry: 0 })
        );
    }

    #[test]
    fn find_for_dram_info_matches_raw_and_reversed() {
        let settings = blob_of(&[&REAL_ENTRY_0, &REAL_ENTRY_8])
            .parse_settings()
            .expect("real entries must parse");
        // draminfo tal cual: los 15 bytes del ID de la
        // entrada 0 + 1 byte (el CID completo son 16).
        let mut raw_info = [0u8; 16];
        raw_info[..15].copy_from_slice(&REAL_ENTRY_0[0x10..0x1F]);
        let found = settings.find_for_dram_info(&raw_info);
        assert!(found.is_some(), "raw draminfo must match entry 0");
        assert_eq!(found.unwrap().emmc_product_name(), Some("DX68MB"));
        // La misma identidad con cada u32 invertido (la
        // otra clave de dram_match_keys).
        let reversed_info = reverse_dram_info(&raw_info);
        let found = settings.find_for_dram_info(&reversed_info);
        assert!(found.is_some(), "reversed draminfo must match entry 0");
        assert_eq!(found.unwrap().emmc_product_name(), Some("DX68MB"));
        // La entrada 8 por su prefijo en crudo.
        let mut info8 = [0u8; 16];
        info8[..15].copy_from_slice(&REAL_ENTRY_8[0x10..0x1F]);
        let found = settings.find_for_dram_info(&info8);
        assert!(found.is_some(), "raw draminfo must match entry 8");
        assert_eq!(found.unwrap().emmc_product_name(), Some("G1J9R8"));
        // Otro equipo: ninguna entrada.
        assert!(settings.find_for_dram_info(&[0xEE; 16]).is_none());
    }

    #[test]
    fn dram_type_names_known_values() {
        assert_eq!(DramType::from_raw(0x0202), DramType::Lpddr3);
        assert_eq!(DramType::from_raw(0x0206), DramType::Lpddr4x);
        assert_eq!(DramType::from_raw(0x1234), DramType::Unknown(0x1234));
        assert_eq!(DramType::Lpddr3.raw(), 0x0202);
        assert_eq!(DramType::Lpddr4x.raw(), 0x0206);
        assert_eq!(DramType::Unknown(0x1234).raw(), 0x1234);
    }

    #[test]
    fn emmc_product_name_requires_ascii() {
        let mut entry = synthetic_entry([0x15; EMI_EMMC_ID_LEN]);
        entry[0x10 + 3..0x10 + 9].copy_from_slice(b"ABCDEF");
        let parsed = EmiEntry::parse(&entry, 0).expect("entry must parse");
        assert_eq!(parsed.emmc_product_name(), Some("ABCDEF"));
        entry[0x10 + 3] = 0xFF;
        let parsed = EmiEntry::parse(&entry, 0).expect("entry must parse");
        assert_eq!(parsed.emmc_product_name(), None);
    }

    #[test]
    fn emi_error_messages_name_the_problem() {
        assert!(EmiError::Empty.to_string().contains("empty"));
        assert!(EmiError::BadLength {
            len: 100,
            entry_size: EMI_ENTRY_SIZE
        }
        .to_string()
        .contains("100"));
        assert!(EmiError::InvalidSubVersion {
            entry: 3,
            sub_version: 2
        }
        .to_string()
        .contains("entry 3"));
    }
}
