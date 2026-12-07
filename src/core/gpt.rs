// core/gpt.rs — Tabla de particiones GPT (UEFI), pura: sin I/O,
// sin abrir dispositivos, sin escribir nada.
//
// Punto 8 de la §13.6 de docs/learning-resources.md. La tabla se
// parsea a partir de bytes ya leídos del equipo (por ejemplo,
// los primeros 34 sectores con DaSession::read_flash) y sirve
// para resolver una partición por nombre antes de escribir
// (resolve_partition + DaSession::write_partition), en vez de
// escribir por dirección cruda.
//
// Verificado contra el estándar UEFI (GPT Header: firma
// "EFI PART", 92 bytes; entrada de 128 bytes: GUID de tipo,
// GUID único, first_lba, last_lba, atributos, nombre UTF-16LE
// de 36 unidades) y contra Penumbra (core/src/storage/gpt.rs,
// vía §12.2 de docs/learning-resources.md): GPT_SIZE 32 KiB,
// MAX_GPT_PARTS 128, la detección prueba la SGPT (último
// sector) con tamaños de sector [512, 1024, 2048, 4096, 8192]
// y luego la PGPT en LBA1, entry_size 0 o > 32 KiB es error,
// num_entries*entry_size con checked_mul, se saltan las
// entradas sin uso (GUID de tipo cero O first_lba == 0) y las
// de last_lba < first_lba, y los CRC32 de cabecera y de
// entradas se validan (GptChecksumMismatch si fallan).
//
// Lo que NO hace este módulo, a propósito:
// - Reconstruir ni escribir una GPT (from_partitions/to_bytes):
//   en Penumbra es con pérdida (GUID de tipo BASIC_DATA en
//   todas las entradas, UUIDs nuevos aleatorios, sin MBR
//   protector). Escribir una GPT reconstruida puede dejar el
//   equipo sin arrancar; queda fuera de este paso.
// - PMT (tabla de particiones de MediaTek, read_pmt 0xA5,
//   LEGACY_READ_PMT_CMD en mtk/da/legacy.rs, tres variantes):
//   los equipos NAND sin GPT la necesitarán después; aquí
//   queda como TODO explícito.
// - Re-validación tras escribir: el llamador DEBE releer la
//   GPT del equipo tras cualquier escritura de GPT/partición
//   y volver a parsearla antes de fiarse de la copia en caché
//   (Penumbra invalida su caché con set_partitions(vec![])).
//   Para eso está GptTable::revalidate().
//
// Dos variantes de parseo, una sola implementación:
// - parse_gpt(): estricta (estándar UEFI + Penumbra): prueba la
//   SGPT, valida los CRC32 de cabecera y de entradas, exige
//   header_size 92, acepta hasta 128 entradas de al menos 1 byte
//   y salta las entradas con first_lba == 0. La usan el DA de
//   MediaTek (write_partition) y main.rs.
// - parse_gpt_lenient(): laxa, compatible con el parseo histórico
//   de Firehose (qualcomm/firehose.rs): solo mira la PGPT (LBA1),
//   no valida CRCs ni header_size, acepta hasta 512 entradas de
//   al menos 56 bytes y NO salta las entradas con first_lba == 0.
//   Un equipo con la GPT sin CRC válido se seguiría leyendo como
//   antes; con la variante estricta, find_partition() fallaría
//   donde antes funcionaba. El resto es igual en las dos: la
//   aritmética es comprobada (sin desbordes) y el array de
//   entradas tiene que caber en los datos leídos.

/// Firma de la cabecera GPT ("EFI PART").
pub const GPT_SIGNATURE: &[u8] = b"EFI PART";

/// Tamaño de la cabecera GPT en bytes (UEFI: 92).
pub const GPT_HEADER_SIZE: usize = 92;

/// Tamaño máximo de una entrada de partición (GPT_SIZE de
/// Penumbra, 32 KiB): un entry_size mayor es corrupto.
pub const GPT_MAX_ENTRY_SIZE: usize = 32 * 1024;

/// Máximo de particiones que se parsean (MAX_GPT_PARTS de
/// Penumbra): una tabla con más entradas se rechaza.
pub const GPT_MAX_PARTITIONS: usize = 128;

/// Offset del nombre dentro de una entrada (56 bytes).
pub const GPT_ENTRY_NAME_OFFSET: usize = 56;

/// Unidades UTF-16 del nombre de una partición (36).
pub const GPT_ENTRY_NAME_UNITS: usize = 36;

/// Tamaños de sector que se prueban al buscar la SGPT
/// (cabecera de respaldo, último sector), como Penumbra.
pub const GPT_SECTOR_SIZES: [usize; 5] = [512, 1024, 2048, 4096, 8192];

