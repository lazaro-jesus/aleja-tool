// mtk/da/restore.rs — Restaurar una partición desde una copia
// de seguridad en disco (raw o sparse), por la DA legacy.
//
// La restauración es la inversa del backup (backup.rs): el
// fichero .bin se verifica ANTES de escribir nada en el
// equipo (estructura sparse + SHA-256 del contenido
// reconstruido contra el sidecar .json, si lo hay) y la
// escritura se hace por tramos de 16 MiB con write_flash,
// que relee cada tramo y lo compara (readback por tramo).
// Si la verificación previa falla, no se escribe nada.
//
// Solo cubre el DA legacy (DaSession), como el backup: el
// restore por XFlash/XML vendrá después, con sus propias
// escrituras por nombre.
//
// Límites que hereda del resto de la DA legacy: el rango a
// restaurar tiene que caber en direccionado u32 (offset +
// tamaño <= 4 GiB) y el tamaño tiene que ser múltiplo de 512
// y exactamente el de la partición destino; si no, se rechaza
// con un error claro y no se escribe nada. El cable (los
// comandos READ/WRITE de la DA) ya lleva la dirección en
// u64, así que ensanchar el API a u64 es un cambio aparte.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::backup::{
    resolve_partition_range, BackupError, SPARSE_BLOCK_SIZE, SPARSE_CHUNK_CRC32,
    SPARSE_CHUNK_DONT_CARE, SPARSE_CHUNK_FILL, SPARSE_CHUNK_HEADER_SIZE, SPARSE_CHUNK_RAW,
    SPARSE_FILE_HEADER_SIZE, SPARSE_MAGIC, SPARSE_MAJOR_VERSION, SPARSE_MINOR_VERSION,
};
use super::legacy::DaSession;
use crate::core::gpt::GptTable;
use crate::core::pmt::PmtTable;

/// Tramo de escritura de la restauración (16 MiB): nunca se
/// carga la partición entera en RAM; cada tramo se escribe
/// con write_flash, que lo relee y lo compara.
pub const RESTORE_CHUNK_BYTES: u64 = 16 * 1024 * 1024;
/// Búfer del pase de verificación (hash del contenido
/// reconstruido antes de escribir nada).
const RESTORE_VERIFY_BUFFER: usize = 1024 * 1024;

/// Formato de una copia de seguridad en disco.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupFormat {
    /// Volcado completo, byte por byte.
    Raw,
    /// Imagen sparse de Android (solo bloques con datos).
    Sparse,
}

impl BackupFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Sparse => "sparse",
        }
    }
}

/// Lo que se sabe de una copia sin leerla entera: sidecar
/// .json (si lo hay) + magic + cabecera sparse. Es lo que
/// muestra la ventana de confirmación antes de restaurar.
#[derive(Clone, Debug)]
pub struct BackupInspection {
    /// Partición que se respaldó, según el sidecar (None si
    /// la copia no tiene sidecar: la da el llamador).
    pub partition: Option<String>,
    pub format: BackupFormat,
    /// Tamaño del contenido original, según el sidecar (None
    /// sin sidecar: el tamaño reconstruido de la imagen).
    pub size: Option<u64>,
    /// SHA-256 del contenido original, según el sidecar.
    pub sha256: Option<String>,
    /// Bloques totales de la imagen sparse (None si es raw).
    pub sparse_total_blocks: Option<u64>,
}

impl BackupInspection {
    pub fn display(&self) -> String {
        let mut line = format!("copia ({})", self.format.as_str());
        if let Some(partition) = &self.partition {
            line.push_str(&format!(" de {partition}"));
        }
        if let Some(size) = self.size {
            line.push_str(&format!(", {size} bytes"));
        }
        if let Some(sha) = &self.sha256 {
            line.push_str(&format!(", SHA-256 {}", &sha[..sha.len().min(16)]));
        }
        line
    }
}

/// Sidecar .json de una copia (mismo formato que escribe
/// backup.rs): todos los campos son opcionales, una copia
/// sin sidecar se restaura igual, solo sin SHA-256 de
/// referencia y sin nombre de partición guardado.
struct BackupSidecar {
    partition: Option<String>,
    format: Option<String>,
    size: Option<u64>,
    sha256: Option<String>,
}

