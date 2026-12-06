use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

use crate::samsung::odin::{lz4_frame_content_size, PitData};
use super::mapping::{map_plan_to_pit, partition_base_from_entry_name};
use super::md5::firmware_tar_effective_len;
use super::plan::{FlashSelection, MappedEntry, PlannedEntry};
use super::slots::FirmwareSlot;

/// ¿Es este fichero un tar (.tar o .tar.md5) o una imagen suelta?
pub(crate) fn firmware_kind_of(path: &Path) -> FirmwareFileKind {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.ends_with(".tar") || name.ends_with(".tar.md5") {
        FirmwareFileKind::Tar
    } else {
        FirmwareFileKind::SingleImage
    }
}

pub(crate) enum FirmwareFileKind {
    Tar,
    SingleImage,
}

/// Inspecciona un fichero de firmware (host-only, solo cabeceras,
/// sin USB): .tar/.tar.md5 -> una entrada por fichero regular
/// del tar; .img/.img.lz4/.pit suelto -> una sola entrada con el
/// nombre del fichero. El md5 del .tar.md5 se quita, no se verifica.
pub fn inspect_firmware_file(
    slot: FirmwareSlot,
    path: &Path,
) -> Result<Vec<PlannedEntry>, String> {
    match firmware_kind_of(path) {
        FirmwareFileKind::Tar => inspect_tar(slot, path),
        FirmwareFileKind::SingleImage => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .ok_or_else(|| format!("file has no name: {}", path.display()))?;
            let size = std::fs::metadata(path)
                .map_err(|error| format!("cannot stat {}: {error}", path.display()))?
                .len();
            let compressed = name.to_lowercase().ends_with(".lz4");
            // El tamaño descomprimido se lee aquí mismo (los
            // primeros 19 bytes del fichero, la cabecera LZ4):
            // una imagen suelta no vuelve a abrirse para el
            // total de sesión.
            let decompressed_size_bytes = if compressed {
                lz4_content_size_of_file_prefix(path)
            } else {
                Some(size)
            };
            Ok(vec![PlannedEntry {
                entry_name: name.clone(),
                partition_base: partition_base_from_entry_name(&name),
                size_bytes: size,
                compressed,
                decompressed_size_bytes,
                is_pit: name.to_lowercase().ends_with(".pit"),
                source_file: path.display().to_string(),
                slot,
            }])
        }
    }
}

/// Lee solo las cabeceras del tar (con seek: no se lee el
/// contenido de ninguna entrada). El lector se limita a la
/// longitud efectiva, así el trailer md5 no llega al parser.
/// Con `entries()` normal, `next_entry_raw` avanza con
/// `skip(delta)` y para archivos no-seek `skip()` lee y
/// descarta los datos en trozos de 32 KiB: inspeccionar un AP
/// de 2,5 GB leía 2,5 GB del disco (revisión profunda, ítem 6).
/// Con `entries_with_seek()` el salto es un seek de verdad.
pub(crate) fn inspect_tar(slot: FirmwareSlot, path: &Path) -> Result<Vec<PlannedEntry>, String> {
    let effective = firmware_tar_effective_len(path)
        .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
    let file =
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    inspect_tar_with_reader(slot, file.take(effective), &path.display().to_string())
}