/// Tabla CRC-32 IEEE (polinomio reflejado 0xEDB88320),
/// generada en tiempo de compilación: sin dependencias.
const fn make_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut j = 0;
        while j < 8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB88320;
            } else {
                crc >>= 1;
            }
            j += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC32_TABLE: [u32; 256] = make_crc32_table();

/// Actualiza un CRC-32 IEEE en curso: `state` es el estado
/// crudo (empieza en 0xFFFF_FFFF); el CRC final es
/// `state ^ 0xFFFF_FFFF`. Para verificar un CRC por tramos
/// (p. ej. los chunks CRC32 de una imagen sparse) sin
/// cargar todo en RAM.
pub fn crc32_update(mut state: u32, data: &[u8]) -> u32 {
    for &byte in data {
        let index = ((state ^ byte as u32) & 0xFF) as usize;
        state = (state >> 8) ^ CRC32_TABLE[index];
    }
    state
}

/// CRC-32 IEEE (init 0xFFFFFFFF, xorout 0xFFFFFFFF), el que
/// usa la GPT para la cabecera y para el array de entradas.
pub fn crc32_ieee(data: &[u8]) -> u32 {
    crc32_update(0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

/// Errores del parseo de GPT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GptError {
    /// Los datos son demasiado cortos para la cabecera.
    TooShort,
    /// No hay ninguna cabecera "EFI PART" (ni PGPT ni SGPT).
    NoSignature,
    /// Tamaño de sector inválido (0).
    InvalidSectorSize(usize),
    /// La cabecera no mide 92 bytes.
    BadHeaderSize(u32),
    /// El tamaño de entrada está fuera del rango aceptado
    /// (`min` es 1 en la variante estricta y 56 en la laxa;
    /// el máximo es 32 KiB en las dos).
    BadEntrySize { size: u32, min: usize },
    /// La tabla no trae ninguna entrada.
    NoEntries,
    /// La tabla trae más entradas que el máximo aceptado
    /// (`max` es 128 en la variante estricta y 512 en la laxa).
    TooManyEntries { count: u32, max: usize },
    /// num_entries * entry_size (o la dirección del array)
    /// desborda el entero.
    EntryArrayOverflow,
    /// El array de entradas sale de los datos leídos.
    EntriesOutOfRange,
    /// El CRC32 de la cabecera o del array de entradas no
    /// coincide: `section` es "header" o "entries".
    GptChecksumMismatch {
        section: &'static str,
        expected: u32,
        computed: u32,
    },
    /// No hay ninguna partición con ese nombre.
    PartitionNotFound(String),
    /// La partición es más pequeña que los datos a escribir.
    // Error de partición pequeña: variante del protocolo GPT que se conserva.
    #[allow(dead_code)]
    PartitionTooSmall {
        name: String,
        needed: u64,
        available: u64,
    },
}

impl std::fmt::Display for GptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GptError::TooShort => write!(f, "GPT data too short for a header"),
            GptError::NoSignature => write!(f, "no GPT signature (\"EFI PART\") found"),
            GptError::InvalidSectorSize(size) => {
                write!(f, "invalid GPT sector size: {size}")
            }
            GptError::BadHeaderSize(size) => {
                write!(f, "GPT header size is {size}, expected {GPT_HEADER_SIZE}")
            }
            GptError::BadEntrySize { size, min } => {
                write!(
                    f,
                    "GPT entry size is {size}, expected {min}..={GPT_MAX_ENTRY_SIZE}"
                )
            }
            GptError::NoEntries => write!(f, "GPT table has no entries"),
            GptError::TooManyEntries { count, max } => write!(
                f,
                "GPT table has {count} entries, max is {max}"
            ),
            GptError::EntryArrayOverflow => {
                write!(f, "GPT entry array address or size overflows")
            }
            GptError::EntriesOutOfRange => {
                write!(f, "GPT entry array extends past the data read")
            }
            GptError::GptChecksumMismatch {
                section,
                expected,
                computed,
            } => write!(
                f,
                "GPT {section} checksum mismatch: expected 0x{expected:08x}, computed 0x{computed:08x}"
            ),
            GptError::PartitionNotFound(name) => {
                write!(f, "GPT partition not found: {name}")
            }
            GptError::PartitionTooSmall {
                name,
                needed,
                available,
            } => write!(
                f,
                "GPT partition {name} is too small: {available} bytes, need {needed}"
            ),
        }
    }
}

impl std::error::Error for GptError {}