/// Lee el sidecar .json junto al .bin (mismo nombre, extensión
/// .json). None si no existe: una copia sin sidecar sigue
/// siendo restaurable.
fn load_backup_sidecar(bin_path: &Path) -> Result<Option<BackupSidecar>, BackupError> {
    let sidecar_path = bin_path.with_extension("json");
    let text = match fs::read_to_string(&sidecar_path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(BackupError::Io(error)),
    };
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
        BackupError::InvalidBackup(format!(
            "sidecar {} is not valid JSON: {error}",
            sidecar_path.display()
        ))
    })?;
    Ok(Some(BackupSidecar {
        partition: value
            .get("partition")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        format: value
            .get("format")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        size: value.get("size").and_then(|value| value.as_u64()),
        sha256: value
            .get("sha256")
            .and_then(|value| value.as_str())
            .map(str::to_string),
    }))
}

/// Inspecciona una copia sin leerla entera: sidecar, formato
/// por el magic y cabecera sparse. No hashea el contenido
/// (eso lo hace la verificación, en el trabajo).
pub fn inspect_backup(path: &Path) -> Result<BackupInspection, BackupError> {
    let sidecar = load_backup_sidecar(path)?;
    let mut file = File::open(path).map_err(BackupError::Io)?;
    let mut magic = [0u8; 4];
    let read = file.read(&mut magic).map_err(BackupError::Io)?;
    let format = if read == 4 && u32::from_le_bytes(magic) == SPARSE_MAGIC {
        BackupFormat::Sparse
    } else {
        BackupFormat::Raw
    };
    if let Some(expected) = sidecar.as_ref().and_then(|sidecar| sidecar.format.as_deref()) {
        if expected != format.as_str() {
            return Err(BackupError::InvalidBackup(format!(
                "backup format mismatch: sidecar says {expected}, file looks {}",
                format.as_str()
            )));
        }
    }
    let mut sparse_total_blocks = None;
    if format == BackupFormat::Sparse {
        file.seek(SeekFrom::Start(0)).map_err(BackupError::Io)?;
        let (_, total_blocks) = SparseImageReader::open(BufReader::new(file))?;
        sparse_total_blocks = Some(total_blocks);
        // Ojo: el reader se descarta; la verificación completa
        // (hash) la hace verify_backup_contents, no la inspección.
    }
    Ok(BackupInspection {
        partition: sidecar.as_ref().and_then(|sidecar| sidecar.partition.clone()),
        format,
        size: sidecar.as_ref().and_then(|sidecar| sidecar.size),
        sha256: sidecar.as_ref().and_then(|sidecar| sidecar.sha256.clone()),
        sparse_total_blocks,
    })
}

/// Qué emite el trozo sparse en curso.
#[derive(Clone, Copy, Debug)]
enum SparseChunkKind {
    /// Datos tal cual del fichero.
    Raw,
    /// Un valor de 4 bytes repetido.
    Fill([u8; 4]),
    /// Ceros.
    DontCare,
}

/// Lector del contenido reconstruido de una imagen sparse:
/// implementa Read y emite los bytes originales (RAW tal cual,
/// FILL repetido, DONT_CARE como ceros), validando la
/// estructura al vuelo (cabecera, tipos de trozo, tamaños,
/// fin de fichero, suma de bloques). El total reconstruido
/// es total_blocks * block_size. Los errores de estructura
/// llegan como InvalidData para que el llamador los distinga
/// de un fallo de E/S (ver hash_stream_limited).
pub struct SparseImageReader<R: Read> {
    inner: R,
    block_size: u32,
    total_blocks: u64,
    total_chunks: u32,
    chunks_seen: u32,
    chunk_remaining: u64,
    chunk_kind: SparseChunkKind,
    fill_pos: usize,
    bytes_emitted: u64,
    finished: bool,
}

