// PIT (Partition Information Table) de Samsung: parseo y respaldo
// del archivo PIT (cabecera de 28 bytes + entradas de 132 bytes),
// y selección de particiones para la limpieza con ceros.
// (Extraído de samsung/odin.rs; los nombres públicos se re-exportan
// desde samsung::odin para no tocar los call-sites.)

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::USERDATA_NOT_ZEROABLE_HERE;
use crate::core::bulk_channel::ChannelError;
use crate::core::partition_names::{is_critical_partition_name, is_userdata_name};

// =====================================================================
// PIT (Partition Information Table)
// =====================================================================
//
// Un archivo PIT empieza con una cabecera de 28 bytes y luego N
// entradas de 132 bytes:
//   cabecera: magic u32 0x12349876 @0, nº de entradas u32 @4,
//     com_tar2 8 bytes @8, cpu_bl_id 8 bytes @0x10, lu_count u16 @0x18.
//   entrada: binary type u32 @0 (0 = AP, 1 = CP), device type u32 @4
//     (0 = OneNAND, 1 = FAT, 2 = MMC), partition id u32 @8,
//     attributes u32 @0x0C, update attributes u32 @0x10,
//     block size u32 @0x14, block count u32 @0x18, file offset u32
//     @0x1C (obsoleto), file size u32 @0x20 (obsoleto), nombre 32
//     ASCII @0x24, flash filename 32 ASCII @0x44, FOTA filename
//     32 ASCII @0x64.

/// Magic del PIT.
pub(crate) const PIT_MAGIC: u32 = 0x1234_9876;
/// Tamaño de la cabecera PIT.
pub(crate) const PIT_HEADER_SIZE: usize = 28;
/// Tamaño de cada entrada PIT.
pub(crate) const PIT_ENTRY_SIZE: usize = 132;
pub(crate) const PIT_DEVICE_TYPE_MMC: u32 = 2;
pub(crate) const PIT_DEVICE_TYPE_UFS: u32 = 8;
pub(crate) const PIT_MMC_BLOCK_SIZE_BYTES: u64 = 512;
pub(crate) const PIT_UFS_BLOCK_SIZE_BYTES: u64 = 4096;
/// Tamaño de un bloque de lectura/escritura PIT (500 bytes).
/// Lo usa dump_pit (odin/mod.rs) para leer la tabla por bloques.
pub(crate) const PIT_BLOCK_SIZE: usize = 500;
/// Nº máximo de entradas PIT que se aceptan.
const PIT_MAX_ENTRIES: u32 = 512;

/// Una partición del PIT.
#[derive(Debug, Clone)]
pub struct PitEntry {
    /// 0 = AP (Application Processor), 1 = CP (Communication Processor).
    pub binary_type: u32,
    /// 0 = OneNAND, 1 = FAT, 2 = MMC.
    pub device_type: u32,
    pub partition_id: u32,
    // Campos del PIT que se parsean por fidelidad con el formato
    // y no se consultan después (el flasheo usa id/tipo/bloques).
    #[allow(dead_code)]
    pub attributes: u32,
    #[allow(dead_code)]
    pub update_attributes: u32,
    /// Campo PIT heredado: en los PIT adjuntos representa el bloque inicial,
    /// no el tamaño de cada bloque. Algunas versiones de LOKE lo interpretan distinto.
    pub block_size: u32,
    /// Número de bloques de almacenamiento de la partición; su tamaño depende del dispositivo.
    pub block_count: u32,
    pub name: String,
    pub flash_filename: String,
    pub fota_filename: String,
}

impl PitEntry {
    /// True si es una partición AP (Application Processor).
    pub fn is_ap(&self) -> bool {
        self.binary_type == 0
    }

    /// True si es una partición CP (módem). Sin llamadores hoy:
    /// se conserva como predicado simétrico de is_ap().
    #[allow(dead_code)]
    pub fn is_cp(&self) -> bool {
        self.binary_type == 1
    }

    pub fn display(&self) -> String {
        format!(
            "{} (id={}, type={}, device={}, blocks={}, block_size/offset={})",
            self.name,
            self.partition_id,
            if self.is_ap() { "AP" } else { "CP" },
            self.device_type,
            self.block_count,
            self.block_size
        )
    }
}

/// Un archivo PIT entero: bytes originales y entradas parseadas.
#[derive(Debug, Clone)]
pub struct PitData {
    pub raw: Vec<u8>,
    pub entries: Vec<PitEntry>,
}

