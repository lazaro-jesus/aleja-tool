use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::samsung::odin::{is_userdata_partition, parse_pit, PitData, PitEntry};
use super::inspect::{firmware_kind_of, FirmwareFileKind};
use super::md5::firmware_tar_effective_len;
use super::plan::{
    FlashSelection, MappedEntry, MappedPlan, MappingPit, PlannedEntry, SkippedEntry,
};
use super::slots::FirmwareSlot;

/// Resuelve el PIT de mapeo para los ficheros dados (host-only,
/// sin USB): si el borrado está encendido y algún tar trae un
/// .pit, se lee y se valida (parse_pit) y ese es el PIT con el
/// que se mapea el plan y el que se envía por 0x65 (como
/// samloader-rs). Si el .pit no se puede parsear, Err ANTES de
/// escribir nada: un PIT corrupto no se flashea ni se usa para
/// mapear. Sin repartition o sin .pit, se mapea con el PIT del equipo
/// y no se envía ningún PIT.
pub fn resolve_mapping_pit(
    device_pit: &PitData,
    plans: &[(FirmwareSlot, String, Vec<PlannedEntry>)],
    repartition: bool,
) -> Result<MappingPit, String> {
    if !repartition {
        return Ok(MappingPit {
            pit: device_pit.clone(),
            pit_bytes: None,
            pit_source: None,
        });
    }
    for (slot, file, plan) in plans {
        for planned in plan {
            if !planned.is_pit {
                continue;
            }
            let bytes = read_firmware_entry_bytes(Path::new(file), &planned.entry_name)?;
            let pit = parse_pit(&bytes).map_err(|error| {
                format!(
                    "PIT {} in {} is invalid: {error} (refusing to repartition with it)",
                    planned.entry_name, file
                )
            })?;
            return Ok(MappingPit {
                pit,
                pit_bytes: Some(bytes),
                pit_source: Some(format!("[{}] {}", slot.label(), planned.entry_name)),
            });
        }
    }
    Ok(MappingPit {
        pit: device_pit.clone(),
        pit_bytes: None,
        pit_source: None,
    })
}

/// Lee los bytes de una entrada de un fichero de firmware
/// (host-only): del tar por nombre de entrada, o el fichero
/// entero si es una imagen suelta (o un .pit suelto).
pub fn read_firmware_entry_bytes(
    path: &Path,
    entry_name: &str,
) -> Result<Vec<u8>, String> {
    match firmware_kind_of(path) {
        FirmwareFileKind::Tar => {
            let effective = firmware_tar_effective_len(path)
                .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
            let file = File::open(path)
                .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
            let mut archive = tar::Archive::new(file.take(effective));
            let entries = archive
                .entries()
                .map_err(|error| format!("cannot read tar {}: {error}", path.display()))?;
            for entry in entries {
                let mut entry = entry.map_err(|error| {
                    format!("cannot read tar entry in {}: {error}", path.display())
                })?;
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let entry_path = entry.path().map_err(|error| {
                    format!("cannot read tar entry name in {}: {error}", path.display())
                })?;
                let Some(file_name) = entry_path.file_name() else {
                    continue;
                };
                if file_name.to_string_lossy() != entry_name {
                    continue;
                }
                let mut data = Vec::new();
                entry.read_to_end(&mut data).map_err(|error| {
                    format!("cannot read tar entry {entry_name} in {}: {error}", path.display())
                })?;
                return Ok(data);
            }
            Err(format!("entry {entry_name} not found in {}", path.display()))
        }
        FirmwareFileKind::SingleImage => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name != entry_name {
                return Err(format!(
                    "entry {entry_name} not found in {}",
                    path.display()
                ));
            }
            std::fs::read(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))
        }
    }
}

/// Nombre base para el mapeo al PIT: solo el nombre del fichero
/// (sin directorios), sin .img.lz4 / .img / .lz4 / .bin / .pit y
/// en minúsculas. "boot.img.lz4" -> "boot"; "sboot.bin" -> "sboot".
pub fn partition_base_from_entry_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    let lower = base.to_lowercase();
    for suffix in [".img.lz4", ".img", ".lz4", ".bin", ".pit"] {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    lower
}