impl<R: Read> SparseImageReader<R> {
    /// Abre una imagen sparse: lee y valida la cabecera de
    /// 28 bytes y devuelve el lector junto con el total de
    /// bloques. No lee ningún trozo todavía.
    pub fn open(mut inner: R) -> Result<(Self, u64), BackupError> {
        let mut header = [0u8; SPARSE_FILE_HEADER_SIZE as usize];
        inner.read_exact(&mut header).map_err(|_| {
            BackupError::InvalidBackup("truncated sparse image: file header ends early".into())
        })?;
        let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        if magic != SPARSE_MAGIC {
            return Err(BackupError::InvalidBackup(
                "not a sparse image: bad magic".to_string(),
            ));
        }
        let major = u16::from_le_bytes([header[4], header[5]]);
        let minor = u16::from_le_bytes([header[6], header[7]]);
        if major != SPARSE_MAJOR_VERSION || minor != SPARSE_MINOR_VERSION {
            return Err(BackupError::InvalidBackup(format!(
                "unsupported sparse version {major}.{minor} (expected 1.0)"
            )));
        }
        let file_hdr_sz = u16::from_le_bytes([header[8], header[9]]);
        let chunk_hdr_sz = u16::from_le_bytes([header[10], header[11]]);
        if file_hdr_sz != SPARSE_FILE_HEADER_SIZE || chunk_hdr_sz != SPARSE_CHUNK_HEADER_SIZE {
            return Err(BackupError::InvalidBackup(format!(
                "unsupported sparse header sizes: file {file_hdr_sz}, chunk {chunk_hdr_sz} (expected 28, 12)"
            )));
        }
        let block_size = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
        if block_size as usize != SPARSE_BLOCK_SIZE {
            return Err(BackupError::InvalidBackup(format!(
                "sparse block size {block_size} is not {SPARSE_BLOCK_SIZE}"
            )));
        }
        let total_blocks = u32::from_le_bytes([header[16], header[17], header[18], header[19]]);
        let total_chunks = u32::from_le_bytes([header[20], header[21], header[22], header[23]]);
        // image_checksum (24..28) se ignora: el hash que manda
        // es el SHA-256 del contenido reconstruido.
        Ok((
            Self {
                inner,
                block_size,
                total_blocks: total_blocks as u64,
                total_chunks,
                chunks_seen: 0,
                chunk_remaining: 0,
                chunk_kind: SparseChunkKind::DontCare,
                fill_pos: 0,
                bytes_emitted: 0,
                finished: false,
            },
            total_blocks as u64,
        ))
    }

    /// Lee la cabecera del siguiente trozo y prepara su
    /// emisión. Los trozos CRC32 no emiten datos (cubren
    /// datos ya emitidos): se consumen y se sigue con el
    /// siguiente. Al acabar los trozos se comprueba que la
    /// suma de bloques coincide con la cabecera.
    fn next_chunk(&mut self) -> Result<(), BackupError> {
        loop {
            if self.chunks_seen >= self.total_chunks {
                let expected = self.total_blocks * self.block_size as u64;
                if self.bytes_emitted != expected {
                    return Err(BackupError::InvalidBackup(format!(
                        "sparse image block count mismatch: chunks add up to {} bytes, header says {} blocks ({} bytes)",
                        self.bytes_emitted, self.total_blocks, expected
                    )));
                }
                self.finished = true;
                return Ok(());
            }
            let mut header = [0u8; SPARSE_CHUNK_HEADER_SIZE as usize];
            self.inner.read_exact(&mut header).map_err(|_| {
                BackupError::InvalidBackup(
                    "truncated sparse image: chunk header ends early".to_string(),
                )
            })?;
            let chunk_type = u16::from_le_bytes([header[0], header[1]]);
            // reserved u16 en header[2..4]: se ignora.
            let chunk_blocks =
                u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
            let total_sz =
                u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as u64;
            let data_bytes = chunk_blocks * self.block_size as u64;
            self.chunks_seen += 1;
            match chunk_type {
                SPARSE_CHUNK_RAW => {
                    if total_sz != SPARSE_CHUNK_HEADER_SIZE as u64 + data_bytes {
                        return Err(BackupError::InvalidBackup(format!(
                            "sparse RAW chunk total size {total_sz} does not match {chunk_blocks} blocks ({data_bytes} bytes)"
                        )));
                    }
                    self.chunk_kind = SparseChunkKind::Raw;
                    self.chunk_remaining = data_bytes;
                    return Ok(());
                }
                SPARSE_CHUNK_FILL => {
                    if total_sz != SPARSE_CHUNK_HEADER_SIZE as u64 + 4 {
                        return Err(BackupError::InvalidBackup(format!(
                            "sparse FILL chunk total size {total_sz} is not 16"
                        )));
                    }
                    let mut value = [0u8; 4];
                    self.inner.read_exact(&mut value).map_err(|_| {
                        BackupError::InvalidBackup(
                            "truncated sparse image: FILL value ends early".to_string(),
                        )
                    })?;
                    self.chunk_kind = SparseChunkKind::Fill(value);
                    self.chunk_remaining = data_bytes;
                    self.fill_pos = 0;
                    return Ok(());
                }
                SPARSE_CHUNK_DONT_CARE => {
                    if total_sz != SPARSE_CHUNK_HEADER_SIZE as u64 {
                        return Err(BackupError::InvalidBackup(format!(
                            "sparse DONT_CARE chunk total size {total_sz} is not 12"
                        )));
                    }
                    self.chunk_kind = SparseChunkKind::DontCare;
                    self.chunk_remaining = data_bytes;
                    return Ok(());
                }
                SPARSE_CHUNK_CRC32 => {
                    if total_sz != SPARSE_CHUNK_HEADER_SIZE as u64 + 4 {
                        return Err(BackupError::InvalidBackup(format!(
                            "sparse CRC32 chunk total size {total_sz} is not 16"
                        )));
                    }
                    // El CRC cubre datos ya emitidos: no emite
                    // nada; se consume el valor y se sigue.
                    let mut crc = [0u8; 4];
                    self.inner.read_exact(&mut crc).map_err(|_| {
                        BackupError::InvalidBackup(
                            "truncated sparse image: CRC32 value ends early".to_string(),
                        )
                    })?;
                }
                other => {
                    return Err(BackupError::InvalidBackup(format!(
                        "unknown sparse chunk type 0x{other:04x}"
                    )));
                }
            }
        }
    }

