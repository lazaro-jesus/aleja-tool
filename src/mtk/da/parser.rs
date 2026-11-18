// Parser del fichero DA (0x6C de cabecera + entradas por SoC con
// regiones DA1/DA2): con él se elige la región del hw_code que toca
// y se sacan sus bytes, su dirección de carga y su sig_len.

use crate::core::bulk_channel::ChannelError;
use crate::mtk::{DA_HEADER_LEN, DaKind, da_file_kind};

// ---------------------------------------------------------------------
// Parser del fichero DA.
// ---------------------------------------------------------------------

/// Magic de 2 bytes de cada entrada DA ("DADA").
pub const DA_ENTRY_MAGIC: [u8; 2] = [b'D', b'A'];
/// Magic u32 de la cabecera del fichero DA (siempre 0x99886622).
/// TODO: hacc (src/da.rs, DaHeader::DA_MAGIC) usa 0x22668899,
/// byte a byte invertida. Solo un fichero DA real resuelve cuál
/// es la correcta: si un fichero válido falla aquí con la magia
/// invertida, este es el primer sitio que hay que revisar.
pub const DA_FILE_MAGIC: u32 = 0x99886622;
/// Tamaño de una entrada DA en ficheros legacy.
pub const DA_ENTRY_SIZE_LEGACY: usize = 0xD8;
/// Tamaño de una entrada DA en ficheros XFlash/XML.
pub const DA_ENTRY_SIZE_XFLASH: usize = 0xDC;
/// Máximo de entradas SoC que se aceptan en un fichero DA.
pub const DA_MAX_SOC_ENTRIES: usize = 64;
/// Máximo de regiones por entrada (la tabla cabe 10 como mucho,
/// hacc src/da.rs MAX_REGIONS).
pub const DA_MAX_REGIONS: usize = 10;
/// Tamaño de cada región en la tabla de regiones.
pub const DA_REGION_SIZE: usize = 0x20;

/// Cabecera del fichero DA (0x6C bytes).
#[derive(Debug, Clone)]
pub struct DaFileHeader {
    /// ID del fichero (p. ej. "MTK_AllInOne_DA_v3" o "MTK_DA_v6").
    pub file_id: String,
    /// Versión del fichero (suele ser 4).
    pub version: u32,
    /// Magic de la cabecera (siempre 0x99886622).
    pub da_magic: u32,
    /// Cuántas entradas SoC trae el fichero.
    pub soc_count: u32,
}

/// Una región de una entrada DA (0x20 bytes en la tabla).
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
    /// HW code del chip (p. ej. 0x6789 = MT6789).
    pub hw_code: u16,
    /// Subcódigo del chip (0 en entradas V3: no existe).
    pub hw_sub_code: u16,
    /// Versión del hardware.
    pub hw_version: u16,
    /// Versión del software (V3: 0x06; V4: 0x08).
    pub sw_version: u16,
    /// Índice de la región DA1 en el fichero (mtkclient
    /// daconfig.py: stage1 = entry_region_index; por defecto 1).
    pub entry_region_index: u16,
    /// Regiones de la entrada (0 loader, 1 DA1, 2 DA2; con
    /// region_count == 2 son 0 DA1 y 1 DA2).
    pub regions: Vec<DaRegion>,
}

impl DaEntry {
    /// Índice de la región DA1 (entry_region_index del fichero).
    pub fn da1_index(&self) -> usize {
        self.entry_region_index as usize
    }

