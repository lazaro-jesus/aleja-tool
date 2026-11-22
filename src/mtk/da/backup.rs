// mtk/da/backup.rs — Copias de seguridad en disco de
// particiones y del seccfg.
//
// Antes de cualquier escritura/borrado destructivo, el
// contenido actual se vuelca a disco con su SHA-256 y un
// sidecar JSON, para poder restaurar si algo sale mal. Los
// ficheros nunca se sobrescriben (create_new): dos backups
// del mismo segundo llevarían el mismo nombre, así que el
// segundo falla con AlreadyExists en vez de pisar el primero.
//
// La marca temporal es UTC (SystemTime es UTC; no hay
// dependencia de fecha/hora en el proyecto): el cálculo
// civil (días -> año/mes/día) es el algoritmo de Howard
// Hinnant, probado en los tests con fechas conocidas.
//
// Solo cubre el DA legacy (DaSession): el backup por
// XFlash/XML vendrá después, con sus propias lecturas por
// nombre.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::legacy::DaSession;
use super::seccfg::{parse_seccfg, SECCFG_READ_LEN};
use super::seccfg_v3::{parse_seccfg_v3, SECCFG_V3_READ_LEN};
use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::{resolve_partition, GptTable};
use crate::core::pmt::{resolve_pmt_partition, PmtTable};

/// Particiones de hasta este tamaño se leen enteras en RAM
/// para el backup; por encima se vuelcan por tramos con el
/// writer (nunca se carga una userdata de gigabytes entera).
pub const BACKUP_WHOLE_READ_LIMIT: u64 = 16 * 1024 * 1024;
/// Tamaño de tramo del volcado por streaming (256 MiB).
const BACKUP_STREAM_CHUNK: u64 = 256 * 1024 * 1024;

/// Error de backup: nunca se escribe un backup a medias sin
/// decirlo, y nunca se restaura un backup que no verifica.
#[derive(Debug)]
pub enum BackupError {
    /// Fallo del canal / del DA al leer la partición.
    Channel(ChannelError),
    /// Fallo de E/S al escribir el backup en disco.
    Io(io::Error),
    /// El fichero de backup ya existe: no se sobrescribe.
    AlreadyExists(PathBuf),
    /// La partición pedida no existe o no se puede resolver.
    InvalidPartition(String),
    /// El backup (bytes o sidecar) no verifica: longitud,
    /// formato, hash o SHA-256 del sidecar.
    InvalidBackup(String),
    /// No se pudo localizar el directorio de backups
    /// (LOCALAPPDATA ausente).
    NoBackupDir(String),
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channel(error) => write!(f, "backup channel error: {error:?}"),
            Self::Io(error) => write!(f, "backup I/O error: {error}"),
            Self::AlreadyExists(path) => write!(
                f,
                "backup file already exists, refusing to overwrite: {}",
                path.display()
            ),
            Self::InvalidPartition(message) => {
                write!(f, "backup invalid partition: {message}")
            }
            Self::InvalidBackup(message) => write!(f, "backup invalid: {message}"),
            Self::NoBackupDir(message) => write!(f, "backup directory error: {message}"),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<ChannelError> for BackupError {
    fn from(error: ChannelError) -> Self {
        Self::Channel(error)
    }
}

impl From<io::Error> for BackupError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for BackupError {
    fn from(error: serde_json::Error) -> Self {
        Self::InvalidBackup(format!("backup JSON error: {error}"))
    }
}

/// SHA-256 en hex de unos bytes.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Fecha y hora UTC como YYYYMMDD-HHMMSS, a partir de
/// segundos desde el epoch (función pura, probada).
fn timestamp_from_unix(secs: u64) -> String {
    let days = secs / 86_400;
    let secs_of_day = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// Días desde 1970-01-01 -> (año, mes, día), algoritmo civil
/// de Howard Hinnant (sin dependencias).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as u64, m, d)
}

/// Marca temporal UTC actual como YYYYMMDD-HHMMSS.
pub fn timestamp_now() -> Result<String, BackupError> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| {
            BackupError::NoBackupDir(format!("system clock is before UNIX epoch: {error}"))
        })?
        .as_secs();
    Ok(timestamp_from_unix(secs))
}

/// Directorio de backups bajo %LOCALAPPDATA%\ALEJA Tool\
/// (mismo sitio que los backups PIT de Samsung): el
/// llamador pasa el subdirectorio ("seccfg-backups",
/// "mtk-partition-backups", ...).
pub fn default_backup_dir(subdir: &str) -> Result<PathBuf, BackupError> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            BackupError::NoBackupDir(
                "LOCALAPPDATA is not available; cannot locate the backup directory".to_string(),
            )
        })?;
    Ok(PathBuf::from(local_app_data)
        .join("ALEJA Tool")
        .join(subdir))
}