impl PitData {
    /// Busca una partición por nombre (p. ej. "BOOT", "SYSTEM").
    pub fn find_entry(&self, name: &str) -> Option<&PitEntry> {
        self.entries.iter().find(|e| e.name == name)
    }

    pub fn display(&self) -> String {
        let mut out = format!("PIT: {} entries\n", self.entries.len());
        for entry in &self.entries {
            out.push_str(&format!("  {}\n", entry.display()));
        }
        out
    }
}

/// True si la entrada es la partición userdata (por nombre,
/// sin distinguir mayúsculas/minúsculas e incluida la grafía
/// PMT "USRDATA": el PIT la trae en minúsculas, pero la tabla
/// PMT usa el alias).
pub fn is_userdata_partition(entry: &PitEntry) -> bool {
    is_userdata_name(&entry.name)
}

/// Particiones del PIT que se pueden seleccionar en el panel
/// de limpieza con ceros: TODAS menos userdata (ver
/// USERDATA_NOT_ZEROABLE_HERE: userdata solo se borra con su
/// botón propio, NandErase 0x64/0x07) y menos las críticas
/// (ver is_critical_partition_name: Odin no puede respaldar
/// su contenido).
pub fn zeroable_partitions(pit: &PitData) -> Vec<&PitEntry> {
    pit.entries
        .iter()
        .filter(|entry| !is_userdata_partition(entry) && !is_critical_partition_name(&entry.name))
        .collect()
}

/// Valida una selección de particiones por nombre contra el
/// PIT: no vacía, todos los nombres existen y ninguno es
/// userdata. Devuelve las entradas en el orden pedido (sin
/// duplicados). No toca el equipo.
pub fn validate_partition_zero_selection<'a>(
    pit: &'a PitData,
    names: &[String],
) -> Result<Vec<&'a PitEntry>, ChannelError> {
    if names.is_empty() {
        return Err(ChannelError::Protocol(
            "no partition selected: nothing to overwrite with zeros".to_string(),
        ));
    }
    let mut selected: Vec<&PitEntry> = Vec::with_capacity(names.len());
    for name in names {
        let Some(entry) = pit.find_entry(name) else {
            return Err(ChannelError::Protocol(format!(
                "no partition {name} in the PIT"
            )));
        };
        if is_userdata_partition(entry) {
            return Err(ChannelError::Protocol(
                USERDATA_NOT_ZEROABLE_HERE.to_string(),
            ));
        }
        if is_critical_partition_name(&entry.name) {
            return Err(ChannelError::Protocol(format!(
                "partition {} (id {}) is critical (bootloader, partition table, NVRAM/EFS or seccfg): refusing to overwrite with zeros; Odin cannot read its content back for a backup",
                entry.name, entry.partition_id
            )));
        }
        if !selected
            .iter()
            .any(|e| e.partition_id == entry.partition_id)
        {
            selected.push(entry);
        }
    }
    Ok(selected)
}

/// Parsea una selección de consola ("40,41"): números de
/// partición en base 1 según el orden del PIT, separados por
/// comas, con duplicados eliminados. Valida rango y rechaza
/// userdata (ver validate_partition_zero_selection). No toca
/// el equipo.
pub fn parse_partition_selection(
    input: &str,
    pit: &PitData,
) -> Result<Vec<PitEntry>, ChannelError> {
    let mut indices: Vec<usize> = Vec::new();
    for token in input.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let number: usize = token.parse().map_err(|_| {
            ChannelError::Protocol(format!(
                "invalid partition selection {token:?}: use partition numbers separated by commas (e.g. 40,41)"
            ))
        })?;
        if number == 0 || number > pit.entries.len() {
            return Err(ChannelError::Protocol(format!(
                "partition number {number} is out of range (1..={})",
                pit.entries.len()
            )));
        }
        if !indices.contains(&(number - 1)) {
            indices.push(number - 1);
        }
    }
    if indices.is_empty() {
        return Err(ChannelError::Protocol(
            "no partition selected: nothing to overwrite with zeros".to_string(),
        ));
    }
    let names: Vec<String> = indices
        .iter()
        .map(|index| pit.entries[*index].name.clone())
        .collect();
    let selected = validate_partition_zero_selection(pit, &names)?;
    Ok(selected.into_iter().cloned().collect())
}