    /// Índice de la región DA2 (la siguiente a la DA1).
    pub fn da2_index(&self) -> usize {
        self.entry_region_index as usize + 1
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
/// Valida el magic, la versión, el magic 0x99886622, el número de
/// SoC y cada entrada (magic DADA, regiones dentro del fichero).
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
    let file_id_end = file_id_raw.iter().position(|&b| b == 0).unwrap_or(file_id_raw.len());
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
    // El tamaño de entrada depende del tipo: 0xD8 legacy, 0xDC
    // XFlash/XML (penumbra, tabla de la estructura del DA).
    // La variante legacy del magic cubre legacy y XFlash: se
    // distingue por el file_id ("MTK_DA_v6" y "MTK_AllInOne_DA_v3"
    // usan 0xDC).
    let entry_size = if file_id.contains("v6") || file_id.contains("AllInOne") {
        DA_ENTRY_SIZE_XFLASH
    } else {
        DA_ENTRY_SIZE_LEGACY
    };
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
                "bad DA entry magic at 0x{base:04x}: expected DADA"
            )));
        }
        // V3 (0xD8) y V4 (0xDC) tienen layouts distintos (mtkclient
        // daconfig.py DA.__init__ con old_ldr, y hacc src/da.rs
        // DaEntryHeaderV3/V4): en V3 no hay hw_sub_code (es 0),
        // hw_ver está en 0x04 y sw_ver en 0x06; entry_region_index
        // en 0x0C, region_count en 0x0E y regiones en 0x10. En V4:
        // hw_sub_code en 0x04, hw_ver en 0x06, sw_ver en 0x08,
        // entry_region_index en 0x10, region_count en 0x12 y
        // regiones en 0x14.
        let is_v3 = entry_size == DA_ENTRY_SIZE_LEGACY;
        let hw_code = read_u16_le(entry, 0x02)?;
        let (hw_sub_code, hw_version, sw_version, entry_region_index, region_count, regions_base) =
            if is_v3 {
                (
                    0,
                    read_u16_le(entry, 0x04)?,
                    read_u16_le(entry, 0x06)?,
                    read_u16_le(entry, 0x0C)?,
                    read_u16_le(entry, 0x0E)? as usize,
                    0x10,
                )
            } else {
                (
                    read_u16_le(entry, 0x04)?,
                    read_u16_le(entry, 0x06)?,
                    read_u16_le(entry, 0x08)?,
                    read_u16_le(entry, 0x10)?,
                    read_u16_le(entry, 0x12)? as usize,
                    0x14,
                )
            };
        if region_count == 0 || region_count > DA_MAX_REGIONS {
            return Err(ChannelError::Protocol(format!(
                "bad DA region count {region_count} in entry {i}"
            )));
        }
        // entry_region_index es el índice de la DA1 en el fichero
        // (mtkclient: stage1 = entry_region_index). Si viene fuera
        // de rango, se usa la regla por region_count (hacc da1() /
        // da2()): 2 regiones -> DA1 0 y DA2 1; si no -> DA1 1 y DA2 2.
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
    /// Entrada del hw_code que se pida (sin mirar el subcódigo).
    pub fn find_entry(&self, hw_code: u16) -> Option<&DaEntry> {
        self.entries.iter().find(|e| e.hw_code == hw_code)
    }

    /// Entrada del hw_code y subcódigo que se pidan.
    pub fn find_entry_sub(&self, hw_code: u16, hw_sub_code: u16) -> Option<&DaEntry> {
        self.entries
            .iter()
            .find(|e| e.hw_code == hw_code && e.hw_sub_code == hw_sub_code)
    }

    /// Bytes de una región del fichero original. `length` incluye
    /// la firma; usa region_length para los datos sin firma.
    pub fn region_bytes<'a>(
        &self,
        data: &'a [u8],
        region: &DaRegion,
    ) -> Option<&'a [u8]> {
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

    /// Bytes de la DA1 de esta entrada: región entry_region_index
    /// (0 si region_count == 2, si no 1; hacc da1() y mtkclient
    /// stage1 = entry_region_index).
    pub fn da1_bytes<'a>(&self, data: &'a [u8], entry: &DaEntry) -> Option<&'a [u8]> {
        self.region_bytes_index(data, entry, entry.da1_index())
    }

    /// Bytes de la DA2 de esta entrada: la región tras la DA1
    /// (1 si region_count == 2, si no 2).
    pub fn da2_bytes<'a>(&self, data: &'a [u8], entry: &DaEntry) -> Option<&'a [u8]> {
        self.region_bytes_index(data, entry, entry.da2_index())
    }

    /// Bytes del loader/stub (región 0) de esta entrada.
    pub fn loader_bytes<'a>(&self, data: &'a [u8], entry: &DaEntry) -> Option<&'a [u8]> {
        self.region_bytes_index(data, entry, 0)
    }
}