/// Información de un backup de partición ya escrito.
#[derive(Clone, Debug)]
pub struct PartitionBackupInfo {
    /// Ruta del .bin escrito.
    pub path: PathBuf,
    /// SHA-256 del contenido volcado.
    pub sha256: String,
    /// Byte offset de la partición en el área de usuario.
    pub address: u64,
    /// Tamaño en bytes de la partición volcada.
    pub size: u64,
}

impl PartitionBackupInfo {
    /// Resumen en texto plano (para el log).
    pub fn display(&self) -> String {
        format!(
            "backup: {} ({} bytes at 0x{:x}, sha256 {})",
            self.path.display(),
            self.size,
            self.address,
            self.sha256
        )
    }
}

/// Escribe un backup en `dir` con el cuerpo que produce
/// `write_body` (que devuelve el SHA-256 de lo escrito) y el
/// sidecar JSON. El .bin se crea con create_new (no se
/// sobrescribe) y el sidecar tampoco: si el .bin es nuevo, el
/// sidecar no debería existir. Es el embudo único de los
/// backups de partición: quien escribe un backup pasa por
/// aquí o el sidecar no existe.
fn write_backup_file<F>(
    dir: &Path,
    name: &str,
    address: u64,
    size: u64,
    hw_code: Option<u16>,
    write_body: F,
) -> Result<PartitionBackupInfo, BackupError>
where
    F: FnOnce(&mut File) -> Result<String, BackupError>,
{
    fs::create_dir_all(dir).map_err(|error| {
        BackupError::Io(io::Error::new(
            error.kind(),
            format!("cannot create backup directory {}: {error}", dir.display()),
        ))
    })?;
    let timestamp = timestamp_now()?;
    let path = dir.join(format!("{name}-{timestamp}.bin"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                BackupError::AlreadyExists(path.clone())
            } else {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("cannot create backup {}: {error}", path.display()),
                ))
            }
        })?;
    let sha256 = write_body(&mut file)?;
    file.flush()?;
    let sidecar_path = path.with_extension("json");
    let sidecar = json!({
        "partition": name,
        "format": "raw",
        "address": address,
        "size": size,
        "sha256": sha256,
        "hw_code": hw_code,
        "timestamp": timestamp,
    });
    let mut sidecar_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&sidecar_path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                BackupError::AlreadyExists(sidecar_path.clone())
            } else {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!(
                        "cannot create backup sidecar {}: {error}",
                        sidecar_path.display()
                    ),
                ))
            }
        })?;
    sidecar_file.write_all(serde_json::to_string_pretty(&sidecar)?.as_bytes())?;
    sidecar_file.flush()?;
    Ok(PartitionBackupInfo {
        path,
        sha256,
        address,
        size,
    })
}

/// Escribe un backup de partición a partir de unos bytes ya
/// leídos (particiones pequeñas). El sidecar lleva el modelo
/// (hw_code si se conoce), la dirección, el tamaño y el
/// SHA-256. No sobrescribe: si el fichero existe, error.
pub fn write_partition_backup_bytes(
    dir: &Path,
    name: &str,
    address: u64,
    hw_code: Option<u16>,
    data: &[u8],
) -> Result<PartitionBackupInfo, BackupError> {
    let size = data.len() as u64;
    write_backup_file(dir, name, address, size, hw_code, |file| {
        file.write_all(data)?;
        Ok(sha256_hex(data))
    })
}

/// Escribe un backup de partición volcando `size` bytes desde
/// `reader` (particiones grandes, sin cargarlas en RAM). Si el
/// lector da menos bytes de los pedidos (o más), error: un
/// backup corto no es un backup.
pub fn write_partition_backup_stream(
    dir: &Path,
    name: &str,
    address: u64,
    hw_code: Option<u16>,
    reader: &mut dyn Read,
    size: u64,
) -> Result<PartitionBackupInfo, BackupError> {
    write_backup_file(dir, name, address, size, hw_code, |file| {
        let mut hasher = Sha256::new();
        let mut remaining = size;
        let mut buf = vec![0u8; 1024 * 1024];
        while remaining > 0 {
            let want = (remaining.min(buf.len() as u64)) as usize;
            let read = reader.read(&mut buf[..want]).map_err(|error| {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("backup stream read failed: {error}"),
                ))
            })?;
            if read == 0 {
                return Err(BackupError::InvalidBackup(format!(
                    "backup stream ended early: {remaining} of {size} bytes missing"
                )));
            }
            hasher.update(&buf[..read]);
            file.write_all(&buf[..read])?;
            remaining -= read as u64;
        }
        // Un lector que dé más bytes de los pedidos también es
        // un backup corrupto: se detecta leyendo un byte más.
        let mut extra = [0u8; 1];
        if reader.read(&mut extra)? != 0 {
            return Err(BackupError::InvalidBackup(format!(
                "backup stream has more than {size} bytes"
            )));
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    })
}

