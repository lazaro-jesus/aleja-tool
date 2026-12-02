// Parser del fichero DA (0x6C de cabecera + entradas por SoC con
// regiones DA1/DA2): con él se elige la región del hw_code que toca
// y se sacan sus bytes, su dirección de carga y su sig_len.

use crate::core::bulk_channel::ChannelError;
use crate::mtk::{da_file_kind, DaKind, DA_HEADER_LEN};

// ---------------------------------------------------------------------
// Parser del fichero DA.
// ---------------------------------------------------------------------

/// Magic de 2 bytes de cada entrada DA: los bytes `da da`
/// (u16 LE 0xDADA, como lee mtkclient). NO es el ASCII "DA".
pub const DA_ENTRY_MAGIC: [u8; 2] = [0xDA, 0xDA];
/// Magic u32 de la cabecera del fichero DA: los bytes
/// `99 88 66 22` en 0x64, leídos como u32 little-endian
/// (0x22668899). El valor 0x99886622 que había aquí era la
/// misma secuencia leída al revés (big-endian) y rechazaba
/// todos los DA reales. Verificado 2026-11-29 contra 81
/// contenedores DA reales (7 en mtk-da, 3 en
/// umtmtk2-da-check y 71 en assets/mtk-da/da): todos traen
/// `99 88 66 22` en 0x64, sin excepciones. (Los .bin que no
/// son contenedores DA — brom_defuse, da_x/da_xml,
/// extloader, hakujoudai, sla_xml — no llevan esta cabecera
/// y no cuentan; ver el test real_da_v6_header_bytes_parse.)
pub const DA_FILE_MAGIC: u32 = 0x22668899;
/// Tamaño de una entrada DA en ficheros legacy.
pub const DA_ENTRY_SIZE_LEGACY: usize = 0xD8;
/// Tamaño de una entrada DA en ficheros XFlash/XML.
pub const DA_ENTRY_SIZE_XFLASH: usize = 0xDC;
/// Máximo de entradas SoC que se aceptan en un fichero DA.
pub const DA_MAX_SOC_ENTRIES: usize = 64;
/// Máximo de regiones por entrada (la tabla cabe 10 como mucho,
/// hacc src/da.rs MAX_REGIONS).
pub const DA_MAX_REGIONS: usize = 10;
/// Tamaño de cada región en la tabla de regiones: 5 dwords
/// (20 bytes, mtkclient EntryRegion). NO 0x20: con 32 bytes
/// la región 1 se leía en 0x34 en vez de 0x28 y la DA2 salía
/// de offsets y longitudes falsos.
pub const DA_REGION_SIZE: usize = 20;

/// Cabecera del fichero DA (0x6C bytes).
#[derive(Debug, Clone)]
pub struct DaFileHeader {
    /// ID del fichero (p. ej. "MTK_AllInOne_DA_v3" o "MTK_DA_v6").
    pub file_id: String,
    /// Versión del fichero (suele ser 4).
    pub version: u32,
    /// Magic de la cabecera (siempre 0x22668899).
    pub da_magic: u32,
    /// Cuántas entradas SoC trae el fichero.
    pub soc_count: u32,
}

/// Una región de una entrada DA (20 bytes en la tabla).
#[derive(Debug, Clone, Copy)]
pub struct DaRegion {
    /// Offset en el fichero donde empieza la región.
    pub file_offset: u32,
    /// Longitud de la región, firma incluida.
    pub length: u32,
    /// Dirección donde se carga la región en el equipo.
    pub load_address: u32,
    /// Longitud sin la firma (length - sig_len).
    pub region_length: u32,
    /// Longitud de la firma que va al final de los datos.
    pub sig_len: u32,
}

/// Una entrada DA: un SoC con sus regiones.
#[derive(Debug, Clone)]
pub struct DaEntry {
    /// Código de la entrada (dacode de mtkclient, p. ej.
    /// 0x6765 = MT6765). NO es el hw_code BROM (0x0766 para
    /// el MT6765): para buscar por hw_code BROM usa
    /// find_entry_for_brom_hw_code, que traduce con la tabla
    /// de chips.
    pub hw_code: u16,
    /// Subcódigo del chip (0 en entradas V3: no existe).
    pub hw_sub_code: u16,
    /// Versión del hardware.
    pub hw_version: u16,
    /// Versión del software (V3: 0x06; V4: 0x08).
    pub sw_version: u16,
    /// Índice de la región DA1 en el fichero, según mtkclient.
    /// Se guarda tal cual viene, por referencia: NO decide la
    /// DA1 (solo lo usa un camino secundario legacy,
    /// stage1 = entry_region_index). Ver DaEntry::da1_index.
    pub entry_region_index: u16,
    /// Regiones de la entrada (0 loader, 1 DA1, 2 DA2; con
    /// region_count == 2 son 0 DA1 y 1 DA2).
    pub regions: Vec<DaRegion>,
}

impl DaEntry {
    /// Índice de la región DA1: la 1 cuando hay 3 o más
    /// regiones, la 0 si hay 2 o menos. mtkclient usa siempre
    /// `region[1]` en los caminos principales (XFlash
    /// `xflash_lib.py`, XML `xml_lib.py`, legacy
    /// `dalegacy_lib.py`); la región 0 es el loader/stub. En
    /// MTK_DA_V5.bin la entrada MT6765 trae
    /// entry_region_index = 0 y la región 0 tiene sig_len 0,
    /// con lo que el BROM con DAA rechazaba la subida con
    /// 0x1D15 (DA_SIG_LEN_IS_ZERO_AND_DAA_ACTIVE).
    pub fn da1_index(&self) -> usize {
        if self.regions.len() > 2 {
            1
        } else {
            0
        }
    }