/// Guarda los bytes originales de un PIT en la carpeta local de backups.
pub fn save_pit_backup(pit: &PitData) -> Result<PathBuf, String> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "LOCALAPPDATA is not available; cannot save PIT backup".to_string())?;
    let directory = PathBuf::from(local_app_data)
        .join("ALEJA Tool")
        .join("pit-backups");
    save_pit_backup_to(&directory, pit)
}

pub(crate) fn save_pit_backup_to(directory: &Path, pit: &PitData) -> Result<PathBuf, String> {
    fs::create_dir_all(directory).map_err(|error| {
        format!(
            "cannot create PIT backup directory {}: {error}",
            directory.display()
        )
    })?;
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("system clock is before UNIX epoch: {error}"))?;
    let path = directory.join(format!(
        "pit-{}-{}-{}.pit",
        elapsed.as_secs(),
        elapsed.subsec_nanos(),
        std::process::id()
    ));
    let mut created = false;
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| format!("cannot create PIT backup {}: {error}", path.display()))?;
        created = true;
        file.write_all(&pit.raw)
            .map_err(|error| format!("cannot write PIT backup {}: {error}", path.display()))?;
        file.sync_all()
            .map_err(|error| format!("cannot flush PIT backup {}: {error}", path.display()))?;
        Ok(path.clone())
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&path);
    }
    result
}

/// Lee una cadena ASCII de longitud fija, hasta el primer NUL.
fn pit_ascii(data: &[u8]) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

/// Lee un u32 little-endian de un slice de 4 bytes exactos. El
/// llamador ya comprobó la longitud (parse_pit valida el tamaño
/// antes; OdinResponse::parse exige 8 bytes), así que un fallo es
/// un error interno del llamador, nunca del equipo: se devuelve
/// como error de protocolo en vez de entrar en pánico.
pub(crate) fn le_u32(bytes: &[u8], what: &str) -> Result<u32, ChannelError> {
    let array: [u8; 4] = bytes.try_into().map_err(|_| {
        ChannelError::Protocol(format!(
            "short Odin field {what}: need 4 bytes, got {}",
            bytes.len()
        ))
    })?;
    Ok(u32::from_le_bytes(array))
}

/// Parsea y valida un archivo PIT. Valida: magic, nº de entradas
/// entre 1 y 512, tamaño suficiente, partition id no cero y único,
/// y nombres ASCII imprimibles sin '/' ni '\\'.
pub fn parse_pit(bytes: &[u8]) -> Result<PitData, ChannelError> {
    if bytes.len() < PIT_HEADER_SIZE {
        return Err(ChannelError::Protocol(format!(
            "PIT too short: {} bytes",
            bytes.len()
        )));
    }
    let magic = le_u32(&bytes[0..4], "PIT magic")?;
    if magic != PIT_MAGIC {
        return Err(ChannelError::Protocol(format!(
            "bad PIT magic: 0x{magic:08x} (expected 0x{PIT_MAGIC:08x})"
        )));
    }
    let count = le_u32(&bytes[4..8], "PIT entry count")?;
    if count == 0 || count > PIT_MAX_ENTRIES {
        return Err(ChannelError::Protocol(format!(
            "bad PIT entry count: {count}"
        )));
    }
    let needed = PIT_HEADER_SIZE + PIT_ENTRY_SIZE * count as usize;
    if bytes.len() < needed {
        return Err(ChannelError::Protocol(format!(
            "PIT truncated: need {} bytes, got {}",
            needed,
            bytes.len()
        )));
    }
    let mut entries = Vec::with_capacity(count as usize);
    let mut seen_ids: Vec<u32> = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let base = PIT_HEADER_SIZE + i * PIT_ENTRY_SIZE;
        let e = &bytes[base..base + PIT_ENTRY_SIZE];
        let entry = PitEntry {
            binary_type: le_u32(&e[0..4], "PIT binary_type")?,
            device_type: le_u32(&e[4..8], "PIT device_type")?,
            partition_id: le_u32(&e[8..12], "PIT partition_id")?,
            attributes: le_u32(&e[12..16], "PIT attributes")?,
            update_attributes: le_u32(&e[16..20], "PIT update_attributes")?,
            block_size: le_u32(&e[20..24], "PIT block_size")?,
            block_count: le_u32(&e[24..28], "PIT block_count")?,
            name: pit_ascii(&e[36..68]),
            flash_filename: pit_ascii(&e[68..100]),
            fota_filename: pit_ascii(&e[100..132]),
        };
        if entry.partition_id == 0 {
            return Err(ChannelError::Protocol(format!(
                "PIT entry {i} has partition id 0"
            )));
        }
        if seen_ids.contains(&entry.partition_id) {
            return Err(ChannelError::Protocol(format!(
                "PIT duplicate partition id {}",
                entry.partition_id
            )));
        }
        seen_ids.push(entry.partition_id);
        if entry.name.is_empty()
            || !entry
                .name
                .bytes()
                .all(|b| (0x20..=0x7e).contains(&b) && b != b'/' && b != b'\\')
        {
            return Err(ChannelError::Protocol(format!(
                "PIT entry {i} has invalid name {:?}",
                entry.name
            )));
        }
        entries.push(entry);
    }
    Ok(PitData {
        raw: bytes[..needed].to_vec(),
        entries,
    })
}