/// Inspecciona un tar desde un lector con seek (una sola
/// pasada): solo se leen las cabeceras de 512 B y, de cada
/// entrada .lz4, sus primeros 19 bytes (la cabecera del
/// frame, para guardar su content size en la entrada). El
/// resto de los datos se SALTA con seek, sin leerlo. La
/// entrada .lz4 queda leída a medias y el iterador salta el
/// resto al pasar a la siguiente: el `skip()` con seek de
/// tar 0.4.46 descuenta lo ya leído de la posición, así que
/// el salto cae justo en la cabecera siguiente.
pub(crate) fn inspect_tar_with_reader<R: Read + Seek>(
    slot: FirmwareSlot,
    reader: R,
    source_file: &str,
) -> Result<Vec<PlannedEntry>, String> {
    let mut archive = tar::Archive::new(reader);
    let mut planned = Vec::new();
    let entries = archive
        .entries_with_seek()
        .map_err(|error| format!("cannot read tar {source_file}: {error}"))?;
    for entry in entries {
        let mut entry = entry
            .map_err(|error| format!("cannot read tar entry in {source_file}: {error}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry
            .path()
            .map_err(|error| format!("cannot read tar entry name in {source_file}: {error}"))?;
        let Some(file_name) = entry_path.file_name() else {
            continue;
        };
        let name = file_name.to_string_lossy().into_owned();
        let size = entry
            .header()
            .size()
            .map_err(|error| format!("cannot read tar entry size in {source_file}: {error}"))?;
        let compressed = name.to_lowercase().ends_with(".lz4");
        // Tamaño descomprimido en la misma pasada: solo los
        // primeros 19 bytes del frame. Una cabecera inválida
        // o sin content size deja None: no es error de
        // inspección (el total de sesión y el flasheo dirán
        // lo suyo al leerla, como antes).
        let decompressed_size_bytes = if compressed {
            let prefix = read_prefix_from(&mut entry, LZ4_HEADER_PREFIX_LEN);
            if prefix.is_empty() {
                None
            } else {
                lz4_frame_content_size(&prefix).ok().flatten()
            }
        } else {
            Some(size)
        };
        planned.push(PlannedEntry {
            entry_name: name.clone(),
            partition_base: partition_base_from_entry_name(&name),
            size_bytes: size,
            compressed,
            decompressed_size_bytes,
            is_pit: name.to_lowercase().ends_with(".pit"),
            source_file: source_file.to_string(),
            slot,
        });
    }
    if planned.is_empty() {
        return Err(format!(
            "no flashable files inside tar {source_file}"
        ));
    }
    Ok(planned)
}

/// Primeros `len` bytes de un lector (hasta `len`, o menos si
/// se acaba antes o si leer falla: nunca más de `len`).
fn read_prefix_from<R: Read>(reader: &mut R, len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    let mut read = 0usize;
    while read < len {
        match reader.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(_) => return Vec::new(),
        }
    }
    buf.truncate(read);
    buf
}

/// Cabecera máxima de un frame LZ4 (magic 4 + FLG 1 + BD 1 +
/// content size 8 + dict id 4 + checksum 1): con estos bytes
/// basta para leer el tamaño descomprimido que anuncia la
/// cabecera, sin descomprimir nada.
const LZ4_HEADER_PREFIX_LEN: usize = 19;

/// Primeros bytes de una entrada de un tar, por nombre (la
/// primera gana si el tar trae el mismo nombre dos veces, como
/// en flash_tar_data). Solo cabecera + inicio de la entrada: el
/// resto del tar se SALTA con seek (entries_with_seek), sin
/// leerlo — con entries() normal, saltar el super de 2,5 GB
/// leería el fichero entero del disco. None si el fichero no se
/// puede abrir/leer o la entrada no está.
fn tar_entry_prefix(path: &Path, entry_name: &str, len: usize) -> Option<Vec<u8>> {
    let effective = firmware_tar_effective_len(path).ok()?;
    let file = File::open(path).ok()?;
    let mut archive = tar::Archive::new(file.take(effective));
    let entries = archive.entries_with_seek().ok()?;
    for entry in entries {
        let mut entry = entry.ok()?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry.path().ok()?;
        let Some(file_name) = entry_path.file_name() else {
            continue;
        };
        if file_name.to_string_lossy() != entry_name {
            continue;
        }
        return Some(read_prefix_from(&mut entry, len));
    }
    None
}

/// Content size que anuncia la cabecera LZ4 de un fichero
/// suelto (sus primeros 19 bytes): None si no se puede leer
/// o la cabecera no trae content size (o es inválida: el
/// error lo dará el total de sesión / el flasheo, no la
/// inspección).
fn lz4_content_size_of_file_prefix(path: &Path) -> Option<u64> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    if file
        .take(LZ4_HEADER_PREFIX_LEN as u64)
        .read_to_end(&mut buf)
        .is_err()
    {
        return None;
    }
    lz4_frame_content_size(&buf).ok().flatten()
}

