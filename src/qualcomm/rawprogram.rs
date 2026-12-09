// rawprogram.rs — flasheo de un set rawprogram/patch (debrick por EDL).
//
// Flujo SAM-unbrick-debrick: Sahara → programmer → <configure> →
// <program> por cada entrada de rawprogram1–5.xml → <patch> por
// cada entrada de patch0–5.xml → <power value="reset" />. Todo en
// sectores absolutos: el equipo no tiene GPT válida y no hay nada
// que resolver. Las primitivas de escritura viven en firehose.rs
// (program_raw_sectors / patch_raw_sectors); aquí van el parseo
// de los XML y el flasheo del set completo.
//
// Sin dependencias nuevas: los atributos se leen buscando cadenas,
// mismo estilo que `response_value()` en firehose.rs.
//
// Dos desviaciones del esbozo de la propuesta (2026-12-06), ambas
// documentadas aquí y en el reporte:
// - `start_sector` se guarda como texto crudo del XML (String),
//   no como u64: el parseo no tiene al equipo delante y no puede
//   resolver `NUM_DISK_SECTORS-5.`; se resuelve en el flasheo
//   con `resolve_sector()`.
// - `RawPatchEntry` guarda además `filename` y `sector_size`.
//   En el flasheo solo se envían las entradas con
//   `filename="DISK"`: las demás (`gpt_main0.bin`,
//   `gpt_backup0.bin`) duplican a sus gemelas DISK en forma
//   relativa al fichero (p. ej. `gpt_backup0.bin` sector 0 es
//   el disco `NUM_DISK_SECTORS-5`), y mandarlas como DISK con
//   su `start_sector` crudo escribiría en los sectores
//   equivocados. Las gemelas DISK cubren solas el primario y
//   el backup.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::firehose::FirehoseSession;

/// Una entrada `<program … />` de un rawprogram*.xml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawProgramEntry {
    /// "" en el marcador last_parti: se salta.
    pub filename: String,
    pub label: String,
    /// Sector inicial absoluto, tal como viene en el XML: un
    /// número ("6") o una expresión `NUM_DISK_SECTORS-5.` (se
    /// resuelve en el flasheo con `resolve_sector()`).
    pub start_sector: String,
    pub num_partition_sectors: u64,
    pub physical_partition_number: u32,
    pub sector_size: u32,
}

/// Una entrada `<patch … />` de un patch*.xml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPatchEntry {
    /// Nombre del fichero al que va el parche en el XML
    /// ("DISK" o `gpt_main0.bin` / `gpt_backup0.bin`): en el
    /// flasheo solo se envían las de "DISK" (ver cabecera).
    pub filename: String,
    pub byte_offset: u32,
    pub size_in_bytes: u32,
    /// Sector inicial absoluto, tal como viene en el XML: un
    /// número o una expresión `NUM_DISK_SECTORS-5.` (se
    /// resuelve en el flasheo con `resolve_sector()`).
    pub start_sector: String,
    pub physical_partition_number: u32,
    /// Tal cual: "NUM_DISK_SECTORS-6.", "CRC32(2,4096)", "0".
    /// La evalúa el propio programmer, no el host.
    pub value: String,
    pub sector_size: u32,
}

/// Lee el valor de `attr="…"` dentro de un tag `<program … />`
/// (o `<patch … />`). Sin parser XML: búsqueda de cadenas,
/// mismo estilo que `response_value()` en firehose.rs.
fn tag_attr(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = tag.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn tag_attr_u64(tag: &str, attr: &str) -> Result<u64, String> {
    let raw = tag_attr(tag, attr).ok_or_else(|| format!("entry without {attr}: {tag}"))?;
    raw.parse()
        .map_err(|_| format!("entry attribute {attr}={raw:?} is not a number: {tag}"))
}

fn tag_attr_u32(tag: &str, attr: &str) -> Result<u32, String> {
    let raw = tag_attr(tag, attr).ok_or_else(|| format!("entry without {attr}: {tag}"))?;
    raw.parse()
        .map_err(|_| format!("entry attribute {attr}={raw:?} is not a number: {tag}"))
}

/// Todos los tags autocerrados `<name … />` del texto, en
/// orden. El nombre termina en espacio, tabulación o salto de
/// línea, así que `<programs>` no cuela como `<program>`.
fn tags<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let open = format!("<{name}");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find(&open) {
        let after = &rest[at..];
        let next = after[open.len()..].chars().next();
        if !matches!(next, Some(' ' | '\t' | '\n' | '\r')) {
            rest = &after[open.len()..];
            continue;
        }
        let Some(end) = after.find("/>") else {
            break;
        };
        let tag = &after[..end + 2];
        // Un '>' antes del cierre sería un tag no
        // autocerrado (o un comentario): se salta.
        if tag[..tag.len() - 2].contains('>') {
            rest = &after[end + 2..];
            continue;
        }
        out.push(tag);
        rest = &after[end + 2..];
    }
    out
}