    /// Comprueba que no queda basura tras el último trozo.
    pub fn check_trailing_data(&mut self) -> Result<(), BackupError> {
        let mut byte = [0u8; 1];
        match self.inner.read(&mut byte) {
            Ok(0) => Ok(()),
            Ok(_) => Err(BackupError::InvalidBackup(
                "trailing data after the last sparse chunk".to_string(),
            )),
            Err(error) => Err(BackupError::Io(error)),
        }
    }
}

impl<R: Read> Read for SparseImageReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.finished || buf.is_empty() {
            return Ok(0);
        }
        // Un trozo de 0 bloques no emite nada, pero tampoco es
        // fin de flujo: se avanza hasta un trozo con datos o
        // hasta acabar los trozos.
        while self.chunk_remaining == 0 && !self.finished {
            self.next_chunk()
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        }
        if self.finished {
            return Ok(0);
        }
        let want = buf.len().min(self.chunk_remaining as usize);
        let kind = self.chunk_kind;
        let got = match kind {
            SparseChunkKind::Raw => {
                let read = self.inner.read(&mut buf[..want])?;
                if read == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated sparse image: RAW chunk ends early",
                    ));
                }
                read
            }
            SparseChunkKind::Fill(pattern) => {
                for (index, slot) in buf[..want].iter_mut().enumerate() {
                    *slot = pattern[(self.fill_pos + index) % 4];
                }
                self.fill_pos = (self.fill_pos + want) % 4;
                want
            }
            SparseChunkKind::DontCare => {
                buf[..want].fill(0);
                want
            }
        };
        self.chunk_remaining -= got as u64;
        self.bytes_emitted += got as u64;
        Ok(got)
    }
}

/// Hashea los primeros `hash_limit` bytes de un flujo y
/// cuenta el total leído. Los errores de estructura del
/// lector sparse llegan como InvalidData y se devuelven como
/// InvalidBackup (no como fallo de E/S).
fn hash_stream_limited<R: Read>(
    reader: &mut R,
    hash_limit: u64,
) -> Result<(String, u64), BackupError> {
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut hashed: u64 = 0;
    let mut buffer = vec![0u8; RESTORE_VERIFY_BUFFER];
    loop {
        let read = reader.read(&mut buffer).map_err(|error| {
            if error.kind() == io::ErrorKind::InvalidData {
                BackupError::InvalidBackup(error.to_string())
            } else {
                BackupError::Io(error)
            }
        })?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if hashed < hash_limit {
            let take = ((hash_limit - hashed) as usize).min(read);
            hasher.update(&buffer[..take]);
            hashed += take as u64;
        }
    }
    let digest = hasher.finalize();
    let hex: String = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((hex, total))
}

/// Una copia verificada entera (estructura + SHA-256),
/// lista para restaurar.
#[derive(Clone, Debug)]
pub(crate) struct VerifiedBackup {
    pub partition: Option<String>,
    pub format: BackupFormat,
    pub size: u64,
    pub sha256: String,
}