/// Lee una partición por nombre (GPT primero, PMT si no hay
/// GPT o el nombre no está en ella) y la vuelca a disco en
/// `dir` como `<nombre>-<YYYYMMDD-HHMMSS>.bin` + sidecar
/// `.json` (modelo/hw_code, dirección, tamaño, SHA-256).
/// Particiones pequeñas se leen enteras; las grandes se
/// vuelcan por tramos con read_partition_to_writer /
/// read_flash_to_writer, sin cargarlas en RAM. No sobrescribe
/// un backup existente. Devuelve la ruta y el SHA-256: el
/// llamador lo muestra en el log antes de escribir nada.
pub fn backup_partition_to_file(
    session: &mut DaSession,
    name: &str,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    dir: &Path,
) -> Result<PartitionBackupInfo, BackupError> {
    let (offset, size) = if let Some(table) = gpt {
        match resolve_partition(name, table) {
            Ok(found) => found,
            Err(_) => match pmt {
                Some(table) => resolve_pmt_partition(name, table).map_err(|error| {
                    BackupError::InvalidPartition(format!(
                        "partition {name} not found in the GPT table or the PMT table: {error}"
                    ))
                })?,
                None => {
                    return Err(BackupError::InvalidPartition(format!(
                        "partition {name} not found in the GPT table"
                    )))
                }
            },
        }
    } else if let Some(table) = pmt {
        resolve_pmt_partition(name, table).map_err(|error| {
            BackupError::InvalidPartition(format!(
                "partition {name} not found in the PMT table: {error}"
            ))
        })?
    } else {
        return Err(BackupError::InvalidPartition(
            "backup_partition_to_file needs a GPT table, a PMT table, or both".to_string(),
        ));
    };
    if size == 0 {
        return Err(BackupError::InvalidPartition(format!(
            "partition {name} has size 0: nothing to back up"
        )));
    }
    let hw_code = session.hw_code;
    if size <= BACKUP_WHOLE_READ_LIMIT {
        let length = u32::try_from(size).map_err(|_| {
            BackupError::InvalidPartition(format!(
                "partition {name} size 0x{size:x} does not fit in a 32-bit legacy read length"
            ))
        })?;
        let data = session.read_partition_any(name, gpt, pmt, length)?;
        if data.len() as u64 != size {
            return Err(BackupError::InvalidBackup(format!(
                "short read backing up {name}: got {} of {size} bytes",
                data.len()
            )));
        }
        return write_partition_backup_bytes(dir, name, offset, hw_code, &data);
    }
    // Partición grande: volcado por tramos, sin cargarla en
    // RAM. La dirección legacy es u32: un offset o un tramo
    // fuera de u32 es error, nunca se envuelve en silencio.
    let address = u32::try_from(offset).map_err(|_| {
        BackupError::InvalidPartition(format!(
            "partition {name} offset 0x{offset:x} does not fit in a 32-bit legacy address"
        ))
    })?;
    let storage = session.storage;
    let part = session.part;
    write_backup_file(dir, name, offset, size, hw_code, |file| {
        let mut hasher = Sha256::new();
        let mut remaining = size;
        let mut chunk_offset: u64 = 0;
        while remaining > 0 {
            let chunk = remaining.min(BACKUP_STREAM_CHUNK);
            let chunk_address = (address as u64)
                .checked_add(chunk_offset)
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| {
                    BackupError::InvalidPartition(format!(
                        "partition {name} chunk at 0x{chunk_offset:x} does not fit in a 32-bit legacy address"
                    ))
                })?;
            let chunk_len = u32::try_from(chunk).map_err(|_| {
                BackupError::InvalidPartition(format!(
                    "partition {name} chunk size 0x{chunk:x} does not fit in a 32-bit legacy read length"
                ))
            })?;
            // Hasher como writer: read_flash_to_writer vuelca
            // en él y el hash se calcula al vuelo.
            let mut hashing = HashingWriter {
                inner: &mut *file,
                hasher: &mut hasher,
            };
            let written =
                session.read_flash_to_writer(chunk_address, chunk_len, storage, part, &mut hashing)?;
            if written != chunk {
                return Err(BackupError::InvalidBackup(format!(
                    "short read backing up {name}: got {written} of {chunk} bytes in chunk at 0x{chunk_offset:x}"
                )));
            }
            chunk_offset += chunk;
            remaining -= chunk;
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    })
}

