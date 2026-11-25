// core/pmt.rs — Tabla de particiones PMT de MediaTek, pura: sin I/O,
// sin abrir dispositivos, sin escribir nada.
//
// Punto 8 (continuación) de la §13.6 de learning-resources.md:
// los equipos sin GPT (típico en NAND) guardan su tabla de
// particiones en formato PMT, que se lee con LEGACY_READ_PMT_CMD
// (0xA5, DaSession::read_pmt). La tabla se parsea a partir de
// los bytes que devuelve la DA y sirve para resolver una
// partición por nombre antes de escribir (resolve_pmt_partition
// + DaSession::write_partition_pmt), en vez de escribir por
// dirección cruda. Misma idea que core/gpt.rs, mismo estilo.
//
// Verificado contra mtkclient (dalegacy_lib.py read_pmt): tres
// variantes de entrada, todas little-endian, nombre de 0x40
// bytes (ASCII/UTF-8, terminado en NUL):
//   - 0x60 bytes: tamaño LE u64 +0x40, flags LE u64 +0x48,
//     offset LE u64 +0x50, y 8 bytes más +0x58 que mtkclient
//     no lee (aquí se guardan en `extra`, sin interpretar).
//     mtkclient la detecta por partdata[0x48] == 0xFF.
//   - 0x58 bytes (64 bits): tamaño LE u64 +0x40, offset LE u64
//     +0x48, flags LE u64 +0x50.
//   - 0x4C bytes (32 bits): tamaño LE u32 +0x40, offset LE u32
//     +0x44, flags LE u32 +0x48.
//
// Divergencias frente a mtkclient (documentadas, no copiadas):
// - La rama que distingue 0x58 de 0x4C en mtkclient está rota:
//   lee 4 bytes (partdata[0x48:0x4C]) con formato "<Q" (8
//   bytes), y struct.unpack levanta struct.error siempre: en
//   la práctica read_pmt nunca llega a distinguir 64 de 32
//   bits, y cualquier PMT con partdata[0x48] != 0xFF rompe
//   (véase §12 de learning-resources.md). Aquí no se copia
//   esa rama: la variante se decide por candidatos (longitud
//   divisible por el tamaño de entrada, y para 0x60 además el
//   byte sondeo 0xFF) y puntuación estructural (nombres
//   válidos, tamaños > 0, sin desbordamiento); si dos
//   variantes empatan en entradas válidas, es error
//   (AmbiguousVariant), nunca una suposición.
// - mtkclient añade TODAS las entradas, incluidas las vacías
//   (nombre ""): aquí las entradas todo-cero se saltan (una
//   tabla con huecos no crea particiones fantasma) y una
//   entrada a medias (nombre presente pero tamaño 0, nombre
//   no UTF-8, offset+tamaño con desbordamiento) es error.
// - mtkclient divide offset y tamaño por pagesize para dar
//   sectores; aquí se guardan los bytes tal cual
//   (offset_bytes y size_bytes), como en GptPartition.
// - Penumbra no parsea el contenido del PMT
//   (PartTableCat::Pmt devuelve una lista vacía en
//   xflash/flash.rs): no hay segunda referencia que
//   contrastar; la única fuente es mtkclient.
//
// Lo que NO hace este módulo, a propósito:
// - Leer el PMT del equipo (eso es DaSession::read_pmt, con
//   el comando 0xA5 y sus ACKs).
// - Escribir ni reconstruir un PMT: como con la GPT, escribir
//   una tabla reconstruida puede dejar el equipo sin arrancar.
// - Re-validación tras escribir: el llamador DEBE releer el
//   PMT del equipo tras cualquier escritura de partición y
//   volver a parsearlo antes de fiarse de la copia en caché
//   (igual que GptTable::revalidate). Para eso está
//   PmtTable::revalidate().

/// Tamaño del nombre de partición en una entrada PMT (64).
pub const PMT_NAME_SIZE: usize = 0x40;

/// Tamaño de entrada de la variante 0x60 (96 bytes).
pub const PMT_ENTRY_SIZE_60: usize = 0x60;