/// Busca la entrada del PIT para un nombre base: compara con el
/// nombre de la partición y con flash_filename / fota_filename
/// normalizados igual (sin distinguir mayúsculas). El PIT trae
/// los nombres en mayúsculas o minúsculas según el equipo.
pub fn find_pit_entry_for<'a>(pit: &'a PitData, base: &str) -> Option<&'a PitEntry> {
    let base = base.to_lowercase();
    pit.entries.iter().find(|entry| {
        partition_base_from_entry_name(&entry.name) == base
            || (!entry.flash_filename.is_empty()
                && partition_base_from_entry_name(&entry.flash_filename) == base)
            || (!entry.fota_filename.is_empty()
                && partition_base_from_entry_name(&entry.fota_filename) == base)
    })
}

/// Mapea un plan al PIT, aplicando la política de borrado y
/// repartición:
/// - Las entradas .pit van a `pit` (la primera) solo con
///   repartition encendido; con repartition apagado se omiten
///   ("omitido: repartition desactivado") y se flashea con la
///   tabla PIT actual del teléfono (como HOME_CSC).
/// - La imagen userdata se mapea solo con el borrado encendido;
///   con el borrado apagado se omite igual.
/// - Las entradas vacías o sin partición en el PIT se saltan
///   con su motivo, haya borrado o no.
/// Mapea un plan inspeccionado a las particiones del PIT: cada
/// entrada va a su partición por nombre, y lo que no tiene
/// partición (o lo que la política excluye) va a skipped con su
/// motivo. La selección del usuario se aplica aquí mismo, como
/// un filtro más: una entrada desmarcada cae en skipped con
/// "deselected by user" y no se flashea en ningún camino (ni en
/// el plan que se muestra ni en flash_one_firmware_file, que
/// vuelve a mapear). El .pit nunca pasa por la selección: lo
/// controla la casilla de repartition (ver resolve_mapping_pit).
pub fn map_plan_to_pit(
    pit: &PitData,
    plan: &[PlannedEntry],
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
) -> MappedPlan {
    let mut mapped = MappedPlan::default();
    for planned in plan {
        if planned.is_pit {
            if repartition {
                if mapped.pit.is_none() {
                    mapped.pit = Some(planned.clone());
                } else {
                    mapped.skipped.push(SkippedEntry {
                        planned: planned.clone(),
                        reason: "additional PIT file (only the first is used)".to_string(),
                    });
                }
            } else {
                mapped.skipped.push(SkippedEntry {
                    planned: planned.clone(),
                    reason: "omitido: repartition desactivado (la repartición con el .pit borra los datos)"
                        .to_string(),
                });
            }
            continue;
        }
        // Desmarcada por el usuario: no se flashea, y queda en
        // skipped para que el plan y el informe lo digan tal cual.
        if !selection.is_selected(planned) {
            mapped.skipped.push(SkippedEntry {
                planned: planned.clone(),
                reason: "deselected by user (not flashed)".to_string(),
            });
            continue;
        }
        if planned.size_bytes == 0 {
            mapped.skipped.push(SkippedEntry {
                planned: planned.clone(),
                reason: "empty file (0 bytes)".to_string(),
            });
            continue;
        }
        match find_pit_entry_for(pit, &planned.partition_base) {
            Some(entry) => {
                if !erase && is_userdata_partition(entry) {
                    mapped.skipped.push(SkippedEntry {
                        planned: planned.clone(),
                        reason: "omitido: borrado desactivado (la imagen USERDATA borra los datos del usuario)"
                            .to_string(),
                    });
                } else {
                    mapped.partitions.push(MappedEntry {
                        planned: planned.clone(),
                        pit_entry: entry.clone(),
                        pit_name: entry.name.clone(),
                    });
                }
            }
            None => mapped.skipped.push(SkippedEntry {
                planned: planned.clone(),
                reason: format!("no partition '{}' in the PIT", planned.partition_base),
            }),
        }
    }
    mapped
}