/// Parsea un rawprogram*.xml (texto) a entradas. Sin crate XML:
/// lectura de atributos por búsqueda de cadenas. Las entradas
/// con `filename=""` (marcador `last_parti`) se conservan con
/// filename vacío para que el llamador las salte.
pub fn parse_rawprogram(xml: &str) -> Result<Vec<RawProgramEntry>, String> {
    let mut entries = Vec::new();
    for tag in tags(xml, "program") {
        let filename = tag_attr(tag, "filename")
            .ok_or_else(|| format!("program entry without filename: {tag}"))?;
        let label =
            tag_attr(tag, "label").ok_or_else(|| format!("program entry without label: {tag}"))?;
        let start_sector = tag_attr(tag, "start_sector")
            .ok_or_else(|| format!("program entry without start_sector: {tag}"))?;
        let num_partition_sectors = tag_attr_u64(tag, "num_partition_sectors")?;
        let physical_partition_number = tag_attr_u32(tag, "physical_partition_number")?;
        let sector_size = tag_attr_u32(tag, "SECTOR_SIZE_IN_BYTES")?;
        entries.push(RawProgramEntry {
            filename,
            label,
            start_sector,
            num_partition_sectors,
            physical_partition_number,
            sector_size,
        });
    }
    Ok(entries)
}

/// Parsea un patch*.xml (texto) a entradas. Mismo estilo que
/// `parse_rawprogram()`. Se conservan todas las entradas, con
/// su `filename` (`DISK` o `gpt_*.bin`): el flasheo filtra.
pub fn parse_patch(xml: &str) -> Result<Vec<RawPatchEntry>, String> {
    let mut entries = Vec::new();
    for tag in tags(xml, "patch") {
        let filename = tag_attr(tag, "filename")
            .ok_or_else(|| format!("patch entry without filename: {tag}"))?;
        let byte_offset = tag_attr_u32(tag, "byte_offset")?;
        let size_in_bytes = tag_attr_u32(tag, "size_in_bytes")?;
        let start_sector = tag_attr(tag, "start_sector")
            .ok_or_else(|| format!("patch entry without start_sector: {tag}"))?;
        let physical_partition_number = tag_attr_u32(tag, "physical_partition_number")?;
        let value =
            tag_attr(tag, "value").ok_or_else(|| format!("patch entry without value: {tag}"))?;
        let sector_size = tag_attr_u32(tag, "SECTOR_SIZE_IN_BYTES")?;
        entries.push(RawPatchEntry {
            filename,
            byte_offset,
            size_in_bytes,
            start_sector,
            physical_partition_number,
            value,
            sector_size,
        });
    }
    Ok(entries)
}

/// Resuelve un sector escrito como número o como expresión
/// `NUM_DISK_SECTORS-<n>.` usando el total de sectores del
/// `get_storage_info()` del LUN. Solo se admite la forma
/// `NUM_DISK_SECTORS` o `NUM_DISK_SECTORS-<n>.` (con o sin
/// punto final); cualquier otra expresión es error.
pub fn resolve_sector(expr: &str, num_disk_sectors: u64) -> Result<u64, String> {
    let expr = expr.trim();
    if let Ok(value) = expr.parse::<u64>() {
        return Ok(value);
    }
    let rest = expr.strip_suffix('.').unwrap_or(expr);
    let Some(rest) = rest.strip_prefix("NUM_DISK_SECTORS") else {
        return Err(format!("sector expression not supported: {expr:?}"));
    };
    if rest.is_empty() {
        return Ok(num_disk_sectors);
    }
    let Some(n) = rest.strip_prefix('-') else {
        return Err(format!("sector expression not supported: {expr:?}"));
    };
    let n: u64 = n
        .parse()
        .map_err(|_| format!("sector expression not supported: {expr:?}"))?;
    num_disk_sectors.checked_sub(n).ok_or_else(|| {
        format!("sector expression {expr:?} underflows NUM_DISK_SECTORS ({num_disk_sectors})")
    })
}