/// Tamaño de entrada de la variante de 64 bits (88 bytes).
pub const PMT_ENTRY_SIZE_64BIT: usize = 0x58;

/// Tamaño de entrada de la variante de 32 bits (76 bytes).
pub const PMT_ENTRY_SIZE_32BIT: usize = 0x4C;

/// Máximo de particiones que se parsean (igual que en GPT):
/// una tabla con más entradas se rechaza.
pub const PMT_MAX_PARTITIONS: usize = 128;

/// Máximo de bytes de datos PMT que se aceptan: 128 entradas
/// de la variante más grande (0x60). DaSession::read_pmt usa
/// este tope para no leer sin límite lo que diga la DA.
pub const PMT_MAX_DATA_LEN: usize = PMT_MAX_PARTITIONS * PMT_ENTRY_SIZE_60;

/// Offset del byte que mtkclient sondea para detectar la
/// variante 0x60 (partdata[0x48]).
pub const PMT_PROBE_OFFSET_60: usize = 0x48;

/// Valor del byte sondeo en la variante 0x60 (0xFF).
pub const PMT_PROBE_VALUE_60: u8 = 0xFF;

/// Variante de entrada PMT (tamaño de entrada).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmtVariant {
    /// Entradas de 0x60 bytes (tamaño, flags, offset, extra).
    Entry60,
    /// Entradas de 0x58 bytes, campos de 64 bits.
    Entry58,
    /// Entradas de 0x4C bytes, campos de 32 bits.
    Entry32,
}

impl PmtVariant {
    /// Tamaño de entrada en bytes.
    pub fn entry_size(&self) -> usize {
        match self {
            Self::Entry60 => PMT_ENTRY_SIZE_60,
            Self::Entry58 => PMT_ENTRY_SIZE_64BIT,
            Self::Entry32 => PMT_ENTRY_SIZE_32BIT,
        }
    }

    /// Nombre corto para mensajes de error.
    pub fn display(&self) -> &'static str {
        match self {
            Self::Entry60 => "0x60",
            Self::Entry58 => "0x58",
            Self::Entry32 => "0x4c",
        }
    }
}

/// Errores del parseo de PMT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PmtError {
    /// Los datos son demasiado cortos para una entrada.
    TooShort,
    /// Los datos pasan del máximo (128 entradas de 0x60).
    DataTooLarge(usize),
    /// La longitud no es divisible por ningún tamaño de
    /// entrada (0x60, 0x58 ni 0x4C): tabla truncada o corrupta.
    BadLength { len: usize },
    /// Ninguna variante dio entradas válidas (p. ej. datos
    /// todo-cero, o todas las entradas corruptas).
    NoValidEntries,
    /// La tabla trae más de 128 entradas.
    TooManyEntries(usize),
    /// Dos variantes parsean el mismo número de entradas
    /// válidas: no se puede saber cuál es la buena y no se
    /// adivina.
    AmbiguousVariant {
        first: PmtVariant,
        second: PmtVariant,
    },
    /// Una entrada está corrupta: `index` es su posición en
    /// la tabla y `reason` dice por qué.
    InvalidEntry { index: usize, reason: &'static str },
    /// No hay ninguna partición con ese nombre.
    PartitionNotFound(String),
    /// La partición es más pequeña que los datos a escribir.
// Error de partición pequeña: variante del protocolo PMT que se conserva.
#[allow(dead_code)]
    PartitionTooSmall {
        name: String,
        needed: u64,
        available: u64,
    },
}

impl std::fmt::Display for PmtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PmtError::TooShort => write!(f, "PMT data too short for one entry"),
            PmtError::DataTooLarge(len) => {
                write!(
                    f,
                    "PMT data too large: {len} bytes (max {PMT_MAX_DATA_LEN})"
                )
            }
            PmtError::BadLength { len } => write!(
                f,
                "PMT data length {len} is not a multiple of any entry size (0x60, 0x58, 0x4c)"
            ),
            PmtError::NoValidEntries => write!(f, "PMT table has no valid entries"),
            PmtError::TooManyEntries(count) => write!(
                f,
                "PMT table has {count} entries, max is {PMT_MAX_PARTITIONS}"
            ),
            PmtError::AmbiguousVariant { first, second } => write!(
                f,
                "PMT variant is ambiguous: both {} and {} entries parse cleanly",
                first.display(),
                second.display()
            ),
            PmtError::InvalidEntry { index, reason } => {
                write!(f, "PMT entry {index} is invalid: {reason}")
            }
            PmtError::PartitionNotFound(name) => {
                write!(f, "PMT partition not found: {name}")
            }
            PmtError::PartitionTooSmall {
                name,
                needed,
                available,
            } => write!(
                f,
                "PMT partition {name} is too small: {available} bytes, need {needed}"
            ),
        }
    }
}