/// Una partición de la tabla GPT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptPartition {
    /// Nombre (UTF-16LE, recortado por el primer NUL y por
    /// los espacios finales).
    pub name: String,
    /// GUID de tipo (16 bytes, tal cual en disco).
    pub type_guid: [u8; 16],
    /// GUID único de la partición (16 bytes).
    pub unique_guid: [u8; 16],
    /// Primer LBA de la partición.
    pub first_lba: u64,
    /// Último LBA de la partición (incluido).
    pub last_lba: u64,
    /// Tamaño en bytes: (last_lba - first_lba + 1) * sector.
    pub size_bytes: u64,
    /// Offset en bytes desde el inicio del área de usuario:
    /// first_lba * sector.
    pub offset_bytes: u64,
}

impl GptPartition {
    /// Una línea legible: nombre, offset y tamaño.
    pub fn display(&self) -> String {
        format!(
            "{} (offset 0x{:x}, size {} bytes)",
            self.name, self.offset_bytes, self.size_bytes
        )
    }
}

/// Una tabla GPT parseada (primaria o de respaldo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptTable {
    /// Tamaño de sector con el que se parseó (bytes).
    pub sector_size: usize,
    /// Particiones en uso, en el orden de la tabla.
    pub partitions: Vec<GptPartition>,
    /// GUID del disco (16 bytes, tal cual en disco).
    pub disk_guid: [u8; 16],
    /// Primer LBA usable.
    pub first_usable_lba: u64,
    /// Último LBA usable.
    pub last_usable_lba: u64,
    /// LBA de esta cabecera (1 si es la primaria, el último
    /// sector si es la de respaldo).
    pub header_lba: u64,
    /// LBA de la otra cabecera.
    pub alternate_lba: u64,
    /// true si se parseó la cabecera de respaldo (SGPT).
    pub backup: bool,
}

// Tabla GPT: consultas y revalidación que se conservan para los flujos de flasheo.
#[allow(dead_code)]
impl GptTable {
    /// Busca una partición por nombre, sin distinguir
    /// mayúsculas de minúsculas en ASCII (como hacen las
    /// herramientas: "boot", "BOOT" y "Boot" son la misma).
    pub fn find(&self, name: &str) -> Option<&GptPartition> {
        self.partitions
            .iter()
            .find(|partition| partition.name.eq_ignore_ascii_case(name))
    }

    /// Tamaño total del disco según la GPT: (último LBA + 1)
    /// * sector. Saturante: un alternate_lba corrupto no
    /// desborda, devuelve u64::MAX.
    pub fn total_size_bytes(&self) -> u64 {
        let last = self.header_lba.max(self.alternate_lba);
        last.saturating_add(1)
            .saturating_mul(self.sector_size as u64)
    }