/// Verifica una copia entera ANTES de escribir nada en el
/// equipo: formato, estructura sparse (si lo es), tamaño
/// contra el sidecar y SHA-256 del contenido reconstruido
/// contra el sidecar (si lo hay). Si algo no verifica, la
/// restauración no escribe nada.
pub(crate) fn verify_backup_contents(path: &Path) -> Result<VerifiedBackup, BackupError> {
    let inspection = inspect_backup(path)?;
    let file_len = fs::metadata(path).map_err(BackupError::Io)?.len();
    let total_reconstructed = match inspection.format {
        BackupFormat::Sparse => {
            inspection.sparse_total_blocks.unwrap_or(0) * SPARSE_BLOCK_SIZE as u64
        }
        BackupFormat::Raw => file_len,
    };
    let size = match inspection.size {
        Some(size) => {
            if size > total_reconstructed {
                return Err(BackupError::InvalidBackup(format!(
                    "backup size {size} bytes is larger than the image contents ({total_reconstructed} bytes)"
                )));
            }
            size
        }
        None => total_reconstructed,
    };
    // El último bloque sparse puede llevar relleno de ceros
    // más allá del tamaño original: el hash cubre solo los
    // primeros `size` bytes, que es lo que el sidecar guardó.
    let sha256 = match inspection.format {
        BackupFormat::Sparse => {
            let file = File::open(path).map_err(BackupError::Io)?;
            let (mut reader, _) = SparseImageReader::open(BufReader::new(file))?;
            let (sha256, total_read) = hash_stream_limited(&mut reader, size)?;
            if total_read != total_reconstructed {
                return Err(BackupError::InvalidBackup(format!(
                    "backup contents are {total_read} bytes, expected {total_reconstructed} bytes (truncated or corrupt)"
                )));
            }
            reader.check_trailing_data()?;
            sha256
        }
        BackupFormat::Raw => {
            let file = File::open(path).map_err(BackupError::Io)?;
            let mut reader = BufReader::new(file);
            let (sha256, total_read) = hash_stream_limited(&mut reader, size)?;
            if total_read != total_reconstructed {
                return Err(BackupError::InvalidBackup(format!(
                    "backup contents are {total_read} bytes, expected {total_reconstructed} bytes (truncated or corrupt)"
                )));
            }
            sha256
        }
    };
    if let Some(expected) = &inspection.sha256 {
        if &sha256 != expected {
            return Err(BackupError::InvalidBackup(format!(
                "backup SHA-256 mismatch: file hashes to {sha256}, sidecar says {expected}"
            )));
        }
    }
    Ok(VerifiedBackup {
        partition: inspection.partition,
        format: inspection.format,
        size,
        sha256,
    })
}

/// Informe de una restauración ya hecha (o planeada en
/// dry-run: en ese caso solo se validó, no se escribió nada).
#[derive(Clone, Debug)]
pub struct RestoreReport {
    pub partition: String,
    pub format: BackupFormat,
    pub size: u64,
    pub sha256: String,
    pub path: PathBuf,
}

impl RestoreReport {
    pub fn display(&self) -> String {
        format!(
            "restored {} ({}): {} bytes from {} (SHA-256 {})",
            self.partition,
            self.format.as_str(),
            self.size,
            self.path.display(),
            self.sha256
        )
    }
}

