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
/// misma secuencia leída al revés y rechazaba todos los DA
/// reales (verificado 2026-11-23 contra los 4 DA de
/// mtk-assets: todos traen 0x22668899).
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
/// Valida el magic, la versión, el magic 0x22668899, el número de
/// SoC y cada entrada (magic 0xDADA, regiones dentro del fichero).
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
                "bad DA entry magic at 0x{base:04x}: expected 0xDADA"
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

    #[test]
    fn bad_entry_magic_is_rejected() {
        let mut data = synthetic_da_file(0x6765);
        data[0x6c..0x6e].copy_from_slice(b"DA");
        assert!(parse_da_file(&data).is_err());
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
    }
}