    /// Re-parsea la GPT a partir de datos recién leídos del
    /// equipo y devuelve la tabla nueva. Hay que llamarlo
    /// tras cualquier escritura de GPT/partición: la copia en
    /// caché ya no es de fiar (Penumbra invalida su caché con
    /// set_partitions(vec![])). Nunca se reusa la tabla vieja
    /// después de escribir.
    pub fn revalidate(&self, data: &[u8]) -> Result<GptTable, GptError> {
        parse_gpt(data, self.sector_size)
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
pub fn resolve_partition(name: &str, table: &GptTable) -> Result<(u64, u64), GptError> {
    match table.find(name) {
        Some(partition) => Ok((partition.offset_bytes, partition.size_bytes)),
        None => Err(GptError::PartitionNotFound(name.to_string())),
    }
}

/// ¿Es seguro usar `name` como componente de un nombre de
/// fichero de backup? Rechaza nombres vacíos, separadores
/// (`/` y `\`), los componentes `.` y `..` y caracteres de
/// control o NUL: un nombre de partición GPT viene del equipo
/// (o lo teclea el usuario) y nunca debe salirse de la carpeta
/// de backup con `dir.join(...)`.
pub fn is_safe_backup_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(|c| c.is_control())
}

fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u64_le(data: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

/// Parsea una tabla GPT a partir de los bytes leídos del
/// equipo. Prueba primero la SGPT (cabecera de respaldo, en
/// el último sector, con tamaños de sector 512..8192) y luego
/// la PGPT (cabecera en LBA1, offset = sector_size). Con los
/// primeros 34 sectores (lo que lee el ejemplo) solo se puede
/// encontrar la PGPT: la SGPT vive al final del disco.
/// Es la variante estricta (ver GptParseOptions::STRICT).
pub fn parse_gpt(data: &[u8], sector_size: usize) -> Result<GptTable, GptError> {
    parse_gpt_with(data, sector_size, GptParseOptions::STRICT)
}

/// Como parse_gpt(), pero con las reglas laxas del parseo
/// histórico de Firehose (ver GptParseOptions::LENIENT): solo
/// la PGPT, sin validar CRCs ni header_size, hasta 512
/// entradas de al menos 56 bytes, sin saltar first_lba == 0.
/// La usa qualcomm/firehose.rs (read_gpt) para que un equipo
/// con la GPT sin CRC válido se siga leyendo como antes.
pub fn parse_gpt_lenient(data: &[u8], sector_size: usize) -> Result<GptTable, GptError> {
    parse_gpt_with(data, sector_size, GptParseOptions::LENIENT)
}

/// Eventos del bucle de lectura GPT: el núcleo emite uno por
/// intento y por partición; cada llamador les da su texto, su
/// idioma y su sumidero (clog! o send_line). Así las 6
/// lecturas GPT (main, consola, GUI × legacy/XFlash) comparten
/// el bucle sin compartir el texto.
#[derive(Debug)]
pub enum GptReadEvent {
    /// Tabla encontrada (nº de particiones, tamaño de sector).
    Found {
        partition_count: usize,
        sector_size: usize,
    },
    /// Una partición de la tabla encontrada (línea display()).
    Partition(String),
    /// parse_gpt falló con este tamaño de sector: se prueba
    /// el siguiente.
    ParseFailed { sector_size: usize, error: GptError },
    /// La lectura falló con este tamaño de sector: se para.
    ReadFailed {
        sector_size: usize,
        error: super::bulk_channel::ChannelError,
    },
}

/// Núcleo único de lectura GPT (P0-6): prueba los tamaños de
/// sector [512, 4096] con el lector que se le pasa (DA legacy
/// o XFlash), parsea los primeros 34 sectores y emite un
/// evento por intento. No cambia ni un byte leído ni el orden
/// de intentos: un fallo de lectura para (como antes) y un
/// fallo de parseo prueba el siguiente tamaño.
pub fn read_gpt_table_with_reader(
    total_size_bytes: u64,
    read: &mut dyn FnMut(u32) -> Result<Vec<u8>, super::bulk_channel::ChannelError>,
    on_event: &mut dyn FnMut(GptReadEvent),
) -> Option<GptTable> {
    for sector_size in [512usize, 4096usize] {
        let bytes_needed = 34 * sector_size;
        if bytes_needed as u64 > total_size_bytes {
            continue;
        }
        // El lector toma u32: si algún día crece el tamaño de
        // sector, se salta ese tamaño en vez de leer con un
        // tamaño truncado en silencio (DeepSeek/Gemini).
        let Ok(bytes_needed) = u32::try_from(bytes_needed) else {
            continue;
        };
        match read(bytes_needed) {
            Ok(bytes) => match parse_gpt(&bytes, sector_size) {
                Ok(table) => {
                    on_event(GptReadEvent::Found {
                        partition_count: table.partitions.len(),
                        sector_size,
                    });
                    for partition in &table.partitions {
                        on_event(GptReadEvent::Partition(partition.display()));
                    }
                    return Some(table);
                }
                Err(error) => on_event(GptReadEvent::ParseFailed { sector_size, error }),
            },
            Err(error) => {
                on_event(GptReadEvent::ReadFailed { sector_size, error });
                return None;
            }
        }
    }
    None
}

/// Opciones internas del parseo GPT. Las dos variantes públicas
/// (parse_gpt y parse_gpt_lenient) son la misma implementación
/// con opciones distintas; así no hay dos parseos que mantener.
#[derive(Debug, Clone, Copy)]
struct GptParseOptions {
    /// Probar primero la cabecera de respaldo (SGPT).
    probe_backup: bool,
    /// Validar los CRC32 de cabecera y de entradas.
    validate_checksums: bool,
    /// Exigir header_size == 92.
    validate_header_size: bool,
    /// Nº máximo de entradas aceptadas.
    max_entries: usize,
    /// Tamaño mínimo de entrada aceptado.
    min_entry_size: usize,
    /// Saltar las entradas con first_lba == 0 (sin uso).
    skip_zero_first_lba: bool,
}

impl GptParseOptions {
    /// Estricta (estándar UEFI + Penumbra).
    const STRICT: Self = Self {
        probe_backup: true,
        validate_checksums: true,
        validate_header_size: true,
        max_entries: GPT_MAX_PARTITIONS,
        min_entry_size: 1,
        skip_zero_first_lba: true,
    };
    /// Laxa (compatible con el parseo histórico de Firehose):
    /// sin SGPT ni CRCs, hasta 512 entradas de al menos 56
    /// bytes, sin saltar first_lba == 0.
    const LENIENT: Self = Self {
        probe_backup: false,
        validate_checksums: false,
        validate_header_size: false,
        max_entries: 512,
        min_entry_size: 56,
        skip_zero_first_lba: false,
    };
}

fn parse_gpt_with(
    data: &[u8],
    sector_size: usize,
    options: GptParseOptions,
) -> Result<GptTable, GptError> {
    if sector_size == 0 {
        return Err(GptError::InvalidSectorSize(sector_size));
    }
    // SGPT primero, como Penumbra: la cabecera de respaldo
    // está en el último sector; su sector se prueba con la
    // lista (el buffer tiene que ser un número entero de
    // sectores para que el último sector sea localizable).
    // La variante laxa no la prueba: Firehose solo lee los
    // primeros 34 sectores y la SGPT vive al final del disco.
    if options.probe_backup {
        for probe_size in GPT_SECTOR_SIZES {
            let Some(double) = probe_size.checked_mul(2) else {
                continue;
            };
            if data.len() < double || data.len() % probe_size != 0 {
                continue;
            }
            let offset = data.len() - probe_size;
            if data.get(offset..offset + 8) == Some(GPT_SIGNATURE) {
                return parse_header_at(data, offset, probe_size, true, options);
            }
        }
    }
    // PGPT: cabecera en LBA1 (offset = sector_size).
    if data.len() >= sector_size.saturating_add(GPT_HEADER_SIZE)
        && data.get(sector_size..sector_size + 8) == Some(GPT_SIGNATURE)
    {
        return parse_header_at(data, sector_size, sector_size, false, options);
    }
    Err(GptError::NoSignature)
}

/// Parsea una cabecera GPT en `offset` (sector `sector_size`)
/// y valida firma, tamaño, CRCs y límites del array.
fn parse_header_at(
    data: &[u8],
    offset: usize,
    sector_size: usize,
    backup: bool,
    options: GptParseOptions,
) -> Result<GptTable, GptError> {
    let Some(header_end) = offset.checked_add(GPT_HEADER_SIZE) else {
        return Err(GptError::EntryArrayOverflow);
    };
    if data.len() < header_end {
        return Err(GptError::TooShort);
    }
    if data.get(offset..offset + 8) != Some(GPT_SIGNATURE) {
        return Err(GptError::NoSignature);
    }
    let header_size = read_u32_le(data, offset + 12).ok_or(GptError::TooShort)?;
    if options.validate_header_size && header_size as usize != GPT_HEADER_SIZE {
        return Err(GptError::BadHeaderSize(header_size));
    }
    let header_crc = read_u32_le(data, offset + 16).ok_or(GptError::TooShort)?;
    let my_lba = read_u64_le(data, offset + 24).ok_or(GptError::TooShort)?;
    let alternate_lba = read_u64_le(data, offset + 32).ok_or(GptError::TooShort)?;
    let first_usable_lba = read_u64_le(data, offset + 40).ok_or(GptError::TooShort)?;
    let last_usable_lba = read_u64_le(data, offset + 48).ok_or(GptError::TooShort)?;
    let disk_guid: [u8; 16] = match data.get(offset + 56..offset + 72) {
        Some(bytes) => match bytes.try_into() {
            Ok(guid) => guid,
            Err(_) => return Err(GptError::TooShort),
        },
        None => return Err(GptError::TooShort),
    };
    let entry_lba = read_u64_le(data, offset + 72).ok_or(GptError::TooShort)?;
    let num_entries = read_u32_le(data, offset + 80).ok_or(GptError::TooShort)?;
    let entry_size = read_u32_le(data, offset + 84).ok_or(GptError::TooShort)?;
    let entries_crc = read_u32_le(data, offset + 88).ok_or(GptError::TooShort)?;

    if (entry_size as usize) < options.min_entry_size || entry_size as usize > GPT_MAX_ENTRY_SIZE {
        return Err(GptError::BadEntrySize {
            size: entry_size,
            min: options.min_entry_size,
        });
    }
    if num_entries == 0 {
        return Err(GptError::NoEntries);
    }
    if num_entries as usize > options.max_entries {
        return Err(GptError::TooManyEntries {
            count: num_entries,
            max: options.max_entries,
        });
    }
    let array_bytes = (num_entries as usize)
        .checked_mul(entry_size as usize)
        .ok_or(GptError::EntryArrayOverflow)?;
    let entries_start = (entry_lba as u64)
        .checked_mul(sector_size as u64)
        .ok_or(GptError::EntryArrayOverflow)?;
    let entries_end = entries_start
        .checked_add(array_bytes as u64)
        .ok_or(GptError::EntryArrayOverflow)?;
    if entries_end > data.len() as u64 {
        return Err(GptError::EntriesOutOfRange);
    }
    let entries_start = entries_start as usize;
    let entries_end = entries_end as usize;

    // CRC32 de la cabecera y del array de entradas. La variante
    // laxa no los valida: es lo que hacía el parseo histórico de
    // Firehose (una GPT sin CRC válido se seguía leyendo).
    if options.validate_checksums {
        // CRC32 de la cabecera: se calcula sobre header_size
        // bytes con el campo del CRC (offset 16, 4 bytes) a cero.
        let mut header_bytes = [0u8; GPT_HEADER_SIZE];
        header_bytes.copy_from_slice(&data[offset..offset + GPT_HEADER_SIZE]);
        header_bytes[16..20].copy_from_slice(&[0, 0, 0, 0]);
        let computed_header_crc = crc32_ieee(&header_bytes);
        if computed_header_crc != header_crc {
            return Err(GptError::GptChecksumMismatch {
                section: "header",
                expected: header_crc,
                computed: computed_header_crc,
            });
        }
        // CRC32 del array de entradas completo.
        let computed_entries_crc = crc32_ieee(&data[entries_start..entries_end]);
        if computed_entries_crc != entries_crc {
            return Err(GptError::GptChecksumMismatch {
                section: "entries",
                expected: entries_crc,
                computed: computed_entries_crc,
            });
        }
    }

    let mut partitions = Vec::new();
    for index in 0..num_entries as usize {
        let entry_offset = match entries_start.checked_add(
            index
                .checked_mul(entry_size as usize)
                .ok_or(GptError::EntryArrayOverflow)?,
        ) {
            Some(value) => value,
            None => return Err(GptError::EntryArrayOverflow),
        };
        let Some(entry_end) = entry_offset.checked_add(entry_size as usize) else {
            return Err(GptError::EntryArrayOverflow);
        };
        if entry_end > entries_end {
            return Err(GptError::EntriesOutOfRange);
        }
        let entry = &data[entry_offset..entry_end];
        let type_guid: [u8; 16] = match entry.get(0..16) {
            Some(bytes) => match bytes.try_into() {
                Ok(guid) => guid,
                Err(_) => continue,
            },
            None => continue,
        };
        // Entrada sin uso: GUID de tipo cero.
        if type_guid == [0u8; 16] {
            continue;
        }
        let unique_guid: [u8; 16] = match entry.get(16..32) {
            Some(bytes) => match bytes.try_into() {
                Ok(guid) => guid,
                Err(_) => continue,
            },
            None => continue,
        };
        let first_lba = match read_u64_le(entry, 32) {
            Some(value) => value,
            None => continue,
        };
        // Entrada sin uso: first_lba == 0. La variante laxa no
        // la salta: el parseo histórico de Firehose la incluía.
        if options.skip_zero_first_lba && first_lba == 0 {
            continue;
        }
        let last_lba = match read_u64_le(entry, 40) {
            Some(value) => value,
            None => continue,
        };
        // Entrada corrupta: el final va antes que el inicio.
        if last_lba < first_lba {
            continue;
        }
        // Nombre UTF-16LE (36 unidades en el offset 56,
        // recortado si la entrada es más corta que 128 bytes).
        let name_units = if entry_size as usize > GPT_ENTRY_NAME_OFFSET {
            ((entry_size as usize - GPT_ENTRY_NAME_OFFSET) / 2).min(GPT_ENTRY_NAME_UNITS)
        } else {
            0
        };
        let mut units = Vec::with_capacity(name_units);
        for unit_index in 0..name_units {
            let byte_offset = GPT_ENTRY_NAME_OFFSET + unit_index * 2;
            let Some(unit) = entry
                .get(byte_offset..byte_offset + 2)
                .and_then(|bytes| bytes.try_into().ok())
                .map(u16::from_le_bytes)
            else {
                break;
            };
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        let name = String::from_utf16_lossy(&units)
            .trim_end_matches(['\0', ' '])
            .to_string();
        let Some(offset_bytes) = first_lba.checked_mul(sector_size as u64) else {
            continue;
        };
        let Some(size_bytes) = last_lba
            .checked_sub(first_lba)
            .and_then(|span| span.checked_add(1))
            .and_then(|sectors| sectors.checked_mul(sector_size as u64))
        else {
            continue;
        };
        partitions.push(GptPartition {
            name,
            type_guid,
            unique_guid,
            first_lba,
            last_lba,
            size_bytes,
            offset_bytes,
        });
    }
    Ok(GptTable {
        sector_size,
        partitions,
        disk_guid,
        first_usable_lba,
        last_usable_lba,
        header_lba: my_lba,
        alternate_lba,
        backup,
    })
}

// PMT (tabla de particiones de MediaTek, read_pmt 0xA5,
// LEGACY_READ_PMT_CMD en mtk/da/legacy.rs, tres variantes):
// implementado en core/pmt.rs (parse_pmt, PmtTable,
// resolve_pmt_partition), con DaSession::read_pmt para leerla
// del equipo y write_partition_pmt / read_partition_pmt como
// alternativa a la GPT en equipos sin ella (típico en NAND).
// La re-validación tras escribir es igual que en GPT: releer
// el PMT del equipo y volver a parsearlo (PmtTable::revalidate).

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_backup_name_accepts_plain_partition_names() {
        for name in [
            "frp",
            "boot_a",
            "persist",
            "userdata",
            "PERSISTENT",
            "modem-1",
        ] {
            assert!(is_safe_backup_name(name), "{name:?} debe aceptarse");
        }
    }

    #[test]
    fn safe_backup_name_rejects_separators_and_dot_components() {
        for name in [
            "", ".", "..", "../evil", "a/b", "a\\b", "..\\evil", "a/../b",
        ] {
            assert!(!is_safe_backup_name(name), "{name:?} debe rechazarse");
        }
    }

    #[test]
    fn safe_backup_name_rejects_control_chars_and_nul() {
        assert!(!is_safe_backup_name("a\0b"));
        assert!(!is_safe_backup_name("a\tb"));
        assert!(!is_safe_backup_name("a\nb"));
    }

    /// 34 sectores con una GPT estricta válida: cabecera en
    /// LBA1, array de 128 entradas de 128 B en LBA2, una
    /// entrada "boot" y el resto a cero (o ninguna entrada si
    /// `with_boot` es false). Los CRC32 son los que parse_gpt
    /// exige.
    fn gpt_bytes_with_one_partition(sector_size: usize, with_boot: bool) -> Vec<u8> {
        let mut data = vec![0u8; 34 * sector_size];
        let entry_size = 128usize;
        let num_entries = 128u32;
        let entries_start = 2 * sector_size;
        if with_boot {
            let entry = &mut data[entries_start..entries_start + entry_size];
            entry[0..16].copy_from_slice(&[1u8; 16]); // type GUID
            entry[16..32].copy_from_slice(&[2u8; 16]); // unique GUID
            entry[32..40].copy_from_slice(&34u64.to_le_bytes()); // first_lba
            entry[40..48].copy_from_slice(&100u64.to_le_bytes()); // last_lba
            for (i, unit) in "boot".encode_utf16().enumerate() {
                entry[56 + i * 2..58 + i * 2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        let entries_crc =
            crc32_ieee(&data[entries_start..entries_start + num_entries as usize * entry_size]);
        let header = sector_size;
        data[header..header + 8].copy_from_slice(GPT_SIGNATURE);
        data[header + 8..header + 12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        data[header + 12..header + 16].copy_from_slice(&92u32.to_le_bytes());
        data[header + 24..header + 32].copy_from_slice(&1u64.to_le_bytes());
        data[header + 32..header + 40].copy_from_slice(&33u64.to_le_bytes());
        data[header + 40..header + 48].copy_from_slice(&34u64.to_le_bytes());
        data[header + 48..header + 56].copy_from_slice(&1000u64.to_le_bytes());
        data[header + 72..header + 80].copy_from_slice(&2u64.to_le_bytes());
        data[header + 80..header + 84].copy_from_slice(&num_entries.to_le_bytes());
        data[header + 84..header + 88].copy_from_slice(&128u32.to_le_bytes());
        data[header + 88..header + 92].copy_from_slice(&entries_crc.to_le_bytes());
        let mut header_bytes = [0u8; GPT_HEADER_SIZE];
        header_bytes.copy_from_slice(&data[header..header + GPT_HEADER_SIZE]);
        let header_crc = crc32_ieee(&header_bytes);
        data[header + 16..header + 20].copy_from_slice(&header_crc.to_le_bytes());
        data
    }

    /// Recoge los eventos del núcleo como líneas legibles.
    fn push_gpt_event(event: GptReadEvent, events: &mut Vec<String>) {
        match event {
            GptReadEvent::Found {
                partition_count,
                sector_size,
            } => events.push(format!("found {partition_count} {sector_size}")),
            GptReadEvent::Partition(display) => events.push(format!("partition {display}")),
            GptReadEvent::ParseFailed { sector_size, .. } => {
                events.push(format!("parse-failed {sector_size}"));
            }
            GptReadEvent::ReadFailed { sector_size, .. } => {
                events.push(format!("read-failed {sector_size}"));
            }
        }
    }

    #[test]
    fn read_gpt_table_with_reader_finds_gpt_at_512() {
        let fixture = gpt_bytes_with_one_partition(512, true);
        let mut events = Vec::new();
        let mut calls = Vec::new();
        let table = read_gpt_table_with_reader(
            30_000_000_000,
            &mut |bytes_needed| {
                calls.push(bytes_needed);
                Ok(fixture.clone())
            },
            &mut |event| push_gpt_event(event, &mut events),
        );
        let table = table.expect("GPT at 512");
        assert_eq!(table.sector_size, 512);
        assert_eq!(table.partitions.len(), 1);
        assert_eq!(table.partitions[0].name, "boot");
        assert_eq!(calls, vec![34 * 512]);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], "found 1 512");
        assert!(events[1].starts_with("partition boot "));
    }

    #[test]
    fn read_gpt_table_with_reader_falls_back_to_4096_on_parse_failure() {
        let fixture_4096 = gpt_bytes_with_one_partition(4096, true);
        let mut events = Vec::new();
        let mut calls = Vec::new();
        let table = read_gpt_table_with_reader(
            30_000_000_000,
            &mut |bytes_needed| {
                calls.push(bytes_needed);
                if bytes_needed == 34 * 512 {
                    Ok(vec![0u8; 34 * 512]) // Sin firma: parseo fallido.
                } else {
                    Ok(fixture_4096.clone())
                }
            },
            &mut |event| push_gpt_event(event, &mut events),
        );
        let table = table.expect("GPT at 4096");
        assert_eq!(table.sector_size, 4096);
        assert_eq!(table.partitions.len(), 1);
        assert_eq!(table.partitions[0].name, "boot");
        assert_eq!(calls, vec![34 * 512, 34 * 4096]);
        assert_eq!(events.len(), 3);
        assert_eq!(events[0], "parse-failed 512");
        assert_eq!(events[1], "found 1 4096");
        assert!(events[2].starts_with("partition boot "));
    }

    #[test]
    fn read_gpt_table_with_reader_stops_on_read_failure() {
        let mut events = Vec::new();
        let mut calls = Vec::new();
        let table = read_gpt_table_with_reader(
            30_000_000_000,
            &mut |bytes_needed| {
                calls.push(bytes_needed);
                Err(crate::core::bulk_channel::ChannelError::Protocol(
                    "boom".to_string(),
                ))
            },
            &mut |event| push_gpt_event(event, &mut events),
        );
        assert!(table.is_none());
        assert_eq!(calls, vec![34 * 512]); // Para: no prueba 4096.
        assert_eq!(events, vec!["read-failed 512"]);
    }

    #[test]
    fn read_gpt_table_with_reader_returns_none_when_both_sizes_fail_to_parse() {
        let mut events = Vec::new();
        let mut calls = Vec::new();
        let table = read_gpt_table_with_reader(
            30_000_000_000,
            &mut |bytes_needed| {
                calls.push(bytes_needed);
                Ok(vec![0u8; bytes_needed as usize]) // Sin firma en ningún tamaño.
            },
            &mut |event| push_gpt_event(event, &mut events),
        );
        assert!(table.is_none());
        assert_eq!(calls, vec![34 * 512, 34 * 4096]);
        assert_eq!(events, vec!["parse-failed 512", "parse-failed 4096"]);
    }

    #[test]
    fn read_gpt_table_with_reader_finds_empty_table() {
        // Cabecera válida con el array de entradas todo a cero:
        // parse_gpt la acepta con 0 particiones.
        let fixture = gpt_bytes_with_one_partition(512, false);
        let mut events = Vec::new();
        let mut calls = Vec::new();
        let table = read_gpt_table_with_reader(
            30_000_000_000,
            &mut |bytes_needed| {
                calls.push(bytes_needed);
                Ok(fixture.clone())
            },
            &mut |event| push_gpt_event(event, &mut events),
        );
        let table = table.expect("GPT vacía");
        assert_eq!(table.sector_size, 512);
        assert!(table.partitions.is_empty());
        assert_eq!(calls, vec![34 * 512]);
        assert_eq!(events, vec!["found 0 512"]); // Sin eventos Partition.
    }

    #[test]
    fn read_gpt_table_with_reader_skips_sector_larger_than_total() {
        // Total menor que 34 sectores de 512: ni se lee.
        let mut events = Vec::new();
        let mut calls = Vec::new();
        let table = read_gpt_table_with_reader(
            100,
            &mut |bytes_needed| {
                calls.push(bytes_needed);
                Ok(vec![0u8; bytes_needed as usize])
            },
            &mut |event| push_gpt_event(event, &mut events),
        );
        assert!(table.is_none());
        assert!(calls.is_empty());
        assert!(events.is_empty());
        // Total exacto de 34 sectores de 512: solo se prueba 512.
        let fixture = gpt_bytes_with_one_partition(512, true);
        let mut calls = Vec::new();
        let table = read_gpt_table_with_reader(
            34 * 512,
            &mut |bytes_needed| {
                calls.push(bytes_needed);
                Ok(fixture.clone())
            },
            &mut |_| {},
        );
        assert!(table.is_some());
        assert_eq!(calls, vec![34 * 512]);
    }
}