/// Sectores totales del LUN (`NUM_DISK_SECTORS` del programmer):
/// `total_blocks` bloques de `block_size` bytes, en unidades
/// del tamaño de sector de la sesión. Se asume que
/// total_blocks cuenta bloques de block_size (formato de
/// <getstorageinfo>); verificar en hardware.
fn num_disk_sectors(
    firehose: &mut FirehoseSession,
    physical_partition_number: u32,
) -> Result<u64, String> {
    let info = firehose
        .get_storage_info_typed(physical_partition_number)
        .map_err(|error| format!("get_storage_info (LUN {physical_partition_number}): {error}"))?;
    let sector_size = firehose.sector_size as u128;
    if sector_size == 0 {
        return Err("session sector_size is 0: start the Firehose session first".to_string());
    }
    if info.block_size == 0 {
        return Err(format!(
            "get_storage_info (LUN {physical_partition_number}): block_size is 0"
        ));
    }
    let total = info.total_blocks as u128 * info.block_size as u128 / sector_size;
    u64::try_from(total).map_err(|_| {
        format!(
            "get_storage_info (LUN {physical_partition_number}): total sectors {total} do not fit in u64"
        )
    })
}

/// Resuelve una expresión de sector, pidiendo el total de
/// sectores del LUN al equipo solo cuando hace falta (una vez
/// por LUN; `cache` guarda lo ya pedido). Las expresiones
/// literales no tocan al equipo.
fn resolve_sector_cached(
    firehose: &mut FirehoseSession,
    cache: &mut HashMap<u32, u64>,
    expr: &str,
    physical_partition_number: u32,
) -> Result<u64, String> {
    if expr.trim().starts_with("NUM_DISK_SECTORS") {
        let total = match cache.get(&physical_partition_number) {
            Some(total) => *total,
            None => {
                let total = num_disk_sectors(firehose, physical_partition_number)?;
                cache.insert(physical_partition_number, total);
                total
            }
        };
        resolve_sector(expr, total)
    } else {
        resolve_sector(expr, 0)
    }
}

/// Un nombre de imagen del set tiene que ser un nombre de
/// fichero simple: sin separadores ni `..` (el set lo elige
/// el usuario, pero un XML con `../` no debe salirse del
/// directorio del set).
fn check_image_filename(filename: &str) -> Result<(), String> {
    if filename.is_empty() || filename.contains('/') || filename.contains('\\') || filename == ".."
    {
        return Err(format!(
            "unsafe image filename in rawprogram set: {filename:?}"
        ));
    }
    Ok(())
}

struct PlannedProgram {
    entry: RawProgramEntry,
    start_sector: u64,
    path: PathBuf,
}

struct PlannedPatch {
    entry: RawPatchEntry,
    start_sector: u64,
}