    /// Índice de la región DA2: la 2 cuando hay 3 o más
    /// regiones, la 1 si hay 2 (sin DA2 si hay 1: da2_bytes
    /// devuelve None).
    pub fn da2_index(&self) -> usize {
        if self.regions.len() > 2 {
            2
        } else {
            1
        }
    }
}

/// Un fichero DA parseado: cabecera + entradas por SoC.
/// No guarda los datos: las regiones se sacan del fichero
/// original con region_bytes().
#[derive(Debug, Clone)]
pub struct DaFile {
    pub header: DaFileHeader,
    pub entries: Vec<DaEntry>,
}

fn read_u16_le(data: &[u8], offset: usize) -> Result<u16, ChannelError> {
    let bytes = data.get(offset..offset + 2).ok_or_else(|| {
        ChannelError::Protocol(format!("DA file truncated at offset 0x{offset:04x}"))
    })?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32_le(data: &[u8], offset: usize) -> Result<u32, ChannelError> {
    let bytes = data.get(offset..offset + 4).ok_or_else(|| {
        ChannelError::Protocol(format!("DA file truncated at offset 0x{offset:04x}"))
    })?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Parsea un fichero DA completo (MTK_AllInOne_DA.bin y compañía).
/// Valida el magic, la versión, el magic 0x22668899, el número de
/// SoC y cada entrada (magic 0xDADA, regiones dentro del fichero).
/// Detecta el tamaño de entrada de un fichero DA probando los
/// dos strides contra los bytes reales: el bueno es el que
/// deja el magic DADA al inicio de la entrada 1 (y la 2 si
/// la hay). Con una sola entrada no hay segunda que probar y
/// se usa el file_id ("v6"/"AllInOne" -> 0xDC, resto ->
/// 0xD8). Si ningún stride cuadra, se devuelve el del
/// file_id y el chequeo de magic de la entrada 1 dará el
/// error.
fn detect_entry_size(data: &[u8], soc_count: usize, file_id: &str) -> usize {
    if soc_count > 1 {
        for stride in [DA_ENTRY_SIZE_XFLASH, DA_ENTRY_SIZE_LEGACY] {
            let mut ok = true;
            for i in 1..soc_count.min(3) {
                let base = DA_HEADER_LEN + i * stride;
                if base + 2 > data.len() || data[base..base + 2] != DA_ENTRY_MAGIC {
                    ok = false;
                    break;
                }
            }
            if ok {
                return stride;
            }
        }
    }
    if file_id.contains("v6") || file_id.contains("AllInOne") {
        DA_ENTRY_SIZE_XFLASH
    } else {
        DA_ENTRY_SIZE_LEGACY
    }
}

/// Layout de una entrada DA: dónde van entry_region_index,
/// region_count y la tabla de regiones (ver
/// detect_entry_layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryLayout {
    /// Layout nuevo: sw_version en 0x08, entry_region_index
    /// en 0x10, region_count en 0x12, regiones en 0x14.
    New,
    /// Layout viejo (old_ldr en mtkclient): sin sw_version,
    /// entry_region_index en 0x0C, region_count en 0x0E,
    /// regiones en 0x10.
    Old,
}

impl EntryLayout {
    fn entry_region_index_off(self) -> usize {
        match self {
            EntryLayout::New => 0x10,
            EntryLayout::Old => 0x0C,
        }
    }

    fn region_count_off(self) -> usize {
        match self {
            EntryLayout::New => 0x12,
            EntryLayout::Old => 0x0E,
        }
    }

    fn regions_base(self) -> usize {
        match self {
            EntryLayout::New => 0x14,
            EntryLayout::Old => 0x10,
        }
    }
}

/// Detecta el layout de una entrada DA probando los dos
/// contra los bytes: el bueno es el que da un region_count
/// en 1..=10 con regiones dentro del fichero (y +2 si la
/// región DA1 empieza por el magic "MMM" del loader). En
/// empate gana el nuevo, que es el caso común. El stride
/// (0xD8/0xDC) y el layout son independientes: un fichero
/// puede tener stride corto y layout nuevo.
fn detect_entry_layout(data: &[u8], entry: &[u8], entry_size: usize) -> EntryLayout {
    fn score(data: &[u8], entry: &[u8], entry_size: usize, layout: EntryLayout) -> i32 {
        let Ok(count) = read_u16_le(entry, layout.region_count_off()) else {
            return -1;
        };
        if count == 0 || count as usize > DA_MAX_REGIONS {
            return -1;
        }
        let mut points = 1;
        let base = layout.regions_base();
        for r in 0..count as usize {
            let rbase = base + r * DA_REGION_SIZE;
            if rbase + DA_REGION_SIZE > entry_size {
                return -1;
            }
            let (Ok(off), Ok(len)) = (
                read_u32_le(entry, rbase),
                read_u32_le(entry, rbase + 4),
            ) else {
                return -1;
            };
            if off == 0 || len == 0 {
                continue;
            }
            if (off as usize) + (len as usize) > data.len() {
                return -1;
            }
            points += 1;
        }
        // Bonus: la región entry_region_index empieza por
        // "MMM" (magic del loader MediaTek).
        if let Ok(index) = read_u16_le(entry, layout.entry_region_index_off()) {
            let rbase = base + (index as usize) * DA_REGION_SIZE;
            if rbase + DA_REGION_SIZE <= entry_size {
                if let Ok(off) = read_u32_le(entry, rbase) {
                    let off = off as usize;
                    if off + 3 <= data.len() && &data[off..off + 3] == b"MMM" {
                        points += 2;
                    }
                }
            }
        }
        points
    }

    let new_score = score(data, entry, entry_size, EntryLayout::New);
    let old_score = score(data, entry, entry_size, EntryLayout::Old);
    if old_score > new_score {
        EntryLayout::Old
    } else {
        EntryLayout::New
    }
}

pub fn parse_da_file(data: &[u8]) -> Result<DaFile, ChannelError> {
    if data.len() < DA_HEADER_LEN {
        return Err(ChannelError::Protocol(format!(
            "DA file too short: {} bytes",
            data.len()
        )));
    }
    let kind = da_file_kind(data);
    if kind == DaKind::Unknown {
        return Err(ChannelError::Protocol(
            "bad DA file magic: expected MTK_DOWNLOAD_AGENT or MTK_DA_v6".to_string(),
        ));
    }
    // ID del fichero: ASCII en 0x20..0x60, con NULs al final.
    let file_id_raw = &data[0x20..0x60];
    let file_id_end = file_id_raw
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(file_id_raw.len());
    let file_id = String::from_utf8_lossy(&file_id_raw[..file_id_end]).to_string();
    let version = read_u32_le(data, 0x60)?;
    let da_magic = read_u32_le(data, 0x64)?;
    if da_magic != DA_FILE_MAGIC {
        return Err(ChannelError::Protocol(format!(
            "bad DA file magic 0x{da_magic:08x} (expected 0x{DA_FILE_MAGIC:08x})"
        )));
    }
    let soc_count = read_u32_le(data, 0x68)?;
    if soc_count == 0 || soc_count as usize > DA_MAX_SOC_ENTRIES {
        return Err(ChannelError::Protocol(format!(
            "bad DA SoC count: {soc_count}"
        )));
    }
    // El tamaño de entrada NO se adivina por el file_id (el
    // file_id no lo dice: el DA de MDC Optima trae
    // "MDC OPTIMA_SECURE_DA_Bexruz19" y usa 0xDC; y hay V3
    // reales con 0xD8, como DA_PL_M6768_HONOR.bin y
    // DA_fogorow.bin). Se prueba: con más de una entrada, el
    // stride bueno es el que pone DADA al inicio de las
    // entradas 1 y 2 (0xDC primero, luego 0xD8). Con una sola
    // entrada no hay segunda que probar y se cae al file_id
    // ("v6"/"AllInOne" -> 0xDC, resto -> 0xD8), que acierta
    // en todos los de una entrada conocidos.
    let entry_size = detect_entry_size(data, soc_count as usize, &file_id);
    let mut entries = Vec::with_capacity(soc_count as usize);
    for i in 0..soc_count as usize {
        let base = DA_HEADER_LEN + i * entry_size;
        if base + entry_size > data.len() {
            return Err(ChannelError::Protocol(format!(
                "DA file truncated: entry {i} needs {entry_size} bytes at 0x{base:04x}"
            )));
        }
        let entry = &data[base..base + entry_size];
        if entry[0..2] != DA_ENTRY_MAGIC {
            return Err(ChannelError::Protocol(format!(
                "bad DA entry magic at 0x{base:04x}: expected 0xDADA"
            )));
        }
        // Layout de la entrada: dónde van entry_region_index,
        // region_count y la tabla de regiones. NO va ligado al
        // stride: hay ficheros con stride 0xD8 y layout nuevo
        // (regiones en 0x14), como DA_PL_M6768_HONOR.bin y
        // DA_fogorow.bin, y el layout viejo (regiones en 0x10,
        // old_ldr en mtkclient) solo se distingue probando los
        // dos contra los bytes (ver detect_entry_layout).
        let layout = detect_entry_layout(data, entry, entry_size);
        let hw_code = read_u16_le(entry, 0x02)?;
        // hw_sub_code (0x04) y hw_version (0x06) van en el
        // mismo sitio en los dos layouts (mtkclient los lee
        // antes de la rama old_ldr); solo sw_version (0x08)
        // falta en el layout viejo.
        let hw_sub_code = read_u16_le(entry, 0x04)?;
        let hw_version = read_u16_le(entry, 0x06)?;
        let sw_version = if layout == EntryLayout::New {
            read_u16_le(entry, 0x08)?
        } else {
            0
        };
        let entry_region_index = read_u16_le(entry, layout.entry_region_index_off())?;
        let region_count = read_u16_le(entry, layout.region_count_off())? as usize;
        let regions_base = layout.regions_base();
        if region_count == 0 || region_count > DA_MAX_REGIONS {
            return Err(ChannelError::Protocol(format!(
                "bad DA region count {region_count} in entry {i}"
            )));
        }
        // entry_region_index se guarda tal cual (con clamp si
        // viene fuera de rango), por referencia: la DA1/DA2 ya
        // no salen de aquí (ver DaEntry::da1_index: mtkclient
        // usa region[1]/region[2] en los caminos principales).
        let entry_region_index = if (entry_region_index as usize) < region_count {
            entry_region_index
        } else if region_count == 2 {
            0
        } else {
            1
        };
        let mut regions = Vec::with_capacity(region_count);
        for r in 0..region_count {
            let rbase = regions_base + r * DA_REGION_SIZE;
            if rbase + DA_REGION_SIZE > entry_size {
                return Err(ChannelError::Protocol(format!(
                    "DA region table overflows entry {i}"
                )));
            }
            regions.push(DaRegion {
                file_offset: read_u32_le(entry, rbase)?,
                length: read_u32_le(entry, rbase + 0x04)?,
                load_address: read_u32_le(entry, rbase + 0x08)?,
                region_length: read_u32_le(entry, rbase + 0x0c)?,
                sig_len: read_u32_le(entry, rbase + 0x10)?,
            });
        }
        entries.push(DaEntry {
            hw_code,
            hw_sub_code,
            hw_version,
            sw_version,
            entry_region_index,
            regions,
        });
    }
    Ok(DaFile {
        header: DaFileHeader {
            file_id,
            version,
            da_magic,
            soc_count,
        },
        entries,
    })
}

impl DaFile {
    /// Entrada del dacode que se pida (sin mirar el subcódigo).
    /// El parámetro es el dacode de la entrada, NO el hw_code
    /// BROM: para buscar por hw_code BROM usa
    /// find_entry_for_brom_hw_code.
    pub fn find_entry(&self, hw_code: u16) -> Option<&DaEntry> {
        self.entries.iter().find(|e| e.hw_code == hw_code)
    }

    /// Entrada para el hw_code BROM del equipo: traduce el
    /// hw_code BROM a dacode con la tabla de chips y busca la
    /// entrada con ese dacode. None si el chip no está en la
    /// tabla o si el fichero no trae entrada para él.
    pub fn find_entry_for_brom_hw_code(&self, brom_hw_code: u16) -> Option<&DaEntry> {
        let dacode = super::chips::dacode_for_brom_hw_code(brom_hw_code)?;
        self.find_entry(dacode)
    }

    /// Entrada del hw_code y subcódigo que se pidan.
    pub fn find_entry_sub(&self, hw_code: u16, hw_sub_code: u16) -> Option<&DaEntry> {
        self.entries
            .iter()
            .find(|e| e.hw_code == hw_code && e.hw_sub_code == hw_sub_code)
    }

    /// Bytes de una región del fichero original. `length` incluye
    /// la firma; usa region_length para los datos sin firma.
    pub fn region_bytes<'a>(&self, data: &'a [u8], region: &DaRegion) -> Option<&'a [u8]> {
        let start = region.file_offset as usize;
        let end = start.checked_add(region.length as usize)?;
        data.get(start..end)
    }

    /// Bytes de la región que se pida (0 loader, 1 DA1, 2 DA2).
    pub fn region_bytes_index<'a>(
        &self,
        data: &'a [u8],
        entry: &DaEntry,
        index: usize,
    ) -> Option<&'a [u8]> {
        let region = entry.regions.get(index)?;
        self.region_bytes(data, region)
    }

    /// Bytes de la DA1 de esta entrada: región 1 con 3 o más
    /// regiones (0 si hay 2 o menos; ver DaEntry::da1_index).
    pub fn da1_bytes<'a>(&self, data: &'a [u8], entry: &DaEntry) -> Option<&'a [u8]> {
        self.region_bytes_index(data, entry, entry.da1_index())
    }

    /// Bytes de la DA2 de esta entrada: región 2 con 3 o más
    /// regiones (1 si hay 2; ver DaEntry::da2_index).
    pub fn da2_bytes<'a>(&self, data: &'a [u8], entry: &DaEntry) -> Option<&'a [u8]> {
        self.region_bytes_index(data, entry, entry.da2_index())
    }

    /// Bytes del loader/stub (región 0) de esta entrada.
    pub fn loader_bytes<'a>(&self, data: &'a [u8], entry: &DaEntry) -> Option<&'a [u8]> {
        self.region_bytes_index(data, entry, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fichero DA sintético con el formato real: cabecera 0x6C
    /// + 1 entrada V4 (0xDC) con el dacode que se pida + 16
    /// bytes de DA1/DA2 al final (las 3 regiones apuntan a
    /// ellos). Sirve para probar el parser sin los binarios.
    fn synthetic_da_file(dacode: u16) -> Vec<u8> {
        let mut data = vec![0u8; 0x6c + 0xdc + 16];
        data[0..18].copy_from_slice(b"MTK_DOWNLOAD_AGENT");
        let file_id = b"MTK_AllInOne_DA_v3.3001";
        data[0x20..0x20 + file_id.len()].copy_from_slice(file_id);
        data[0x60..0x64].copy_from_slice(&4u32.to_le_bytes());
        data[0x64..0x68].copy_from_slice(&DA_FILE_MAGIC.to_le_bytes());
        data[0x68..0x6c].copy_from_slice(&1u32.to_le_bytes());
        let base = 0x6c;
        data[base..base + 2].copy_from_slice(&DA_ENTRY_MAGIC);
        data[base + 0x02..base + 0x04].copy_from_slice(&dacode.to_le_bytes());
        data[base + 0x04..base + 0x06].copy_from_slice(&0x8a00u16.to_le_bytes());
        data[base + 0x06..base + 0x08].copy_from_slice(&0xca00u16.to_le_bytes());
        data[base + 0x08..base + 0x0a].copy_from_slice(&0x0008u16.to_le_bytes());
        // entry_region_index = 1 (DA1), region_count = 3.
        data[base + 0x10..base + 0x12].copy_from_slice(&1u16.to_le_bytes());
        data[base + 0x12..base + 0x14].copy_from_slice(&3u16.to_le_bytes());
        // 3 regiones de 20 bytes: loader, DA1, DA2. Todas
        // apuntan a los 16 bytes del final del fichero.
        let blob_offset = (0x6c + 0xdc) as u32;
        for (i, load_address) in [0x50000000u32, 0x00200000, 0x40000000].iter().enumerate() {
            let rbase = base + 0x14 + i * DA_REGION_SIZE;
            data[rbase..rbase + 4].copy_from_slice(&blob_offset.to_le_bytes());
            data[rbase + 4..rbase + 8].copy_from_slice(&16u32.to_le_bytes());
            data[rbase + 8..rbase + 12].copy_from_slice(&load_address.to_le_bytes());
            data[rbase + 12..rbase + 16].copy_from_slice(&16u32.to_le_bytes());
            data[rbase + 16..rbase + 20].copy_from_slice(&0u32.to_le_bytes());
        }
        for (i, byte) in (0xabu8..0xbb).enumerate() {
            data[0x6c + 0xdc + i] = byte;
        }
        data
    }

    /// Fichero DA sintético con N entradas y el stride que se
    /// pida (0xDC V4, 0xD8 V3), con el file_id que se pida.
    /// Cada entrada lleva 3 regiones que apuntan a 16 bytes
    /// compartidos al final. Para probar que el tamaño de
    /// entrada se detecta por los bytes, no por el file_id.
    fn synthetic_da_file_with(file_id: &str, entry_size: usize, dacodes: &[u16]) -> Vec<u8> {
        let blob_off = 0x6c + entry_size * dacodes.len();
        let mut data = vec![0u8; blob_off + 16];
        data[0..18].copy_from_slice(b"MTK_DOWNLOAD_AGENT");
        let fid = file_id.as_bytes();
        data[0x20..0x20 + fid.len()].copy_from_slice(fid);
        data[0x60..0x64].copy_from_slice(&4u32.to_le_bytes());
        data[0x64..0x68].copy_from_slice(&DA_FILE_MAGIC.to_le_bytes());
        data[0x68..0x6c].copy_from_slice(&(dacodes.len() as u32).to_le_bytes());
        let is_v4 = entry_size == DA_ENTRY_SIZE_XFLASH;
        for (i, dacode) in dacodes.iter().enumerate() {
            let base = 0x6c + i * entry_size;
            data[base..base + 2].copy_from_slice(&DA_ENTRY_MAGIC);
            data[base + 0x02..base + 0x04].copy_from_slice(&dacode.to_le_bytes());
            if is_v4 {
                data[base + 0x04..base + 0x06].copy_from_slice(&0x8a00u16.to_le_bytes());
                data[base + 0x06..base + 0x08].copy_from_slice(&0xca00u16.to_le_bytes());
                data[base + 0x08..base + 0x0a].copy_from_slice(&0x0008u16.to_le_bytes());
                data[base + 0x10..base + 0x12].copy_from_slice(&1u16.to_le_bytes());
                data[base + 0x12..base + 0x14].copy_from_slice(&3u16.to_le_bytes());
            } else {
                // Layout viejo (old_ldr en mtkclient): hw_sub_code
                // en 0x04 y hw_ver en 0x06 como en el nuevo (solo
                // falta sw_version); entry_region_index en 0x0C,
                // region_count en 0x0E, regiones en 0x10.
                data[base + 0x04..base + 0x06].copy_from_slice(&0x8a00u16.to_le_bytes());
                data[base + 0x06..base + 0x08].copy_from_slice(&0xca00u16.to_le_bytes());
                data[base + 0x0c..base + 0x0e].copy_from_slice(&1u16.to_le_bytes());
                data[base + 0x0e..base + 0x10].copy_from_slice(&3u16.to_le_bytes());
            }
            let regions_base = if is_v4 { 0x14 } else { 0x10 };
            for (j, load_address) in [0x50000000u32, 0x00200000, 0x40000000].iter().enumerate() {
                let rbase = base + regions_base + j * DA_REGION_SIZE;
                data[rbase..rbase + 4].copy_from_slice(&(blob_off as u32).to_le_bytes());
                data[rbase + 4..rbase + 8].copy_from_slice(&16u32.to_le_bytes());
                data[rbase + 8..rbase + 12].copy_from_slice(&load_address.to_le_bytes());
                data[rbase + 12..rbase + 16].copy_from_slice(&16u32.to_le_bytes());
                data[rbase + 16..rbase + 20].copy_from_slice(&0u32.to_le_bytes());
            }
        }
        for (i, byte) in (0xabu8..0xbb).enumerate() {
            data[blob_off + i] = byte;
        }
        data
    }

    #[test]
    fn entry_size_detected_from_bytes_not_file_id() {
        // V4 (0xDC) con file_id neutro, como el DA de MDC
        // Optima ("MDC OPTIMA_SECURE_DA_Bexruz19"): con la
        // heurística vieja (file_id) se leía 0xD8 y la entrada
        // 1 fallaba con "bad DA entry magic".
        let data = synthetic_da_file_with(
            "MDC OPTIMA_SECURE_DA_X",
            DA_ENTRY_SIZE_XFLASH,
            &[0x6575, 0x6577],
        );
        let parsed = parse_da_file(&data).expect("V4 con file_id neutro parsea");
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].hw_code, 0x6575);
        assert_eq!(parsed.entries[1].hw_code, 0x6577);
        assert_eq!(parsed.entries[1].regions.len(), 3);
        // V3 (0xD8) real, como DA_PL_M6768_HONOR.bin y
        // DA_fogorow.bin: también se detecta por los bytes.
        // Ojo: stride corto NO significa layout viejo: estos
        // ficheros usan el layout nuevo (regiones en 0x14).
        // El layout viejo (regiones en 0x10) se prueba con el
        // sintético de abajo: hw_sub_code y hw_ver van en el
        // mismo sitio en los dos layouts; solo falta sw_version.
        let data =
            synthetic_da_file_with("DA_PL_X", DA_ENTRY_SIZE_LEGACY, &[0x6768, 0x6765]);
        let parsed = parse_da_file(&data).expect("V3 parsea");
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].hw_code, 0x6768);
        assert_eq!(parsed.entries[1].hw_code, 0x6765);
        assert_eq!(parsed.entries[0].hw_sub_code, 0x8a00);
        assert_eq!(parsed.entries[0].hw_version, 0xca00);
        assert_eq!(parsed.entries[0].sw_version, 0);
        assert_eq!(parsed.entries[0].regions.len(), 3);
    }

    #[test]
    fn synthetic_da_parses_and_finds_mt6765_by_brom_hw_code() {
        let data = synthetic_da_file(0x6765);
        let parsed = parse_da_file(&data).expect("el DA sintético parsea");
        assert_eq!(parsed.header.soc_count, 1);
        assert_eq!(parsed.header.file_id, "MTK_AllInOne_DA_v3.3001");
        assert_eq!(parsed.entries.len(), 1);
        // Lookup por dacode directo y por hw_code BROM (0x0766).
        assert!(parsed.find_entry(0x6765).is_some());
        let entry = parsed
            .find_entry_for_brom_hw_code(0x0766)
            .expect("MT6765 (BROM 0x0766) se encuentra por dacode 0x6765");
        assert_eq!(entry.hw_code, 0x6765);
        assert_eq!(entry.regions.len(), 3);
        // Las regiones de 20 bytes caen donde toca: la DA1 es
        // la región 1 y la DA2 la 2.
        let da1 = parsed.da1_bytes(&data, entry).expect("DA1");
        assert_eq!(da1.len(), 16);
        assert_eq!(da1[0], 0xab);
        let da2 = parsed.da2_bytes(&data, entry).expect("DA2");
        assert_eq!(da2.len(), 16);
        // Un chip que el fichero no trae no se encuentra.
        assert!(parsed.find_entry_for_brom_hw_code(0x0707).is_none());
        // Un chip fuera de la tabla tampoco (sin dacode).
        assert!(parsed.find_entry_for_brom_hw_code(0xffff).is_none());
    }

    #[test]
    fn bad_header_magic_is_rejected() {
        let mut data = synthetic_da_file(0x6765);
        data[0x64..0x68].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_da_file(&data).is_err());
        // El magic viejo (0x99886622, la secuencia invertida)
        // también se rechaza: es el bug que había.
        let mut data = synthetic_da_file(0x6765);
        data[0x64..0x68].copy_from_slice(&0x99886622u32.to_le_bytes());
        assert!(parse_da_file(&data).is_err());
    }

    /// Cabecera real (0x6C bytes) de MTK_DA_V6.bin, copiada
    /// byte a byte el 2026-11-29 (solo lectura): prefijo
    /// "MTK_DOWNLOAD_AGENT", file_id
    /// "MTK_DA_v6_2021-11-03 19:04:09_viperbjk", versión 4,
    /// magia `99 88 66 22` en 0x64, soc_count 7. Solo la
    /// cabecera: el DA entero no se embebe.
    const REAL_DA_V6_HEADER: [u8; 0x6c] = [
        0x4d, 0x54, 0x4b, 0x5f, 0x44, 0x4f, 0x57, 0x4e, 0x4c, 0x4f, 0x41, 0x44, 0x5f, 0x41,
        0x47, 0x45, 0x4e, 0x54, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x4d, 0x54, 0x4b, 0x5f, 0x44, 0x41, 0x5f, 0x76, 0x36, 0x5f,
        0x32, 0x30, 0x32, 0x31, 0x2d, 0x31, 0x31, 0x2d, 0x30, 0x33, 0x20, 0x31, 0x39, 0x3a,
        0x30, 0x34, 0x3a, 0x30, 0x39, 0x5f, 0x76, 0x69, 0x70, 0x65, 0x72, 0x62, 0x6a, 0x6b,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00,
        0x00, 0x00, 0x99, 0x88, 0x66, 0x22, 0x07, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn real_da_v6_header_bytes_parse() {
        // Los bytes crudos en 0x64 son 99 88 66 22: como u32
        // little-endian es DA_FILE_MAGIC (0x22668899), no
        // 0x99886622 (esa es la misma secuencia leída en
        // big-endian).
        assert_eq!(&REAL_DA_V6_HEADER[0x64..0x68], &[0x99, 0x88, 0x66, 0x22]);
        assert_eq!(
            u32::from_le_bytes(REAL_DA_V6_HEADER[0x64..0x68].try_into().unwrap()),
            DA_FILE_MAGIC
        );
        // La cabecera real con una entrada sintética V4
        // parsea: el file_id, la versión y la magia salen
        // de los bytes reales, no del sintético.
        let mut data = synthetic_da_file(0x6785);
        data[..0x6c].copy_from_slice(&REAL_DA_V6_HEADER);
        // soc_count 7 -> 1: el sintético solo trae una entrada.
        data[0x68..0x6c].copy_from_slice(&1u32.to_le_bytes());
        let parsed = parse_da_file(&data).expect("la cabecera real V6 parsea");
        assert_eq!(
            parsed.header.file_id,
            "MTK_DA_v6_2021-11-03 19:04:09_viperbjk"
        );
        assert_eq!(parsed.header.version, 4);
        assert_eq!(parsed.header.da_magic, DA_FILE_MAGIC);
        assert_eq!(parsed.header.soc_count, 1);
        assert_eq!(parsed.entries.len(), 1);
        // La misma cabecera con los bytes de la magia al
        // revés (22 66 88 99) se rechaza.
        let mut bad = data.clone();
        bad[0x64..0x68].copy_from_slice(&[0x22, 0x66, 0x88, 0x99]);
        assert!(parse_da_file(&bad).is_err());
    }

    #[test]
    fn bad_entry_magic_is_rejected() {
        let mut data = synthetic_da_file(0x6765);
        data[0x6c..0x6e].copy_from_slice(b"DA");
        assert!(parse_da_file(&data).is_err());
    }

    #[test]
    fn da1_is_region_1_even_when_entry_region_index_is_0() {
        // Caso real (MTK_DA_V5.bin, entrada MT6765, 2026-11-23):
        // entry_region_index = 0 y la región 0 es el loader
        // (sig_len 0); la DA1 es la región 1 (sig_len 256).
        // Con el código viejo se subía la región 0 y el BROM
        // con DAA rechazaba con 0x1D15.
        let mut data = synthetic_da_file(0x6765);
        let base = 0x6c;
        // entry_region_index = 0 (como el fichero real).
        data[base + 0x10..base + 0x12].copy_from_slice(&0u16.to_le_bytes());
        // sig_len por región: 0, 256, 256.
        for (i, sig_len) in [0u32, 256, 256].iter().enumerate() {
            let rbase = base + 0x14 + i * DA_REGION_SIZE;
            data[rbase + 16..rbase + 20].copy_from_slice(&sig_len.to_le_bytes());
        }
        let parsed = parse_da_file(&data).expect("parsea");
        let entry = &parsed.entries[0];
        assert_eq!(entry.entry_region_index, 0);
        assert_eq!(entry.da1_index(), 1);
        assert_eq!(entry.da2_index(), 2);
        let region = &entry.regions[entry.da1_index()];
        assert_eq!(region.load_address, 0x00200000);
        assert_eq!(region.sig_len, 256);
        assert_eq!(entry.regions[entry.da2_index()].load_address, 0x40000000);
        let da1 = parsed.da1_bytes(&data, entry).expect("bytes DA1");
        assert_eq!(da1.len(), 16);
        assert_eq!(da1[0], 0xab);
    }

    #[test]
    fn da_file_kind_uses_file_id_for_v6() {
        // V6: el marcador está en el file_id (0x20), no al
        // principio del fichero (todos empiezan por
        // MTK_DOWNLOAD_AGENT).
        let mut data = synthetic_da_file(0x1208);
        let file_id = b"MTK_DA_v6_2021-11-03";
        data[0x20..0x20 + file_id.len()].copy_from_slice(file_id);
        assert_eq!(da_file_kind(&data), DaKind::V6);
        // AllInOne v3: Legacy.
        let data = synthetic_da_file(0x6765);
        assert_eq!(da_file_kind(&data), DaKind::Legacy);
        // Basura: Unknown.
        assert_eq!(da_file_kind(b"no es un DA"), DaKind::Unknown);
    }

    /// Parsea los 4 DA reales de mtk-assets cuando se pasa el
    /// directorio con ALEJA_TEST_DA_DIR (p. ej. la copia local
    /// en ~/workspace/user/files/mtk-da/). Sin la variable el
    /// test no hace nada: en el Windows de Lachi no hay que
    /// tener esos ficheros para que la suite pase.
    #[test]
    fn real_da_files_parse_when_dir_given() {
        let Ok(dir) = std::env::var("ALEJA_TEST_DA_DIR") else {
            eprintln!("ALEJA_TEST_DA_DIR no puesto: salto el test con ficheros DA reales");
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        // MTK_DA_V5: 50 entradas, cubre MT6765.
        let parsed = parse_da_file(&read("MTK_DA_V5.bin")).expect("MTK_DA_V5.bin parsea");
        assert_eq!(parsed.entries.len(), 50);
        assert!(
            parsed.find_entry_for_brom_hw_code(0x0766).is_some(),
            "MTK_DA_V5 cubre MT6765"
        );
        // La DA1 del MT6765 es la región 1 (sig_len 256),
        // no la 0 (entry_region_index = 0, sig_len 0).
        let entry = parsed
            .find_entry_for_brom_hw_code(0x0766)
            .expect("entrada MT6765");
        assert_eq!(entry.da1_index(), 1);
        assert_eq!(entry.regions[1].sig_len, 256);
        assert_eq!(entry.regions[1].load_address, 0x00200000);
        // oppo AllInOne: 1 entrada, solo MT6779, NO MT6765.
        let parsed = parse_da_file(&read("oppo_2_MTK_AllInOne_DA.bin"))
            .expect("oppo AllInOne parsea");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].hw_code, 0x6779);
        assert!(
            parsed.find_entry_for_brom_hw_code(0x0766).is_none(),
            "oppo AllInOne NO cubre MT6765"
        );
        // xiaomi 9 DA: 6 entradas, cubre MT6765.
        let parsed = parse_da_file(&read(
            "xiaomi_9_DA_6765_6785_6768_6873_6885_6853.bin",
        ))
        .expect("xiaomi 9 DA parsea");
        assert_eq!(parsed.entries.len(), 6);
        assert!(
            parsed.find_entry_for_brom_hw_code(0x0766).is_some(),
            "xiaomi 9 DA cubre MT6765"
        );
        // MTK_DA_V6: parsea (entradas XML).
        let parsed = parse_da_file(&read("MTK_DA_V6.bin")).expect("MTK_DA_V6.bin parsea");
        assert!(!parsed.entries.is_empty());
        // MDC Optima (MTK_AllInOne_DA_SP.bin): 17 entradas V4
        // con file_id neutro ("MDC OPTIMA_SECURE_DA_Bexruz19"):
        // sin la detección por bytes se leía 0xD8 y fallaba.
        // Cubre chips viejos (MT6575, MT6577, MT6572, MT6582,
        // MT6592, MT6595, MT6735, MT8127, MT8163...).
        if dir.join("MTK_AllInOne_DA_SP.bin").exists() {
            let parsed = parse_da_file(&read("MTK_AllInOne_DA_SP.bin"))
                .expect("MDC Optima DA parsea");
            assert_eq!(parsed.entries.len(), 17);
            assert_eq!(parsed.entries[0].hw_code, 0x6575);
            assert_eq!(parsed.entries[1].hw_code, 0x6575);
            assert_eq!(parsed.entries[2].hw_code, 0x6577);
        }
        // V3 reales (0xD8): DA_PL_M6768_HONOR.bin (MT6768) y
        // DA_fogorow.bin (Moto G24). Stride corto con layout
        // nuevo (regiones en 0x14): la DA1 empieza por "MMM".
        if dir.join("DA_PL_M6768_HONOR.bin").exists() {
            let bytes = read("DA_PL_M6768_HONOR.bin");
            let parsed =
                parse_da_file(&bytes).expect("DA_PL_M6768_HONOR.bin parsea");
            assert_eq!(parsed.entries.len(), 1);
            assert_eq!(parsed.entries[0].hw_code, 0x6768);
            assert_eq!(parsed.entries[0].regions.len(), 3);
            let entry = &parsed.entries[0];
            let da1 = parsed.da1_bytes(&bytes, entry).expect("DA1 del Honor");
            assert_eq!(&da1[..3], b"MMM", "la DA1 empieza por el magic MMM");
        }
        if dir.join("DA_fogorow.bin").exists() {
            let parsed =
                parse_da_file(&read("DA_fogorow.bin")).expect("DA_fogorow.bin parsea");
            assert_eq!(parsed.entries.len(), 1);
            assert!(!parsed.entries[0].regions.is_empty());
        }
    }

    /// Los 3 DA de Telegram (lote 2026-12-02: Redmi 13C,
    /// Redmi 14C, Redmi A3) parsean con el parser del tool:
    /// 1 entrada cada uno con el dacode esperado (MT6768,
    /// MT6768, MT6765), 3 regiones, y el loader (región 0)
    /// empieza por el magic "MMM". Lee de assets/mtk-da/da/
    /// del árbol (build.rs los descarga de mtk-assets); si
    /// faltan en disco, el test falla como el de assets.rs.
    #[test]
    fn telegram_da_files_parse() {
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let base = manifest.join("assets").join("mtk-da").join("da");
        for (name, dacode) in [
            ("MT6768_Redmi_13C.bin", 0x6768u16),
            ("MT6768_Redmi_14C.bin", 0x6768u16),
            ("MT6765_Redmi_A3.bin", 0x6765u16),
        ] {
            let bytes = std::fs::read(base.join(name))
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            let parsed = parse_da_file(&bytes).expect("el DA de Telegram parsea");
            assert_eq!(parsed.entries.len(), 1, "{name}: 1 entrada");
            assert_eq!(parsed.entries[0].hw_code, dacode, "{name}: dacode");
            assert_eq!(parsed.entries[0].regions.len(), 3, "{name}: 3 regiones");
            let entry = &parsed.entries[0];
            let loader = parsed
                .loader_bytes(&bytes, entry)
                .expect("loader del DA de Telegram");
            assert_eq!(&loader[..3], b"MMM", "{name}: el loader empieza por MMM");
            assert!(
                parsed.find_entry_for_brom_hw_code(if dacode == 0x6768 {
                    0x0707
                } else {
                    0x0766
                })
                .is_some(),
                "{name}: la entrada cubre su chip por hw_code BROM"
            );
        }
    }
}