/// Writer que reenvía a otro writer y alimenta un SHA-256 al
/// vuelo: el volcado por tramos hashea sin guardar los datos.
struct HashingWriter<'a, W: Write> {
    inner: &'a mut W,
    hasher: &'a mut Sha256,
}

impl<W: Write> Write for HashingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hasher.update(&buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// ---------------------------------------------------------------------
// Backup del seccfg.
// ---------------------------------------------------------------------

/// Metadatos del sidecar de un backup de seccfg (lo que se
/// sabe del seccfg leído: algoritmo y estado de bloqueo).
#[derive(Clone, Debug)]
pub struct SeccfgBackupMeta {
    /// Algoritmo con el que verificó el hash (Sha, SW, Hw...).
    pub algo: String,
    /// Estado de bloqueo leído (p. ej. "default (locked)").
    pub lock: String,
    /// hw_code del equipo, si se conoce.
    pub hw_code: Option<u16>,
}

/// Un backup de seccfg cargado y verificado desde disco.
#[derive(Clone, Debug)]
pub struct LoadedSeccfgBackup {
    /// Bytes del backup (0x200 en V4, 0x1A00 en V3).
    pub bytes: Vec<u8>,
    /// Formato detectado por la cabecera.
    pub format: super::seccfg_v3::SecCfgFormat,
    /// Algoritmo del sidecar (o "unknown" si no hay sidecar).
    pub algo: String,
    /// Estado de bloqueo del sidecar (o "unknown").
    pub lock: String,
    /// Dirección del sidecar, si la había.
    pub address: Option<u64>,
    /// SHA-256 de los bytes leídos.
    pub sha256: String,
}

/// Nombre de fichero con marca temporal para un backup de
/// seccfg: `seccfg-v4-<YYYYMMDD-HHMMSS>.bin` o
/// `seccfg-v3-<YYYYMMDD-HHMMSS>.bin`.
pub fn seccfg_backup_filename(
    format: super::seccfg_v3::SecCfgFormat,
    timestamp: &str,
) -> String {
    match format {
        super::seccfg_v3::SecCfgFormat::V3 => format!("seccfg-v3-{timestamp}.bin"),
        super::seccfg_v3::SecCfgFormat::V4 => format!("seccfg-v4-{timestamp}.bin"),
        super::seccfg_v3::SecCfgFormat::Unknown => format!("seccfg-unknown-{timestamp}.bin"),
    }
}

/// Guarda un backup de seccfg en `path` (ruta completa del
/// .bin, que el llamador construye con
/// seccfg_backup_filename + el directorio): los bytes tal
/// cual se leyeron, más un sidecar `.json` con formato,
/// dirección, algoritmo, estado de bloqueo, hw_code, marca
/// temporal y SHA-256. La longitud tiene que ser la del
/// formato (0x200 en V4, 0x1A00 en V3): un backup corto no
/// se guarda. No sobrescribe: si el fichero existe, error.
/// Devuelve la ruta escrita.
pub fn save_seccfg_backup(
    path: &Path,
    format: super::seccfg_v3::SecCfgFormat,
    address: u64,
    raw_bytes: &[u8],
    meta: &SeccfgBackupMeta,
) -> Result<PathBuf, BackupError> {
    let expected_len = match format {
        super::seccfg_v3::SecCfgFormat::V3 => SECCFG_V3_READ_LEN,
        super::seccfg_v3::SecCfgFormat::V4 => SECCFG_READ_LEN,
        super::seccfg_v3::SecCfgFormat::Unknown => {
            return Err(BackupError::InvalidBackup(
                "cannot back up a seccfg of unknown format".to_string(),
            ))
        }
    };
    if raw_bytes.len() != expected_len {
        return Err(BackupError::InvalidBackup(format!(
            "seccfg {} backup must be {expected_len:#x} bytes, got {:#x}",
            format.display(),
            raw_bytes.len()
        )));
    }
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir).map_err(|error| {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("cannot create backup directory {}: {error}", dir.display()),
                ))
            })?;
        }
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                BackupError::AlreadyExists(path.to_path_buf())
            } else {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!("cannot create seccfg backup {}: {error}", path.display()),
                ))
            }
        })?;
    file.write_all(raw_bytes)?;
    file.flush()?;
    let sha256 = sha256_hex(raw_bytes);
    let timestamp = timestamp_now()?;
    let sidecar_path = path.with_extension("json");
    let sidecar = json!({
        "partition": "seccfg",
        "format": format.display(),
        "address": address,
        "algo": meta.algo,
        "lock": meta.lock,
        "hw_code": meta.hw_code,
        "timestamp": timestamp,
        "sha256": sha256,
    });
    let mut sidecar_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&sidecar_path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                BackupError::AlreadyExists(sidecar_path.clone())
            } else {
                BackupError::Io(io::Error::new(
                    error.kind(),
                    format!(
                        "cannot create seccfg backup sidecar {}: {error}",
                        sidecar_path.display()
                    ),
                ))
            }
        })?;
    sidecar_file.write_all(serde_json::to_string_pretty(&sidecar)?.as_bytes())?;
    sidecar_file.flush()?;
    Ok(path.to_path_buf())
}