/// Flashea un set completo: rawprogram1..=5.xml + patch0..=5.xml
/// de un directorio (los ficheros que falten se saltan: no todos
/// los modelos traen 4 y 5), en orden, y reinicia con
/// `power_reset()` al final. La sesión tiene que estar ya
/// arrancada y configurada (Sahara → programmer → start →
/// configure; ver el panel EDL).
///
/// - Entradas con `filename=""` se saltan.
/// - `size_in_KB` del XML no se usa para recortar: manda el
///   fichero entero (redondeado a sector, como
///   `program_inner()`); si el fichero supera
///   `num_partition_sectors`, error antes de escribir nada.
/// - `critical_confirmed` se exige en la llamada (doble
///   confirmación en la GUI antes de entrar aquí): todo lo que
///   escribe es crítico (xbl, tz, GPT).
/// - NO toca `rawprogram0.xml` ni `provision_samsung.xml`.
/// - El plan entero (parseo + tamaños) se valida antes de
///   escribir nada: un set a medias no deja el boot chain a
///   medias.
pub fn flash_rawprogram_set(
    firehose: &mut FirehoseSession,
    dir: &Path,
    critical_confirmed: bool,
) -> Result<(), String> {
    if !critical_confirmed {
        return Err(
            "flash_rawprogram_set needs explicit critical confirmation (double confirmation): it writes xbl/GPT with no backup"
                .to_string(),
        );
    }
    if firehose.sector_size == 0 {
        return Err("session sector_size is 0: start the Firehose session first".to_string());
    }
    let sector_size = firehose.sector_size;

    // Fase 1: parsear todo el set y validar imágenes sin
    // escribir nada.
    let mut programs: Vec<PlannedProgram> = Vec::new();
    let mut patches: Vec<PlannedPatch> = Vec::new();
    let mut sectors_cache: HashMap<u32, u64> = HashMap::new();
    let mut found_program_file = false;
    for n in 1..=5u32 {
        let path = dir.join(format!("rawprogram{n}.xml"));
        if !path.is_file() {
            continue;
        }
        found_program_file = true;
        let xml = fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        for entry in parse_rawprogram(&xml)? {
            if entry.filename.is_empty() {
                continue;
            }
            check_image_filename(&entry.filename)?;
            if entry.sector_size as usize != sector_size {
                return Err(format!(
                    "rawprogram{n}.xml entry {:?}: SECTOR_SIZE_IN_BYTES {} does not match session sector size {sector_size}",
                    entry.filename, entry.sector_size
                ));
            }
            let image_path = dir.join(&entry.filename);
            let len = fs::metadata(&image_path)
                .map_err(|error| format!("read {}: {error}", image_path.display()))?
                .len();
            let sectors = len.div_ceil(sector_size as u64);
            if sectors == 0 {
                return Err(format!(
                    "image {:?} is empty: nothing to program",
                    entry.filename
                ));
            }
            if sectors > entry.num_partition_sectors {
                return Err(format!(
                    "image {:?} ({} sectors) is larger than rawprogram entry {:?} ({} sectors)",
                    entry.filename, sectors, entry.label, entry.num_partition_sectors
                ));
            }
            let start = resolve_sector_cached(
                firehose,
                &mut sectors_cache,
                &entry.start_sector,
                entry.physical_partition_number,
            )?;
            programs.push(PlannedProgram {
                entry,
                start_sector: start,
                path: image_path,
            });
        }
    }
    if !found_program_file {
        return Err(format!("no rawprogram1..=5.xml found in {}", dir.display()));
    }
    for n in 0..=5u32 {
        let path = dir.join(format!("patch{n}.xml"));
        if !path.is_file() {
            continue;
        }
        let xml = fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        for entry in parse_patch(&xml)? {
            // Solo DISK (ver cabecera): las de fichero
            // duplican a sus gemelas DISK en forma relativa.
            if entry.filename != "DISK" {
                continue;
            }
            if entry.sector_size as usize != sector_size {
                return Err(format!(
                    "patch{n}.xml entry at sector {:?}: SECTOR_SIZE_IN_BYTES {} does not match session sector size {sector_size}",
                    entry.start_sector, entry.sector_size
                ));
            }
            let start = resolve_sector_cached(
                firehose,
                &mut sectors_cache,
                &entry.start_sector,
                entry.physical_partition_number,
            )?;
            patches.push(PlannedPatch {
                entry,
                start_sector: start,
            });
        }
    }
    if programs.is_empty() && patches.is_empty() {
        return Err("rawprogram set is empty: nothing to program or patch".to_string());
    }

    // Fase 2: programar y parchear en orden, y reiniciar.
    // flash_rawprogram_set ya exigió la confirmación arriba,
    // así que las primitivas reciben true.
    for plan in &programs {
        let data = fs::read(&plan.path)
            .map_err(|error| format!("read {}: {error}", plan.path.display()))?;
        firehose
            .program_raw_sectors(
                plan.entry.physical_partition_number,
                plan.start_sector,
                &plan.entry.filename,
                &data,
                true,
            )
            .map_err(|error| {
                format!(
                    "program {:?} at sector {}: {error}",
                    plan.entry.filename, plan.start_sector
                )
            })?;
    }
    for plan in &patches {
        firehose
            .patch_raw_sectors(
                plan.entry.physical_partition_number,
                plan.start_sector,
                plan.entry.byte_offset,
                plan.entry.size_in_bytes,
                &plan.entry.value,
                true,
            )
            .map_err(|error| {
                format!(
                    "patch at sector {} offset {}: {error}",
                    plan.start_sector, plan.entry.byte_offset
                )
            })?;
    }
    firehose
        .power_reset()
        .map_err(|error| format!("power reset after rawprogram set: {error}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::firehose::FirehoseSession;
    use super::super::transport::FakeEdlTransport;
    use super::*;
    use std::sync::{Arc, Mutex};

    /// rawprogram1.xml real de SAM-unbrick-debrick, A52 5G
    /// SM-A526U U10 (commit 8019c9e7, emergency_download/).
    /// 5 entradas incl. last_parti con filename vacío.
    const A52_RAWPROGRAM1_XML: &str = include_str!("rawprogram_a52_rawprogram1.xml");
    /// patch0.xml real del mismo set: 26 entradas, valores
    /// NUM_DISK_SECTORS… y CRC32(…).
    const A52_PATCH0_XML: &str = include_str!("rawprogram_a52_patch0.xml");

    fn ack_packet() -> Vec<u8> {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><response value=\"ACK\" /></data>"
            .to_vec()
    }

    /// Respuesta de <getstorageinfo> con total_blocks y
    /// block_size dados (el JSON va en una línea <log> con
    /// las comillas escapadas como &quot;).
    fn storage_info_packet(total_blocks: u64, block_size: u64) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><log value=\"{{&quot;storage_info&quot;:{{&quot;total_blocks&quot;:{total_blocks},&quot;block_size&quot;:{block_size}}}}}\" /><response value=\"ACK\" /></data>"
        )
        .into_bytes()
    }

    #[test]
    fn parse_rawprogram_a52_real_file() {
        let entries = parse_rawprogram(A52_RAWPROGRAM1_XML).expect("parse A52 rawprogram1");
        assert_eq!(entries.len(), 5, "{entries:?}");
        let xbl = &entries[0];
        assert_eq!(xbl.filename, "xbl.elf");
        assert_eq!(xbl.label, "xbl");
        assert_eq!(xbl.start_sector, "6");
        assert_eq!(xbl.num_partition_sectors, 1024);
        assert_eq!(xbl.physical_partition_number, 1);
        assert_eq!(xbl.sector_size, 4096);
        let xbl_config = &entries[1];
        assert_eq!(xbl_config.filename, "xbl_config.elf");
        assert_eq!(xbl_config.start_sector, "1030");
        assert_eq!(xbl_config.num_partition_sectors, 64);
        // Marcador last_parti: filename vacío, se conserva.
        let last = &entries[2];
        assert_eq!(last.filename, "");
        assert_eq!(last.label, "last_parti");
        assert_eq!(last.start_sector, "1094");
        assert_eq!(last.num_partition_sectors, 0);
        let gpt_main = &entries[3];
        assert_eq!(gpt_main.filename, "gpt_main1.bin");
        assert_eq!(gpt_main.label, "PrimaryGPT");
        assert_eq!(gpt_main.start_sector, "0");
        assert_eq!(gpt_main.num_partition_sectors, 6);
        let gpt_backup = &entries[4];
        assert_eq!(gpt_backup.filename, "gpt_backup1.bin");
        assert_eq!(gpt_backup.label, "BackupGPT");
        assert_eq!(gpt_backup.start_sector, "NUM_DISK_SECTORS-5.");
        assert_eq!(gpt_backup.num_partition_sectors, 5);
    }

    #[test]
    fn parse_patch_a52_real_file() {
        let entries = parse_patch(A52_PATCH0_XML).expect("parse A52 patch0");
        assert_eq!(entries.len(), 26, "{entries:?}");
        let first = &entries[0];
        assert_eq!(first.filename, "gpt_main0.bin");
        assert_eq!(first.byte_offset, 2472);
        assert_eq!(first.size_in_bytes, 8);
        assert_eq!(first.start_sector, "2");
        assert_eq!(first.physical_partition_number, 0);
        assert_eq!(first.value, "NUM_DISK_SECTORS-6.");
        assert_eq!(first.sector_size, 4096);
        // 13 entradas DISK y 13 con nombre de fichero.
        let disk = entries.iter().filter(|e| e.filename == "DISK").count();
        assert_eq!(disk, 13, "{entries:?}");
        let values: Vec<&str> = entries.iter().map(|e| e.value.as_str()).collect();
        for want in [
            "NUM_DISK_SECTORS-6.",
            "NUM_DISK_SECTORS-1.",
            "NUM_DISK_SECTORS-5.",
            "CRC32(2,4096)",
            "CRC32(0,4096)",
            "CRC32(NUM_DISK_SECTORS-5.,4096)",
            "CRC32(1,92)",
            "CRC32(4,92)",
            "CRC32(NUM_DISK_SECTORS-1.,92)",
            "0",
        ] {
            assert!(values.contains(&want), "value {want} missing in {values:?}");
        }
    }

    #[test]
    fn resolve_sector_cases() {
        assert_eq!(resolve_sector("6", 100_000).unwrap(), 6);
        assert_eq!(resolve_sector("0", 100_000).unwrap(), 0);
        assert_eq!(
            resolve_sector("NUM_DISK_SECTORS", 100_000).unwrap(),
            100_000
        );
        assert_eq!(
            resolve_sector("NUM_DISK_SECTORS.", 100_000).unwrap(),
            100_000
        );
        assert_eq!(
            resolve_sector("NUM_DISK_SECTORS-5.", 100_000).unwrap(),
            99_995
        );
        assert_eq!(
            resolve_sector("NUM_DISK_SECTORS-1", 100_000).unwrap(),
            99_999
        );
        assert_eq!(
            resolve_sector("  NUM_DISK_SECTORS-5.  ", 100_000).unwrap(),
            99_995
        );
        assert!(resolve_sector("NUM_DISK_SECTORS-100001.", 100_000).is_err());
        assert!(resolve_sector("CRC32(2,4096)", 100_000).is_err());
        assert!(resolve_sector("", 100_000).is_err());
        assert!(resolve_sector("6.", 100_000).is_err());
        assert!(resolve_sector("NUM_DISK_SECTORS+5", 100_000).is_err());
    }

    #[test]
    fn parse_rejects_missing_attribute() {
        let xml = r#"<?xml version="1.0" ?><data><program SECTOR_SIZE_IN_BYTES="4096" filename="xbl.elf" label="xbl" num_partition_sectors="1024" physical_partition_number="1" start_sector="6" /></data>"#;
        assert!(parse_rawprogram(xml).is_ok());
        let no_label = r#"<?xml version="1.0" ?><data><program SECTOR_SIZE_IN_BYTES="4096" filename="xbl.elf" num_partition_sectors="1024" physical_partition_number="1" start_sector="6" /></data>"#;
        assert!(parse_rawprogram(no_label).is_err());
        let bad_number = r#"<?xml version="1.0" ?><data><program SECTOR_SIZE_IN_BYTES="4096" filename="xbl.elf" label="xbl" num_partition_sectors="muchos" physical_partition_number="1" start_sector="6" /></data>"#;
        assert!(parse_rawprogram(bad_number).is_err());
        let no_patch_value = r#"<?xml version="1.0" ?><patches><patch SECTOR_SIZE_IN_BYTES="4096" byte_offset="16" filename="DISK" physical_partition_number="0" size_in_bytes="4" start_sector="1" /></patches>"#;
        assert!(parse_patch(no_patch_value).is_err());
    }

    #[test]
    fn parse_is_attribute_order_independent() {
        // Mismos atributos en otro orden y con un comentario
        // entre medias: el parseo busca por nombre, no por
        // posición.
        let xml = r#"<?xml version="1.0" ?><data><!-- nota --><program start_sector="6" physical_partition_number="1" num_partition_sectors="1024" label="xbl" filename="xbl.elf" SECTOR_SIZE_IN_BYTES="4096" /></data>"#;
        let entries = parse_rawprogram(xml).expect("reordered attrs");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].filename, "xbl.elf");
        assert_eq!(entries[0].start_sector, "6");
    }

    #[test]
    fn parse_without_entries_is_empty() {
        assert!(parse_rawprogram("<?xml version=\"1.0\" ?><data></data>").is_ok());
        assert!(parse_rawprogram("<?xml version=\"1.0\" ?><data></data>")
            .unwrap()
            .is_empty());
        assert!(parse_patch("<?xml version=\"1.0\" ?><patches></patches>")
            .unwrap()
            .is_empty());
    }

    /// Directorio temporal propio para el test de flasheo.
    fn temp_set_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aleja-rawprogram-test-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp set dir");
        dir
    }

    #[test]
    fn flash_rawprogram_set_a52_with_fake_transport() {
        // Set mínimo del A52: rawprogram1.xml + patch0.xml
        // reales y las 4 imágenes con su tamaño exacto (en
        // sectores de 4096). Sin hardware: el transporte falso
        // sirve ACKs en orden y guarda lo escrito.
        let dir = temp_set_dir("a52");
        fs::write(dir.join("rawprogram1.xml"), A52_RAWPROGRAM1_XML).unwrap();
        fs::write(dir.join("patch0.xml"), A52_PATCH0_XML).unwrap();
        fs::write(dir.join("xbl.elf"), vec![0xAAu8; 1024 * 4096]).unwrap();
        fs::write(dir.join("xbl_config.elf"), vec![0xBBu8; 64 * 4096]).unwrap();
        fs::write(dir.join("gpt_main1.bin"), vec![0xCCu8; 6 * 4096]).unwrap();
        fs::write(dir.join("gpt_backup1.bin"), vec![0xDDu8; 5 * 4096]).unwrap();

        // Paquetes en orden: getstorageinfo LUN 1 (backup GPT),
        // getstorageinfo LUN 0 (parches), y después un ACK por
        // cada <program> (setup + final) y cada <patch>, más
        // el ACK del power reset final.
        let mut packets = vec![
            storage_info_packet(100_000, 4096),
            storage_info_packet(100_000, 4096),
        ];
        for _ in 0..4 {
            packets.push(ack_packet());
            packets.push(ack_packet());
        }
        for _ in 0..13 {
            packets.push(ack_packet());
        }
        packets.push(ack_packet());
        let fake = FakeEdlTransport::new(packets, vec![]);
        let written = fake.written_handle();
        let mut session = FirehoseSession::from_transport(Box::new(fake));
        session.sector_size = 4096;
        flash_rawprogram_set(&mut session, &dir, true).expect("flash A52 set");
        let text = String::from_utf8_lossy(&written.lock().expect("written")).into_owned();
        // Los 4 <program> en sectores absolutos, sin GPT.
        assert!(text.contains("filename=\"xbl.elf\""), "{text}");
        assert!(text.contains("start_sector=\"6\""), "{text}");
        assert!(text.contains("start_sector=\"99995\""), "{text}");
        assert_eq!(text.matches("<program ").count(), 4, "{text}");
        // Los 13 parches DISK, con los valores tal cual
        // (NUM_DISK_SECTORS y CRC32 los evalúa el programmer).
        assert_eq!(text.matches("<patch ").count(), 13, "{text}");
        assert!(text.contains("filename=\"DISK\""), "{text}");
        assert!(text.contains("value=\"NUM_DISK_SECTORS-6.\""), "{text}");
        assert!(text.contains("value=\"CRC32(2,4096)\""), "{text}");
        assert!(text.contains("start_sector=\"99999\""), "{text}");
        // Sin parches con nombre de fichero: no se envían.
        assert!(!text.contains("gpt_main0.bin"), "{text}");
        assert!(!text.contains("gpt_backup0.bin"), "{text}");
        // Reset final.
        assert!(text.contains("<power value=\"reset\""), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flash_rawprogram_set_needs_confirmation_and_files() {
        let dir = temp_set_dir("empty");
        let fake = FakeEdlTransport::new(vec![], vec![]);
        let mut session = FirehoseSession::from_transport(Box::new(fake));
        session.sector_size = 4096;
        // Sin confirmación, aunque no haya set.
        assert!(flash_rawprogram_set(&mut session, &dir, false).is_err());
        // Con confirmación pero sin rawprogram1..=5.xml.
        assert!(flash_rawprogram_set(&mut session, &dir, true).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flash_rawprogram_set_rejects_oversized_image() {
        // xbl.elf de 1025 sectores no cabe en 1024: error
        // antes de escribir nada (el transporte no recibe
        // ningún <program>).
        let dir = temp_set_dir("oversized");
        fs::write(dir.join("rawprogram1.xml"), A52_RAWPROGRAM1_XML).unwrap();
        fs::write(dir.join("xbl.elf"), vec![0u8; 1025 * 4096]).unwrap();
        fs::write(dir.join("xbl_config.elf"), vec![0u8; 64 * 4096]).unwrap();
        fs::write(dir.join("gpt_main1.bin"), vec![0u8; 6 * 4096]).unwrap();
        fs::write(dir.join("gpt_backup1.bin"), vec![0u8; 5 * 4096]).unwrap();
        let fake = FakeEdlTransport::new(vec![], vec![]);
        let written = fake.written_handle();
        let mut session = FirehoseSession::from_transport(Box::new(fake));
        session.sector_size = 4096;
        let error = flash_rawprogram_set(&mut session, &dir, true)
            .err()
            .expect("oversized must fail");
        assert!(error.contains("larger than"), "{error}");
        let text = String::from_utf8_lossy(&written.lock().expect("written")).into_owned();
        assert!(!text.contains("<program "), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }
}