/// Serializa un PIT parseado de vuelta a bytes.
///
/// Parte de un clon de `pit.raw` truncado a `28 + 132 * nº de
/// entradas` y reescribe SOLO los campos modelados por `PitEntry`
/// en cada slot de 132 bytes (binary_type @0, device_type @4,
/// partition_id @8, attributes @12, update_attributes @16,
/// block_size @20, block_count @24, name @36..68, flash_filename
/// @68..100, fota_filename @100..132; los nombres en ASCII con
/// relleno NUL). Todo lo demás se preserva byte a byte: la
/// cabecera, file offset @0x1C y file size @0x20 (obsoletos, no
/// parseados) y cualquier byte no modelado de cada entrada.
///
/// Así el round-trip parse → serialize es byte-idéntico por
/// construcción (parse_pit ya trunca `raw` a la longitud
/// necesaria, así que los bytes sobrantes del búfer original
/// tampoco llegan aquí).
///
/// Rechaza: PIT sin entradas, `raw` más corto que
/// `28 + 132 * nº de entradas`, y contador de la cabecera
/// distinto de `pit.entries.len()`.
pub fn serialize_pit(pit: &PitData) -> Result<Vec<u8>, ChannelError> {
    let count = pit.entries.len();
    if count == 0 {
        return Err(ChannelError::Protocol(
            "PIT has no entries: nothing to serialize".to_string(),
        ));
    }
    let needed = PIT_HEADER_SIZE + PIT_ENTRY_SIZE * count;
    if pit.raw.len() < needed {
        return Err(ChannelError::Protocol(format!(
            "PIT raw bytes truncated: need {needed} bytes for {count} entries, got {}",
            pit.raw.len()
        )));
    }
    let header_count = le_u32(&pit.raw[4..8], "PIT entry count")?;
    if header_count as usize != count {
        return Err(ChannelError::Protocol(format!(
            "PIT header entry count {header_count} does not match parsed entries {count}"
        )));
    }
    let mut out = pit.raw[..needed].to_vec();
    for (i, entry) in pit.entries.iter().enumerate() {
        let base = PIT_HEADER_SIZE + i * PIT_ENTRY_SIZE;
        let e = &mut out[base..base + PIT_ENTRY_SIZE];
        put_u32_le(&mut e[0..4], entry.binary_type);
        put_u32_le(&mut e[4..8], entry.device_type);
        put_u32_le(&mut e[8..12], entry.partition_id);
        put_u32_le(&mut e[12..16], entry.attributes);
        put_u32_le(&mut e[16..20], entry.update_attributes);
        put_u32_le(&mut e[20..24], entry.block_size);
        put_u32_le(&mut e[24..28], entry.block_count);
        put_pit_ascii(&mut e[36..68], &entry.name);
        put_pit_ascii(&mut e[68..100], &entry.flash_filename);
        put_pit_ascii(&mut e[100..132], &entry.fota_filename);
    }
    Ok(out)
}

/// Escribe un u32 little-endian en un campo de 4 bytes exactos.
fn put_u32_le(field: &mut [u8], value: u32) {
    field.copy_from_slice(&value.to_le_bytes());
}

/// Escribe una cadena ASCII en un campo de longitud fija,
/// rellenando con NUL hasta el final del campo. Si la cadena
/// es más larga que el campo, se trunca (parse_pit solo acepta
/// nombres de 32 bytes como mucho, así que no ocurre con
/// entradas parseadas).
fn put_pit_ascii(field: &mut [u8], value: &str) {
    field.fill(0);
    let bytes = value.as_bytes();
    let n = bytes.len().min(field.len());
    field[..n].copy_from_slice(&bytes[..n]);
}