/// Verifica unos bytes de seccfg sin sesión (solo host):
/// detecta el formato por la cabecera, exige la longitud del
/// formato (0x200 en V4, 0x1A00 en V3) y re-parsea/verifica
/// los bytes con los algoritmos del host (Sha y SW). Un hash
/// HW no verifica sin el motor SEJ del equipo: se devuelve
/// un error claro (nunca se restaura a ciegas). Devuelve el
/// formato verificado.
pub fn verify_seccfg_backup_bytes(
    bytes: &[u8],
) -> Result<super::seccfg_v3::SecCfgFormat, BackupError> {
    use super::seccfg_v3::SecCfgFormat;
    let format = super::seccfg_v3::detect_seccfg_format(bytes);
    match format {
        SecCfgFormat::V4 => {
            if bytes.len() != SECCFG_READ_LEN {
                return Err(BackupError::InvalidBackup(format!(
                    "seccfg V4 backup must be {SECCFG_READ_LEN:#x} bytes, got {:#x}",
                    bytes.len()
                )));
            }
            parse_seccfg(bytes).map_err(|error| match error {
                super::seccfg::SeccfgError::HashMismatch => BackupError::InvalidBackup(
                    "seccfg V4 backup hash does not verify on the host (it may be a hardware-sealed hash: restoring needs a live device session to verify; refusing to restore blind)".to_string(),
                ),
                other => BackupError::InvalidBackup(format!("seccfg V4 backup invalid: {other}")),
            })?;
        }
        SecCfgFormat::V3 => {
            if bytes.len() != SECCFG_V3_READ_LEN {
                return Err(BackupError::InvalidBackup(format!(
                    "seccfg V3 backup must be {SECCFG_V3_READ_LEN:#x} bytes, got {:#x}",
                    bytes.len()
                )));
            }
            parse_seccfg_v3(bytes).map_err(|error| match error {
                super::seccfg_v3::SeccfgV3Error::InnerUnverified => {
                    BackupError::InvalidBackup(
                        "seccfg V3 backup inner data does not verify on the host (it may be a hardware-sealed inner: restoring needs a live device session to verify; refusing to restore blind)".to_string(),
                    )
                }
                other => {
                    BackupError::InvalidBackup(format!("seccfg V3 backup invalid: {other}"))
                }
            })?;
        }
        SecCfgFormat::Unknown => {
            return Err(BackupError::InvalidBackup(
                "seccfg backup has an unknown format (neither V3 nor V4 header)".to_string(),
            ));
        }
    }
    Ok(format)
}