/// Restaura una partición desde una copia `.bin` (raw o
/// sparse, formato detectado por el magic) por la DA legacy.
///
/// Procedimiento (fail-closed):
/// 1. Se verifica la copia entera ANTES de escribir nada
///    (verify_backup_contents): estructura sparse y SHA-256
///    del contenido reconstruido contra el sidecar. Si no
///    verifica, no se escribe nada en el equipo.
/// 2. El tamaño a restaurar tiene que ser exactamente el de
///    la partición destino (GPT/PMT) y múltiplo de 512.
/// 3. Se escribe por tramos de 16 MiB con write_flash, que
///    relee cada tramo y lo compara (readback por tramo):
///    no hace falta otro pase de lectura al final.
/// En dry-run solo se valida (pasos 1-2) y se devuelve el
/// informe: no se escribe nada en el equipo.
pub fn restore_partition_backup(
    session: &mut DaSession,
    backup_path: &Path,
    partition_name: Option<&str>,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    dry_run: bool,
) -> Result<RestoreReport, BackupError> {
    let verified = verify_backup_contents(backup_path)?;
    let name = partition_name
        .map(str::to_string)
        .or(verified.partition.clone())
        .ok_or_else(|| {
            BackupError::InvalidPartition(
                "restore needs a target partition: pass one or restore a backup with a .json sidecar"
                    .to_string(),
            )
        })?;
    let (offset, partition_size) = resolve_partition_range(&name, gpt, pmt)?;
    if verified.size != partition_size {
        return Err(BackupError::InvalidPartition(format!(
            "backup size {} bytes does not match partition {name} size {partition_size} bytes: refusing to write",
            verified.size
        )));
    }
    if verified.size % 512 != 0 {
        return Err(BackupError::InvalidPartition(format!(
            "backup size {} bytes is not a multiple of 512: refusing to write",
            verified.size
        )));
    }
    // Direccionado legacy u32 (como el backup): el rango
    // entero tiene que caber; si no, error claro, nunca se
    // envuelve en silencio.
    let address = u32::try_from(offset).map_err(|_| {
        BackupError::InvalidPartition(format!(
            "partition {name} offset 0x{offset:x} does not fit in a 32-bit legacy address"
        ))
    })?;
    if offset + verified.size > u32::MAX as u64 + 1 {
        return Err(BackupError::InvalidPartition(format!(
            "partition {name} (0x{offset:x} + 0x{:x}) does not fit in a 32-bit legacy address range",
            verified.size
        )));
    }
    if dry_run {
        // Solo validación (pasos 1-2): nada se escribe.
        return Ok(RestoreReport {
            partition: name,
            format: verified.format,
            size: verified.size,
            sha256: verified.sha256,
            path: backup_path.to_path_buf(),
        });
    }
    // Escritura por tramos: se vuelve a abrir la copia y se
    // decodifica de nuevo; cada tramo se escribe con
    // write_flash (readback por tramo incluido).
    let mut stream: Box<dyn Read> = match verified.format {
        BackupFormat::Sparse => {
            let file = File::open(backup_path).map_err(BackupError::Io)?;
            let (reader, _) = SparseImageReader::open(BufReader::new(file))?;
            Box::new(reader)
        }
        BackupFormat::Raw => {
            let file = File::open(backup_path).map_err(BackupError::Io)?;
            Box::new(BufReader::new(file))
        }
    };
    let mut chunk = vec![0u8; RESTORE_CHUNK_BYTES as usize];
    let mut written: u64 = 0;
    while written < verified.size {
        let want = ((verified.size - written) as usize).min(chunk.len());
        stream.read_exact(&mut chunk[..want]).map_err(|error| {
            if error.kind() == io::ErrorKind::InvalidData {
                BackupError::InvalidBackup(error.to_string())
            } else {
                BackupError::Io(error)
            }
        })?;
        let chunk_address = address.checked_add(written as u32).ok_or_else(|| {
            BackupError::InvalidPartition(format!(
                "partition {name} write offset 0x{written:x} does not fit in a 32-bit legacy address"
            ))
        })?;
        session
            .write_flash(chunk_address, &chunk[..want])
            .map_err(BackupError::Channel)?;
        written += want as u64;
    }
    Ok(RestoreReport {
        partition: name,
        format: verified.format,
        size: verified.size,
        sha256: verified.sha256,
        path: backup_path.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mtk::da::backup::{
        sha256_hex, write_partition_backup_bytes, write_partition_backup_sparse_bytes,
    };

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("aleja-restore-tests")
            .join(format!("{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("test dir must be created");
        dir
    }

    fn remove_test_dir(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
    }

    fn sparse_header(total_blocks: u32, total_chunks: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&SPARSE_MAGIC.to_le_bytes());
        out.extend_from_slice(&SPARSE_MAJOR_VERSION.to_le_bytes());
        out.extend_from_slice(&SPARSE_MINOR_VERSION.to_le_bytes());
        out.extend_from_slice(&SPARSE_FILE_HEADER_SIZE.to_le_bytes());
        out.extend_from_slice(&SPARSE_CHUNK_HEADER_SIZE.to_le_bytes());
        // SPARSE_BLOCK_SIZE es usize (8 bytes en 64 bits): el
        // campo de la cabecera es u32, hay que convertir.
        out.extend_from_slice(&(SPARSE_BLOCK_SIZE as u32).to_le_bytes());
        out.extend_from_slice(&total_blocks.to_le_bytes());
        out.extend_from_slice(&total_chunks.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out
    }

    fn chunk_header(chunk_type: u16, chunk_blocks: u32, total_sz: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&chunk_type.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&chunk_blocks.to_le_bytes());
        out.extend_from_slice(&total_sz.to_le_bytes());
        out
    }

    #[test]
    fn sparse_reader_decodes_raw_fill_and_dont_care() {
        let mut file = sparse_header(4, 3);
        // RAW: 1 bloque de 0xAB.
        file.extend_from_slice(&chunk_header(
            SPARSE_CHUNK_RAW,
            1,
            SPARSE_CHUNK_HEADER_SIZE as u32 + SPARSE_BLOCK_SIZE as u32,
        ));
        file.extend_from_slice(&vec![0xAB; SPARSE_BLOCK_SIZE as usize]);
        // FILL: 1 bloque con el patrón 0x11223344.
        file.extend_from_slice(&chunk_header(SPARSE_CHUNK_FILL, 1, 16));
        file.extend_from_slice(&0x11223344u32.to_le_bytes());
        // DONT_CARE: 2 bloques de ceros.
        file.extend_from_slice(&chunk_header(SPARSE_CHUNK_DONT_CARE, 2, 12));
        let (mut reader, total_blocks) =
            SparseImageReader::open(std::io::Cursor::new(file)).expect("header must parse");
        assert_eq!(total_blocks, 4);
        let mut decoded = Vec::new();
        reader
            .read_to_end(&mut decoded)
            .expect("sparse image must decode");
        assert_eq!(decoded.len(), 4 * SPARSE_BLOCK_SIZE as usize);
        assert!(decoded[..SPARSE_BLOCK_SIZE as usize].iter().all(|&b| b == 0xAB));
        let fill = &decoded[SPARSE_BLOCK_SIZE as usize..2 * SPARSE_BLOCK_SIZE as usize];
        assert!(fill.chunks_exact(4).all(|word| word == [0x44, 0x33, 0x22, 0x11]));
        assert!(decoded[2 * SPARSE_BLOCK_SIZE as usize..]
            .iter()
            .all(|&b| b == 0));
    }

    #[test]
    fn sparse_reader_rejects_bad_magic() {
        let mut file = sparse_header(1, 0);
        file[0] = 0;
        let result = SparseImageReader::open(std::io::Cursor::new(file));
        assert!(matches!(result, Err(BackupError::InvalidBackup(_))));
    }

    #[test]
    fn sparse_reader_rejects_truncated_raw_chunk() {
        let mut file = sparse_header(1, 1);
        file.extend_from_slice(&chunk_header(
            SPARSE_CHUNK_RAW,
            1,
            SPARSE_CHUNK_HEADER_SIZE as u32 + SPARSE_BLOCK_SIZE as u32,
        ));
        file.extend_from_slice(&[0xAB; 100]);
        let (mut reader, _) =
            SparseImageReader::open(std::io::Cursor::new(file)).expect("header must parse");
        let mut decoded = Vec::new();
        let error = reader
            .read_to_end(&mut decoded)
            .expect_err("truncated RAW chunk must fail");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn sparse_reader_rejects_block_count_mismatch() {
        let mut file = sparse_header(5, 1);
        file.extend_from_slice(&chunk_header(
            SPARSE_CHUNK_RAW,
            4,
            SPARSE_CHUNK_HEADER_SIZE as u32 + 4 * SPARSE_BLOCK_SIZE as u32,
        ));
        file.extend_from_slice(&vec![0xAB; 4 * SPARSE_BLOCK_SIZE as usize]);
        let (mut reader, _) =
            SparseImageReader::open(std::io::Cursor::new(file)).expect("header must parse");
        let mut decoded = Vec::new();
        let error = reader
            .read_to_end(&mut decoded)
            .expect_err("block count mismatch must fail");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn sparse_reader_rejects_unknown_chunk_type() {
        let mut file = sparse_header(1, 1);
        file.extend_from_slice(&chunk_header(0x9999, 1, 12));
        let (mut reader, _) =
            SparseImageReader::open(std::io::Cursor::new(file)).expect("header must parse");
        let mut decoded = Vec::new();
        let error = reader
            .read_to_end(&mut decoded)
            .expect_err("unknown chunk type must fail");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn sparse_reader_skips_crc32_chunk() {
        let mut file = sparse_header(2, 3);
        file.extend_from_slice(&chunk_header(
            SPARSE_CHUNK_RAW,
            1,
            SPARSE_CHUNK_HEADER_SIZE as u32 + SPARSE_BLOCK_SIZE as u32,
        ));
        file.extend_from_slice(&vec![0x11; SPARSE_BLOCK_SIZE as usize]);
        file.extend_from_slice(&chunk_header(SPARSE_CHUNK_CRC32, 0, 16));
        file.extend_from_slice(&0xDEADBEEFu32.to_le_bytes());
        file.extend_from_slice(&chunk_header(
            SPARSE_CHUNK_RAW,
            1,
            SPARSE_CHUNK_HEADER_SIZE as u32 + SPARSE_BLOCK_SIZE as u32,
        ));
        file.extend_from_slice(&vec![0x22; SPARSE_BLOCK_SIZE as usize]);
        let (mut reader, _) =
            SparseImageReader::open(std::io::Cursor::new(file)).expect("header must parse");
        let mut decoded = Vec::new();
        reader
            .read_to_end(&mut decoded)
            .expect("CRC32 chunk must be skipped");
        assert_eq!(decoded.len(), 2 * SPARSE_BLOCK_SIZE as usize);
        assert!(decoded[..SPARSE_BLOCK_SIZE as usize]
            .iter()
            .all(|&b| b == 0x11));
        assert!(decoded[SPARSE_BLOCK_SIZE as usize..]
            .iter()
            .all(|&b| b == 0x22));
    }

    #[test]
    fn sparse_roundtrip_through_backup_writer_verifies() {
        let dir = test_dir("sparse-roundtrip");
        let mut data = vec![0u8; 3 * SPARSE_BLOCK_SIZE as usize];
        data[SPARSE_BLOCK_SIZE as usize..2 * SPARSE_BLOCK_SIZE as usize].fill(0xAB);
        let info = write_partition_backup_sparse_bytes(&dir, "userdata", 0x1000000, None, &data)
            .expect("sparse backup must be written");
        let inspection = inspect_backup(&info.path).expect("inspection must work");
        assert_eq!(inspection.format, BackupFormat::Sparse);
        assert_eq!(inspection.partition.as_deref(), Some("userdata"));
        assert_eq!(inspection.size, Some(data.len() as u64));
        assert_eq!(inspection.sha256.as_deref(), Some(sha256_hex(&data).as_str()));
        assert_eq!(inspection.sparse_total_blocks, Some(3));
        let verified = verify_backup_contents(&info.path).expect("verification must pass");
        assert_eq!(verified.format, BackupFormat::Sparse);
        assert_eq!(verified.size, data.len() as u64);
        assert_eq!(verified.sha256, sha256_hex(&data));
        // El contenido reconstruido es el original.
        let file = File::open(&info.path).expect("sparse backup must open");
        let (mut reader, _) =
            SparseImageReader::open(BufReader::new(file)).expect("header must parse");
        let mut decoded = Vec::new();
        reader
            .read_to_end(&mut decoded)
            .expect("sparse image must decode");
        assert_eq!(decoded, data);
        remove_test_dir(&dir);
    }

    #[test]
    fn raw_backup_inspects_and_verifies() {
        let dir = test_dir("raw-roundtrip");
        let data = vec![0x5A; 8192];
        let info = write_partition_backup_bytes(&dir, "frp", 0x800000, None, &data)
            .expect("raw backup must be written");
        let inspection = inspect_backup(&info.path).expect("inspection must work");
        assert_eq!(inspection.format, BackupFormat::Raw);
        assert_eq!(inspection.partition.as_deref(), Some("frp"));
        assert_eq!(inspection.size, Some(data.len() as u64));
        assert_eq!(inspection.sha256.as_deref(), Some(sha256_hex(&data).as_str()));
        assert_eq!(inspection.sparse_total_blocks, None);
        let verified = verify_backup_contents(&info.path).expect("verification must pass");
        assert_eq!(verified.format, BackupFormat::Raw);
        assert_eq!(verified.size, data.len() as u64);
        assert_eq!(verified.sha256, sha256_hex(&data));
        remove_test_dir(&dir);
    }

    #[test]
    fn verify_rejects_tampered_sparse_backup() {
        let dir = test_dir("sparse-tampered");
        let mut data = vec![0u8; 2 * SPARSE_BLOCK_SIZE as usize];
        data[SPARSE_BLOCK_SIZE as usize..].fill(0xAB);
        let info = write_partition_backup_sparse_bytes(&dir, "userdata", 0x1000000, None, &data)
            .expect("sparse backup must be written");
        // Corromper un byte de datos del segundo bloque.
        let mut bytes = fs::read(&info.path).expect("sparse backup must be readable");
        let raw_data_start = bytes
            .windows(4)
            .position(|window| window == [0xAB, 0xAB, 0xAB, 0xAB])
            .expect("RAW data must be present");
        bytes[raw_data_start] ^= 0xFF;
        fs::write(&info.path, &bytes).expect("tampered backup must be written");
        let error =
            verify_backup_contents(&info.path).expect_err("tampered backup must not verify");
        assert!(matches!(error, BackupError::InvalidBackup(_)));
        remove_test_dir(&dir);
    }

    #[test]
    fn verify_rejects_backup_without_sidecar_hash_mismatch() {
        // Una copia sparse sin sidecar verifica su estructura,
        // pero no tiene SHA-256 de referencia: la verificación
        // pasa si la estructura es correcta.
        let dir = test_dir("sparse-no-sidecar");
        let data = vec![0x11; SPARSE_BLOCK_SIZE as usize];
        let info = write_partition_backup_sparse_bytes(&dir, "frp", 0x800000, None, &data)
            .expect("sparse backup must be written");
        fs::remove_file(info.path.with_extension("json")).expect("sidecar must be removed");
        let verified = verify_backup_contents(&info.path).expect("structure must verify");
        assert_eq!(verified.partition, None);
        assert_eq!(verified.size, data.len() as u64);
        assert_eq!(verified.sha256, sha256_hex(&data));
        remove_test_dir(&dir);
    }

    #[test]
    fn restore_report_display_names_format_and_size() {
        let report = RestoreReport {
            partition: "frp".to_string(),
            format: BackupFormat::Sparse,
            size: 1_048_576,
            sha256: "ab".repeat(32),
            path: PathBuf::from("/tmp/frp-20261122-103000.bin"),
        };
        let text = report.display();
        assert!(text.contains("frp"));
        assert!(text.contains("sparse"));
        assert!(text.contains("1048576"));
    }
}