impl std::error::Error for PmtError {}

/// Una partición de la tabla PMT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PmtPartition {
    /// Nombre (ASCII/UTF-8, recortado por el primer NUL).
    pub name: String,
    /// Offset en bytes desde el inicio del área de usuario.
    pub offset_bytes: u64,
    /// Tamaño en bytes.
    pub size_bytes: u64,
    /// Flags de la partición (mask_flags de mtkclient).
    pub flags: u64,
    /// 8 bytes +0x58 de la variante 0x60, que mtkclient no
    /// lee: se guardan tal cual, sin interpretar. None en las
    /// variantes 0x58 y 0x4C (ahí no existe ese campo).
    pub extra: Option<u64>,
}

impl PmtPartition {
    /// Una línea legible: nombre, offset y tamaño.
    pub fn display(&self) -> String {
        format!(
            "{} (offset 0x{:x}, size {} bytes)",
            self.name, self.offset_bytes, self.size_bytes
        )
    }
}

/// Una tabla PMT parseada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PmtTable {
    /// Variante de entrada con la que se parseó.
    pub variant: PmtVariant,
    /// Particiones en uso, en el orden de la tabla.
    pub partitions: Vec<PmtPartition>,
}

// Tabla PMT: revalidación que se conserva para los flujos de borrado.
#[allow(dead_code)]
impl PmtTable {
    /// Busca una partición por nombre, sin distinguir
    /// mayúsculas de minúsculas en ASCII (como en GPT:
    /// "boot", "BOOT" y "Boot" son la misma).
    pub fn find(&self, name: &str) -> Option<&PmtPartition> {
        self.partitions
            .iter()
            .find(|partition| partition.name.eq_ignore_ascii_case(name))
    }

    /// Re-parsea el PMT a partir de datos recién leídos del
    /// equipo y devuelve la tabla nueva. Hay que llamarlo
    /// tras cualquier escritura de partición: la copia en
    /// caché ya no es de fiar. Nunca se reusa la tabla vieja
    /// después de escribir.
    pub fn revalidate(&self, data: &[u8]) -> Result<PmtTable, PmtError> {
        parse_pmt(data)
    }

    /// Una línea por partición, para imprimir la tabla.
    pub fn display(&self) -> String {
        let mut out = String::new();
        for partition in &self.partitions {
            out.push_str(&partition.display());
            out.push('\n');
        }
        out
    }
}

/// Resuelve una partición por nombre a (offset, tamaño) en
/// bytes: la vía obligada para escribir por nombre (nunca por
/// dirección cruda sin resolver antes). La comparación no
/// distingue mayúsculas de minúsculas en ASCII.
pub fn resolve_pmt_partition(name: &str, table: &PmtTable) -> Result<(u64, u64), PmtError> {
    match table.find(name) {
        Some(partition) => Ok((partition.offset_bytes, partition.size_bytes)),
        None => Err(PmtError::PartitionNotFound(name.to_string())),
    }
}

fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u64_le(data: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

/// Parsea una tabla PMT a partir de los bytes que devuelve la
/// DA (DaSession::read_pmt). La variante se decide por
/// candidatos: 0x60 solo si el byte sondeo (0x48) es 0xFF y la
/// longitud es divisible por 0x60; 0x58 y 0x4C solo por
/// divisibilidad de la longitud. Cada candidato se parsea con
/// validación estricta y gana el que más entradas válidas dé;
/// si dos empatan, es error (AmbiguousVariant). Si ningún
/// candidato da entradas válidas, se devuelve el primer error
/// de entrada corrupta si lo hubo, o NoValidEntries.
pub fn parse_pmt(data: &[u8]) -> Result<PmtTable, PmtError> {
    if data.len() < PMT_ENTRY_SIZE_32BIT {
        return Err(PmtError::TooShort);
    }
    if data.len() > PMT_MAX_DATA_LEN {
        return Err(PmtError::DataTooLarge(data.len()));
    }
    let mut candidates = Vec::new();
    if data.get(PMT_PROBE_OFFSET_60) == Some(&PMT_PROBE_VALUE_60)
        && data.len() % PMT_ENTRY_SIZE_60 == 0
    {
        candidates.push(PmtVariant::Entry60);
    }
    if data.len() % PMT_ENTRY_SIZE_64BIT == 0 {
        candidates.push(PmtVariant::Entry58);
    }
    if data.len() % PMT_ENTRY_SIZE_32BIT == 0 {
        candidates.push(PmtVariant::Entry32);
    }
    if candidates.is_empty() {
        return Err(PmtError::BadLength { len: data.len() });
    }
    let mut tables: Vec<PmtTable> = Vec::new();
    let mut first_error: Option<PmtError> = None;
    for variant in candidates {
        match parse_entries(data, variant) {
            Ok(table) => {
                if !table.partitions.is_empty() {
                    tables.push(table);
                }
            }
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if tables.is_empty() {
        return Err(first_error.unwrap_or(PmtError::NoValidEntries));
    }
    // Gana el candidato con más entradas válidas. Un parseo
    // con la variante equivocada apenas da entradas válidas
    // (los campos desalineados salen con nombres no UTF-8 o
    // tamaños cero y el candidato se descarta), y además el
    // número de entradas por variante difiere por el tamaño
    // de entrada, así que el desempate por cantidad es sólido.
    tables.sort_by_key(|table| std::cmp::Reverse(table.partitions.len()));
    if tables.len() > 1 && tables[0].partitions.len() == tables[1].partitions.len() {
        return Err(PmtError::AmbiguousVariant {
            first: tables[0].variant,
            second: tables[1].variant,
        });
    }
    // La lista no está vacía (se devolvió NoValidEntries o el
    // primer error si lo estaba): la primera es la ganadora.
    Ok(tables.swap_remove(0))
}

/// Eventos de la lectura PMT: el núcleo emite uno por
/// partición; cada llamador les da su texto, su idioma y su
/// sumidero (clog! o send_line). Así las 3 lecturas PMT
/// (main, consola, GUI) comparten el núcleo sin compartir
/// el texto.
#[derive(Debug)]
pub enum PmtReadEvent {
    /// Tabla leída (nº de particiones).
    Found { partition_count: usize },
    /// Una partición de la tabla leída (línea display()).
    Partition(String),
    /// La lectura falló.
    ReadFailed { error: super::bulk_channel::ChannelError },
}

/// Núcleo único de lectura PMT (P0-6): lee la tabla con el
/// lector que se le pasa (DaSession::read_pmt) y emite un
/// evento por partición. Solo tiene sentido en NAND, donde
/// no hay GPT.
pub fn read_pmt_table_with_reader(
    read: impl FnOnce() -> Result<PmtTable, super::bulk_channel::ChannelError>,
    on_event: &mut dyn FnMut(PmtReadEvent),
) -> Option<PmtTable> {
    match read() {
        Ok(table) => {
            on_event(PmtReadEvent::Found {
                partition_count: table.partitions.len(),
            });
            for partition in &table.partitions {
                on_event(PmtReadEvent::Partition(partition.display()));
            }
            Some(table)
        }
        Err(error) => {
            on_event(PmtReadEvent::ReadFailed { error });
            None
        }
    }
}

/// Parsea los datos con una variante fija, con validación
/// estricta por entrada. Las entradas todo-cero se saltan
/// (huecos sin uso); cualquier otra entrada inválida es error
/// y descarta al candidato entero.
fn parse_entries(data: &[u8], variant: PmtVariant) -> Result<PmtTable, PmtError> {
    let entry_size = variant.entry_size();
    let count = data.len() / entry_size;
    if count > PMT_MAX_PARTITIONS {
        return Err(PmtError::TooManyEntries(count));
    }
    let mut partitions = Vec::new();
    for index in 0..count {
        let start = index * entry_size;
        let entry = &data[start..start + entry_size];
        // Entrada sin uso: todo ceros.
        if entry.iter().all(|byte| *byte == 0) {
            continue;
        }
        let (name, offset_bytes, size_bytes, flags, extra) = parse_entry(entry, variant, index)?;
        partitions.push(PmtPartition {
            name,
            offset_bytes,
            size_bytes,
            flags,
            extra,
        });
    }
    Ok(PmtTable {
        variant,
        partitions,
    })
}

/// Parsea una entrada PMT con su variante. El nombre son los
/// bytes hasta el primer NUL (UTF-8, sin caracteres de
/// control); el tamaño tiene que ser mayor que cero y
/// offset + tamaño no puede desbordar.
fn parse_entry(
    entry: &[u8],
    variant: PmtVariant,
    index: usize,
) -> Result<(String, u64, u64, u64, Option<u64>), PmtError> {
    let invalid = |reason: &'static str| PmtError::InvalidEntry { index, reason };
    let name_end = entry
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(PMT_NAME_SIZE);
    let name_bytes = &entry[..name_end];
    let name =
        String::from_utf8(name_bytes.to_vec()).map_err(|_| invalid("name is not valid UTF-8"))?;
    if name.is_empty() {
        return Err(invalid("empty name with nonzero fields"));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(invalid("name contains control characters"));
    }
    let (size_bytes, offset_bytes, flags, extra) = match variant {
        PmtVariant::Entry60 => (
            read_u64_le(entry, 0x40).ok_or_else(|| invalid("entry is truncated"))?,
            read_u64_le(entry, 0x50).ok_or_else(|| invalid("entry is truncated"))?,
            read_u64_le(entry, 0x48).ok_or_else(|| invalid("entry is truncated"))?,
            Some(read_u64_le(entry, 0x58).ok_or_else(|| invalid("entry is truncated"))?),
        ),
        PmtVariant::Entry58 => (
            read_u64_le(entry, 0x40).ok_or_else(|| invalid("entry is truncated"))?,
            read_u64_le(entry, 0x48).ok_or_else(|| invalid("entry is truncated"))?,
            read_u64_le(entry, 0x50).ok_or_else(|| invalid("entry is truncated"))?,
            None,
        ),
        PmtVariant::Entry32 => (
            read_u32_le(entry, 0x40)
                .ok_or_else(|| invalid("entry is truncated"))?
                .into(),
            read_u32_le(entry, 0x44)
                .ok_or_else(|| invalid("entry is truncated"))?
                .into(),
            read_u32_le(entry, 0x48)
                .ok_or_else(|| invalid("entry is truncated"))?
                .into(),
            None,
        ),
    };
    if size_bytes == 0 {
        return Err(invalid("size is zero"));
    }
    if offset_bytes.checked_add(size_bytes).is_none() {
        return Err(invalid("offset + size overflows"));
    }
    Ok((name, offset_bytes, size_bytes, flags, extra))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parsea en tests: si falla, el test falla con el error
    /// en el mensaje. (Sin expect(): la regla del proyecto
    /// prohíbe unwrap()/expect()/panic! nuevos, también en
    /// tests; la rama Err es inalcanzable tras el assert.)
    fn parse_ok(data: &[u8]) -> PmtTable {
        let result = parse_pmt(data);
        assert!(
            result.is_ok(),
            "parse_pmt failed: {:?}",
            result.as_ref().err()
        );
        match result {
            Ok(table) => table,
            Err(_) => PmtTable {
                variant: PmtVariant::Entry58,
                partitions: Vec::new(),
            },
        }
    }

    /// Resuelve en tests, con la misma regla que parse_ok.
    fn resolve_ok(name: &str, table: &PmtTable) -> (u64, u64) {
        let result = resolve_pmt_partition(name, table);
        assert!(
            result.is_ok(),
            "resolve_pmt_partition failed: {:?}",
            result.as_ref().err()
        );
        match result {
            Ok(pair) => pair,
            Err(_) => (0, 0),
        }
    }

    /// Construye una entrada de 0x60 bytes (variante 0x60).
    fn entry_60(name: &str, size: u64, flags: u64, offset: u64, extra: u64) -> Vec<u8> {
        let mut entry = vec![0u8; PMT_ENTRY_SIZE_60];
        entry[..name.len()].copy_from_slice(name.as_bytes());
        entry[0x40..0x48].copy_from_slice(&size.to_le_bytes());
        entry[0x48..0x50].copy_from_slice(&flags.to_le_bytes());
        entry[0x50..0x58].copy_from_slice(&offset.to_le_bytes());
        entry[0x58..0x60].copy_from_slice(&extra.to_le_bytes());
        entry
    }

    /// Construye una entrada de 0x58 bytes (variante 64 bits).
    fn entry_58(name: &str, size: u64, offset: u64, flags: u64) -> Vec<u8> {
        let mut entry = vec![0u8; PMT_ENTRY_SIZE_64BIT];
        entry[..name.len()].copy_from_slice(name.as_bytes());
        entry[0x40..0x48].copy_from_slice(&size.to_le_bytes());
        entry[0x48..0x50].copy_from_slice(&offset.to_le_bytes());
        entry[0x50..0x58].copy_from_slice(&flags.to_le_bytes());
        entry
    }

    /// Construye una entrada de 0x4C bytes (variante 32 bits).
    fn entry_32(name: &str, size: u32, offset: u32, flags: u32) -> Vec<u8> {
        let mut entry = vec![0u8; PMT_ENTRY_SIZE_32BIT];
        entry[..name.len()].copy_from_slice(name.as_bytes());
        entry[0x40..0x44].copy_from_slice(&size.to_le_bytes());
        entry[0x44..0x48].copy_from_slice(&offset.to_le_bytes());
        entry[0x48..0x4C].copy_from_slice(&flags.to_le_bytes());
        entry
    }

    #[test]
    fn parses_60_byte_entries() {
        // flags con el byte bajo 0xFF: es el sondeo de la
        // variante 0x60 (mtkclient partdata[0x48] == 0xFF).
        let mut data = entry_60("preloader", 0x40000, 0xFFFF_FFFF_FFFF_FFFF, 0, 0);
        data.extend_from_slice(&entry_60(
            "boot",
            0x2000000,
            0xFFFF_FFFF_FFFF_FFFF,
            0x800000,
            0x1234,
        ));
        let table = parse_ok(&data);
        assert_eq!(table.variant, PmtVariant::Entry60);
        assert_eq!(table.partitions.len(), 2);
        // La búsqueda no distingue mayúsculas.
        let (offset, size) = resolve_ok("BOOT", &table);
        assert_eq!(offset, 0x800000);
        assert_eq!(size, 0x2000000);
        assert_eq!(table.partitions[1].extra, Some(0x1234));
    }

    #[test]
    fn parses_58_byte_entries() {
        let mut data = entry_58("boot", 0x1000000, 0x1000000, 1);
        data.extend_from_slice(&entry_58("recovery", 0x1000000, 0x2000000, 2));
        let table = parse_ok(&data);
        assert_eq!(table.variant, PmtVariant::Entry58);
        assert_eq!(table.partitions.len(), 2);
        assert_eq!(table.partitions[0].offset_bytes, 0x1000000);
        assert_eq!(table.partitions[1].flags, 2);
        assert_eq!(table.partitions[1].extra, None);
    }

    #[test]
    fn parses_32_bit_entries() {
        let data = entry_32("boot", 0x100000, 0x100000, 3);
        let table = parse_ok(&data);
        assert_eq!(table.variant, PmtVariant::Entry32);
        assert_eq!(table.partitions.len(), 1);
        assert_eq!(table.partitions[0].size_bytes, 0x100000);
        assert_eq!(table.partitions[0].flags, 3);
    }

    #[test]
    fn skips_all_zero_entries() {
        let mut data = entry_58("boot", 0x1000000, 0x1000000, 1);
        data.extend_from_slice(&vec![0u8; PMT_ENTRY_SIZE_64BIT]);
        let table = parse_ok(&data);
        assert_eq!(table.partitions.len(), 1);
    }

    #[test]
    fn rejects_short_and_bad_length_data() {
        assert_eq!(parse_pmt(&[0u8; 10]), Err(PmtError::TooShort));
        // 100 bytes: no es múltiplo de 0x60, 0x58 ni 0x4C.
        assert_eq!(
            parse_pmt(&[0u8; 100]),
            Err(PmtError::BadLength { len: 100 })
        );
    }

    #[test]
    fn rejects_all_zero_data() {
        assert_eq!(
            parse_pmt(&vec![0u8; PMT_ENTRY_SIZE_64BIT]),
            Err(PmtError::NoValidEntries)
        );
    }

    #[test]
    fn rejects_zero_size_entry() {
        let data = entry_58("boot", 0, 0x1000000, 1);
        assert_eq!(
            parse_pmt(&data),
            Err(PmtError::InvalidEntry {
                index: 0,
                reason: "size is zero"
            })
        );
    }

    #[test]
    fn rejects_ambiguous_variants() {
        // 1672 bytes = 19 entradas de 0x58 = 22 de 0x4C. Una
        // sola entrada 0x4C válida ("boot") y el resto ceros:
        // el parseo 0x58 también da una sola entrada válida
        // ("boot", con tamaño y offset desalineados pero
        // estructuralmente válidos), así que hay empate y no
        // se adivina la variante.
        let mut data = entry_32("boot", 0x100000, 0x100000, 3);
        data.resize(19 * PMT_ENTRY_SIZE_64BIT, 0);
        assert_eq!(
            parse_pmt(&data),
            Err(PmtError::AmbiguousVariant {
                first: PmtVariant::Entry58,
                second: PmtVariant::Entry32,
            })
        );
    }

    #[test]
    fn resolve_reports_missing_partition() {
        let data = entry_58("boot", 0x1000000, 0x1000000, 1);
        let table = parse_ok(&data);
        assert_eq!(
            resolve_pmt_partition("system", &table),
            Err(PmtError::PartitionNotFound("system".to_string()))
        );
    }

    /// Recoge los eventos del núcleo como líneas legibles.
    fn push_pmt_event(event: PmtReadEvent, events: &mut Vec<String>) {
        match event {
            PmtReadEvent::Found { partition_count } => {
                events.push(format!("found {partition_count}"));
            }
            PmtReadEvent::Partition(display) => {
                events.push(format!("partition {display}"));
            }
            PmtReadEvent::ReadFailed { .. } => {
                events.push("read-failed".to_string());
            }
        }
    }

    fn pmt_table_with_one_partition() -> PmtTable {
        PmtTable {
            variant: PmtVariant::Entry60,
            partitions: vec![PmtPartition {
                name: "boot".to_string(),
                offset_bytes: 0x1000,
                size_bytes: 0x2000,
                flags: 0,
                extra: None,
            }],
        }
    }

    #[test]
    fn read_pmt_table_with_reader_returns_table() {
        let fixture = pmt_table_with_one_partition();
        let mut events = Vec::new();
        let table = read_pmt_table_with_reader(
            || Ok(fixture.clone()),
            &mut |event| push_pmt_event(event, &mut events),
        );
        let table = table.expect("PMT");
        assert_eq!(table.partitions.len(), 1);
        assert_eq!(table.partitions[0].name, "boot");
        assert_eq!(
            events,
            vec![
                "found 1",
                "partition boot (offset 0x1000, size 8192 bytes)"
            ]
        );
    }

    #[test]
    fn read_pmt_table_with_reader_returns_none_on_error() {
        let mut events = Vec::new();
        let table = read_pmt_table_with_reader(
            || {
                Err(crate::core::bulk_channel::ChannelError::Protocol(
                    "boom".to_string(),
                ))
            },
            &mut |event| push_pmt_event(event, &mut events),
        );
        assert!(table.is_none());
        assert_eq!(events, vec!["read-failed"]);
    }
}