/// Carga un backup de seccfg desde `path` (.bin) y lo
/// verifica con verify_seccfg_backup_bytes (longitud,
/// formato y hash en el host). Si hay sidecar `.json`, se
/// lee y se comprueba su SHA-256 contra los bytes; sin
/// sidecar, algo/lock/address quedan en "unknown"/None.
/// Un backup que no verifica no se carga: nunca se restaura
/// a ciegas.
pub fn load_seccfg_backup(path: &Path) -> Result<LoadedSeccfgBackup, BackupError> {
    let bytes = fs::read(path).map_err(|error| {
        BackupError::Io(io::Error::new(
            error.kind(),
            format!("cannot read seccfg backup {}: {error}", path.display()),
        ))
    })?;
    let format = verify_seccfg_backup_bytes(&bytes)?;
    let sha256 = sha256_hex(&bytes);
    let mut algo = "unknown".to_string();
    let mut lock = "unknown".to_string();
    let mut address = None;
    let sidecar_path = path.with_extension("json");
    if let Ok(sidecar_text) = fs::read_to_string(&sidecar_path) {
        let sidecar: serde_json::Value =
            serde_json::from_str(&sidecar_text).map_err(|error| {
                BackupError::InvalidBackup(format!(
                    "seccfg backup sidecar {} is not valid JSON: {error}",
                    sidecar_path.display()
                ))
            })?;
        if let Some(sidecar_sha) = sidecar.get("sha256").and_then(|value| value.as_str()) {
            if sidecar_sha != sha256 {
                return Err(BackupError::InvalidBackup(format!(
                    "seccfg backup sidecar SHA-256 ({sidecar_sha}) does not match the backup bytes ({sha256}): the backup is corrupt"
                )));
            }
        }
        if let Some(value) = sidecar.get("algo").and_then(|value| value.as_str()) {
            algo = value.to_string();
        }
        if let Some(value) = sidecar.get("lock").and_then(|value| value.as_str()) {
            lock = value.to_string();
        }
        address = sidecar.get("address").and_then(|value| value.as_u64());
    }
    Ok(LoadedSeccfgBackup {
        bytes,
        format,
        algo,
        lock,
        address,
        sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Directorio temporal único para un test (se borra al
    /// final; sin dependencia de tempfile).
    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("aleja-tool-backup-tests")
            .join(format!("{name}-{}-{}", std::process::id(), timestamp_now().unwrap_or_default()));
        fs::create_dir_all(&dir).expect("test dir must be created");
        dir
    }

    fn remove_test_dir(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn timestamp_matches_known_dates() {
        // Epoch UTC y una fecha conocida (2023-11-14 22:13:20
        // UTC = 1700000000).
        assert_eq!(timestamp_from_unix(0), "19700101-000000");
        assert_eq!(timestamp_from_unix(1_700_000_000), "20231114-221320");
        assert_eq!(timestamp_from_unix(86_400), "19700102-000000");
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn write_bytes_roundtrip_and_sidecar() {
        let dir = test_dir("bytes");
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let info = write_partition_backup_bytes(&dir, "frp", 0x100000, Some(0x1234), &data)
            .expect("backup must be written");
        assert!(info.path.exists(), "backup file must exist");
        assert_eq!(info.sha256, sha256_hex(&data));
        assert_eq!(info.address, 0x100000);
        assert_eq!(info.size, data.len() as u64);
        let back = fs::read(&info.path).expect("backup must be readable");
        assert_eq!(back, data, "roundtrip bytes must match");
        let sidecar_path = info.path.with_extension("json");
        let sidecar: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(&sidecar_path).expect("sidecar must exist"),
        )
        .expect("sidecar must be valid JSON");
        assert_eq!(sidecar["partition"], "frp");
        assert_eq!(sidecar["format"], "raw");
        assert_eq!(sidecar["address"], 0x100000);
        assert_eq!(sidecar["size"], data.len() as u64);
        assert_eq!(sidecar["sha256"], sha256_hex(&data));
        assert_eq!(sidecar["hw_code"], 0x1234);
        remove_test_dir(&dir);
    }

    #[test]
    fn write_refuses_to_overwrite() {
        let dir = test_dir("overwrite");
        let data = b"backup data";
        let info = write_partition_backup_bytes(&dir, "frp", 0x100000, None, data)
            .expect("first backup must be written");
        // Mismo nombre de fichero: el segundo intento (con el
        // mismo segundo en la marca) debe fallar; si el reloj
        // cambió de segundo, el nombre cambia y no hay
        // colisión: en ese caso se fuerza la colisión
        // escribiendo de nuevo sobre la misma ruta.
        let direct = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info.path);
        assert!(
            direct.is_err(),
            "create_new on an existing backup must fail"
        );
        remove_test_dir(&dir);
    }

    #[test]
    fn write_stream_roundtrip_and_rejects_short_stream() {
        let dir = test_dir("stream");
        let data: Vec<u8> = (0..5_000_000u32).map(|i| (i % 251) as u8).collect();
        let mut reader = Cursor::new(data.clone());
        let info =
            write_partition_backup_stream(&dir, "userdata", 0x1000000, None, &mut reader, data.len() as u64)
                .expect("stream backup must be written");
        assert_eq!(info.sha256, sha256_hex(&data));
        assert_eq!(fs::read(&info.path).expect("backup must be readable"), data);
        // Flujo corto: faltan bytes (otro nombre para no
        // chocar con el backup anterior del mismo segundo).
        let mut short = Cursor::new(data[..100].to_vec());
        let error = write_partition_backup_stream(
            &dir,
            "userdata-short",
            0x1000000,
            None,
            &mut short,
            data.len() as u64,
        )
        .expect_err("short stream must error");
        assert!(
            matches!(error, BackupError::InvalidBackup(_)),
            "short stream must be InvalidBackup: {error}"
        );
        remove_test_dir(&dir);
    }

    /// Seccfg V4 sintético válido con algoritmo Sha (mismo
    /// constructor que en seccfg.rs).
    fn synthetic_sha_seccfg_v4(lock: u32) -> Vec<u8> {
        use sha2::Digest as _;
        let mut data = vec![0u8; SECCFG_READ_LEN];
        data[0..4].copy_from_slice(&0x4D4D4D4Du32.to_le_bytes());
        data[4..8].copy_from_slice(&4u32.to_le_bytes());
        data[8..12].copy_from_slice(&60u32.to_le_bytes());
        data[12..16].copy_from_slice(&lock.to_le_bytes());
        data[16..20].copy_from_slice(&0u32.to_le_bytes());
        data[20..24].copy_from_slice(&0u32.to_le_bytes());
        data[24..28].copy_from_slice(&0x45454545u32.to_le_bytes());
        let digest = Sha256::digest(&data[..28]);
        data[28..60].copy_from_slice(digest.as_slice());
        data
    }

    /// Seccfg V3 sintético válido con algoritmo SW (mismo
    /// constructor que en seccfg_v3.rs).
    fn synthetic_sw_seccfg_v3(attr: u32, enc_len: u32) -> Option<Vec<u8>> {
        use crate::mtk::da::seccfg::aes256_cbc_encrypt_sw;
        let mut inner = vec![0u8; crate::mtk::da::seccfg_v3::SECCFG_V3_DATA_LEN];
        inner[0..4].copy_from_slice(b"IIII");
        inner[0x824..0x828].copy_from_slice(&0x43434343u32.to_le_bytes());
        inner[0x828..0x82c].copy_from_slice(&attr.to_le_bytes());
        inner[0x850..0x854].copy_from_slice(b"XXXX");
        aes256_cbc_encrypt_sw(&mut inner).ok()?;
        let mut data = vec![0u8; SECCFG_V3_READ_LEN];
        data[..16].copy_from_slice(b"AND_SECCFG_v\0\0\0\0");
        data[0x10..0x14].copy_from_slice(&0x4D4D4D4Du32.to_le_bytes());
        data[0x14..0x18].copy_from_slice(&3u32.to_le_bytes());
        data[0x18..0x1c].copy_from_slice(&0x1860u32.to_le_bytes());
        data[0x20..0x24].copy_from_slice(&enc_len.to_le_bytes());
        data[0x2c..0x2c + crate::mtk::da::seccfg_v3::SECCFG_V3_DATA_LEN].copy_from_slice(&inner);
        data[0x185c..0x1860].copy_from_slice(&0x45454545u32.to_le_bytes());
        Some(data)
    }

    #[test]
    fn seccfg_backup_roundtrip_v4_sha() {
        let dir = test_dir("seccfg-v4");
        let bytes = synthetic_sha_seccfg_v4(1);
        let meta = SeccfgBackupMeta {
            algo: "Sha (plain SHA-256)".to_string(),
            lock: "default (locked)".to_string(),
            hw_code: Some(0x1234),
        };
        let path = dir.join(seccfg_backup_filename(
            crate::mtk::da::seccfg_v3::SecCfgFormat::V4,
            &timestamp_now().expect("timestamp"),
        ));
        let saved = save_seccfg_backup(
            &path,
            crate::mtk::da::seccfg_v3::SecCfgFormat::V4,
            0x800000,
            &bytes,
            &meta,
        )
        .expect("V4 backup must be saved");
        assert_eq!(saved, path);
        let loaded = load_seccfg_backup(&path).expect("V4 backup must load");
        assert_eq!(loaded.bytes, bytes);
        assert_eq!(loaded.format, crate::mtk::da::seccfg_v3::SecCfgFormat::V4);
        assert_eq!(loaded.algo, "Sha (plain SHA-256)");
        assert_eq!(loaded.lock, "default (locked)");
        assert_eq!(loaded.address, Some(0x800000));
        assert_eq!(loaded.sha256, sha256_hex(&bytes));
        remove_test_dir(&dir);
    }

    #[test]
    fn seccfg_backup_roundtrip_v3_sw() {
        let dir = test_dir("seccfg-v3");
        let bytes = synthetic_sw_seccfg_v3(0x33333333, 0x01000000)
            .expect("synthetic SW V3 seccfg must build");
        let meta = SeccfgBackupMeta {
            algo: "SW (AES-256-CBC, fixed software key)".to_string(),
            lock: "default (locked)".to_string(),
            hw_code: None,
        };
        let path = dir.join(seccfg_backup_filename(
            crate::mtk::da::seccfg_v3::SecCfgFormat::V3,
            &timestamp_now().expect("timestamp"),
        ));
        save_seccfg_backup(
            &path,
            crate::mtk::da::seccfg_v3::SecCfgFormat::V3,
            0x800000,
            &bytes,
            &meta,
        )
        .expect("V3 backup must be saved");
        let loaded = load_seccfg_backup(&path).expect("V3 backup must load");
        assert_eq!(loaded.bytes, bytes);
        assert_eq!(loaded.format, crate::mtk::da::seccfg_v3::SecCfgFormat::V3);
        assert_eq!(loaded.sha256, sha256_hex(&bytes));
        remove_test_dir(&dir);
    }

    #[test]
    fn seccfg_backup_refuses_bad_backups() {
        let dir = test_dir("seccfg-bad");
        // Truncado (V4 con menos de 0x200).
        let truncated = synthetic_sha_seccfg_v4(1)[..0x100].to_vec();
        assert!(
            matches!(
                verify_seccfg_backup_bytes(&truncated),
                Err(BackupError::InvalidBackup(_))
            ),
            "truncated V4 backup must be refused"
        );
        // Formato desconocido.
        assert!(
            matches!(
                verify_seccfg_backup_bytes(&[0xAAu8; 0x200]),
                Err(BackupError::InvalidBackup(_))
            ),
            "unknown-format backup must be refused"
        );
        // Hash corrupto (un byte cambiado en el hash guardado).
        let mut corrupt = synthetic_sha_seccfg_v4(1);
        corrupt[40] ^= 0xFF;
        assert!(
            matches!(
                verify_seccfg_backup_bytes(&corrupt),
                Err(BackupError::InvalidBackup(_))
            ),
            "corrupt-hash V4 backup must be refused"
        );
        // Longitud V3 incorrecta (cabecera V3 con 0x200 bytes).
        let v3_short = synthetic_sw_seccfg_v3(0x33333333, 0x01000000)
            .expect("synthetic SW V3 seccfg must build")[..0x200]
            .to_vec();
        assert!(
            matches!(
                verify_seccfg_backup_bytes(&v3_short),
                Err(BackupError::InvalidBackup(_))
            ),
            "wrong-length V3 backup must be refused"
        );
        // Guardar se niega a sobrescribir.
        let bytes = synthetic_sha_seccfg_v4(1);
        let meta = SeccfgBackupMeta {
            algo: "Sha".to_string(),
            lock: "default (locked)".to_string(),
            hw_code: None,
        };
        let path = dir.join("seccfg-v4-test.bin");
        save_seccfg_backup(
            &path,
            crate::mtk::da::seccfg_v3::SecCfgFormat::V4,
            0x800000,
            &bytes,
            &meta,
        )
        .expect("first save must work");
        let error = save_seccfg_backup(
            &path,
            crate::mtk::da::seccfg_v3::SecCfgFormat::V4,
            0x800000,
            &bytes,
            &meta,
        )
        .expect_err("second save on the same path must fail");
        assert!(
            matches!(error, BackupError::AlreadyExists(_)),
            "overwrite must be AlreadyExists: {error}"
        );
        // El sidecar con SHA-256 distinto se rechaza al cargar.
        let sidecar_path = path.with_extension("json");
        let mut sidecar: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&sidecar_path).expect("sidecar"))
                .expect("sidecar JSON");
        sidecar["sha256"] = json!("0000000000000000000000000000000000000000000000000000000000000000");
        fs::write(&sidecar_path, serde_json::to_string_pretty(&sidecar).expect("sidecar JSON"))
            .expect("sidecar rewrite");
        assert!(
            matches!(
                load_seccfg_backup(&path),
                Err(BackupError::InvalidBackup(_))
            ),
            "sidecar SHA-256 mismatch must be refused"
        );
        remove_test_dir(&dir);
    }
}