/// Tamaño DESCOMPRIMIDO de una entrada ya mapeada: .lz4 -> el
/// content size de su cabecera (sin descomprimir); cruda -> su
/// tamaño en el fichero. Ok(None) si no se puede saber (un .lz4
/// sin content size en la cabecera, o sin poder leer su inicio:
/// el flasheo lo dirá con su propio error al leerlo). Err si la
/// cabecera LZ4 es inválida o truncada: eso NO es "sin content
/// size", es un fichero corrupto que el flasheo va a rechazar
/// igual (Gemini tanda 10: tragar ese error con .ok().flatten()
/// lo disfrazaba de total desconocido).
fn mapped_entry_decompressed_size(
    path: &Path,
    mapped: &MappedEntry,
) -> Result<Option<u64>, String> {
    // Tamaño guardado en la inspección (misma pasada que
    // descubrió la entrada): no se re-abre el tar. Solo si
    // la inspección no lo supo (un .lz4 sin content size, o
    // un plan construido a mano) se lee la cabecera ahora.
    if let Some(size) = mapped.planned.decompressed_size_bytes {
        return Ok(Some(size));
    }
    if !mapped.planned.compressed {
        return Ok(Some(mapped.planned.size_bytes));
    }
    let prefix = match firmware_kind_of(path) {
        FirmwareFileKind::Tar => {
            tar_entry_prefix(path, &mapped.planned.entry_name, LZ4_HEADER_PREFIX_LEN)
        }
        FirmwareFileKind::SingleImage => {
            let Ok(file) = File::open(path) else {
                return Ok(None);
            };
            let mut buf = Vec::new();
            if file
                .take(LZ4_HEADER_PREFIX_LEN as u64)
                .read_to_end(&mut buf)
                .is_err()
            {
                return Ok(None);
            }
            Some(buf)
        }
    };
    let Some(prefix) = prefix else {
        return Ok(None);
    };
    lz4_frame_content_size(&prefix).map_err(|error| {
        format!(
            "invalid LZ4 header in {}: {error}",
            mapped.planned.entry_name
        )
    })
}

/// Total DESCOMPRIMIDO de las particiones que se van a flashear
/// en esta sesión (suma de los tamaños descomprimidos de las
/// entradas mapeadas, con la selección y el borrado aplicados):
/// es el total que se anuncia UNA sola vez al equipo con
/// 0x64/0x02 para que su barra de progreso siga el flasheo
/// completo. Ok(None) si no se puede saber con exactitud (algún
/// .lz4 sin content size en la cabecera, o total 0): el que
/// llama sigue con el anuncio por partición de siempre. Err si
/// no se puede leer o inspeccionar algún fichero, o si alguna
/// cabecera LZ4 es inválida: el que llama lo registra y sigue
/// igual. El .pit NO se cuenta (se envía por 0x65, no es una
/// partición flasheada).
///
/// Se calcula sobre un plan YA inspeccionado (p. ej. el que
/// trae la petición de flasheo de la GUI, o el que
/// `flash_firmware_slots` inspecciona una sola vez por
/// fichero): no se re-inspecciona ningún fichero. Los tamaños
/// descomprimidos salen de `PlannedEntry` (guardados en la
/// inspección); solo un .lz4 sin content size en la cabecera
/// re-lee su prefijo, una entrada y no el tar.
pub(crate) fn planned_session_total_bytes_with_plans(
    plans: &[(FirmwareSlot, PathBuf, Vec<PlannedEntry>)],
    pit: &PitData,
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
) -> Result<Option<u64>, String> {
    let mut ordered: Vec<&(FirmwareSlot, PathBuf, Vec<PlannedEntry>)> = plans.iter().collect();
    ordered.sort_by_key(|(slot, _, _)| slot.order());
    let mut total: u64 = 0;
    // Nombres ya contados, con su propio String: el `mapped` de
    // cada slot se descarta al final de su iteración y no puede
    // prestar &str de una vuelta a la siguiente (E0597).
    let mut seen_names: HashSet<String> = HashSet::new();
    for (_, path, plan) in ordered {
        let mapped = map_plan_to_pit(pit, plan, erase, repartition, selection);
        for entry in &mapped.partitions {
            // Contar cada nombre una sola vez por sesión:
            // el flasheo dedup igual (ver flash.rs), y el
            // total anunciado al teléfono debe ser lo que
            // se va a escribir de verdad.
            if !seen_names.insert(entry.planned.entry_name.clone()) {
                continue;
            }
            let Some(size) = mapped_entry_decompressed_size(path, entry)? else {
                return Ok(None);
            };
            total = total
                .checked_add(size)
                .ok_or_else(|| "session total overflows u64".to_string())?;
        }
    }
    if total == 0 {
        return Ok(None);
    }
    Ok(Some(total))
}
