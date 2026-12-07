use std::fs::File;
use std::io::Read;
use std::path::Path;

use super::inspect::{firmware_kind_of, FirmwareFileKind};
use super::md5::firmware_tar_effective_len;
use super::plan::{
    FlashSelection, MappedEntry, MappedPlan, MappingPit, PlannedEntry, SkippedEntry,
};
use super::slots::FirmwareSlot;
use crate::samsung::odin::{
    is_userdata_partition, parse_pit, PitData, PitEntry, PIT_DEVICE_TYPE_MMC, PIT_DEVICE_TYPE_UFS,
    PIT_MMC_BLOCK_SIZE_BYTES, PIT_UFS_BLOCK_SIZE_BYTES,
};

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

/// Tamaño en bytes de una entrada PIT (block_count × tamaño
/// de bloque según device_type: MMC 512 B, UFS 4096 B). None
/// si el device_type no es MMC ni UFS o el producto desborda
/// u64. Es la misma cuenta que `partition_capacity` en
/// odin/mod.rs (allí privada y con Result); aquí basta None,
/// porque la comparación usa los bloques cuando los bytes no
/// se pueden inferir. OJO: el campo PIT `block_size` NO es el
/// tamaño de bloque: es el bloque inicial de la partición.
fn pit_entry_bytes(entry: &PitEntry) -> Option<u64> {
    let block_size_bytes = match entry.device_type {
        PIT_DEVICE_TYPE_MMC => PIT_MMC_BLOCK_SIZE_BYTES,
        PIT_DEVICE_TYPE_UFS => PIT_UFS_BLOCK_SIZE_BYTES,
        _ => return None,
    };
    (entry.block_count as u64).checked_mul(block_size_bytes)
}

/// Un cambio en una partición que existe en los dos PIT
/// (mismo nombre, distinto tamaño, id, tipo de dispositivo
/// o bloque inicial).
#[derive(Debug, Clone)]
pub struct PitPartitionChange {
    /// Nombre tal cual lo trae el PIT del teléfono.
    pub name: String,
    pub device_partition_id: u32,
    pub csc_partition_id: u32,
    pub device_blocks: u32,
    pub csc_blocks: u32,
    /// Tamaño en bytes según pit_entry_bytes; None si no se
    /// puede inferir (ver pit_entry_bytes).
    pub device_bytes: Option<u64>,
    pub csc_bytes: Option<u64>,
    /// True si cambió el device_type (MMC/UFS): cambio de
    /// medio aunque los bloques coincidan.
    pub device_type_changed: bool,
    /// Bloque inicial de la partición en cada PIT (el campo
    /// PIT `block_size` NO es un tamaño: es el bloque inicial,
    /// ver pit.rs). Si cambia, la partición se REUBICA aunque
    /// conserve el tamaño: el cambio se muestra en
    /// describe_pit_change y cae en `changed` (aviso +
    /// confirmación de resize, no aborto).
    pub device_start_block: u32,
    pub csc_start_block: u32,
}

/// Diferencia entre el .pit del CSC y el PIT del teléfono.
/// Campos del PIT que se comparan: nombre (sin distinguir
/// mayúsculas: el PIT trae "BOOT" o "boot" según el equipo),
/// partition_id, block_count (tamaño, en bloques y en bytes),
/// block_size (bloque inicial) y device_type. flash_filename / fota_filename NO se
/// comparan: son el nombre del fichero a flashear, no la
/// identidad de la partición (el mapeo ya los usa como alias
/// del nombre en find_pit_entry_for).
#[derive(Debug, Clone, Default)]
pub struct PitDiff {
    /// Particiones en ambos PIT que cambiaron de tamaño, de
    /// id, de device_type o de bloque inicial.
    pub changed: Vec<PitPartitionChange>,
    /// Particiones del teléfono que NO existen en el .pit del
    /// CSC: la repartición las sacaría de la tabla.
    pub missing_from_csc: Vec<String>,
    /// Particiones del .pit del CSC que NO existen en el PIT
    /// del teléfono.
    pub new_in_csc: Vec<String>,
    /// Particiones iguales en nombre, id, bloques y tipo.
    pub unchanged: Vec<String>,
}

impl PitDiff {
    /// True si los dos PIT coinciden en todo lo comparado.
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.missing_from_csc.is_empty() && self.new_in_csc.is_empty()
    }

    /// Criterio de aborto (¿el .pit del CSC parece de OTRO
    /// modelo?). Una repartición legítima con el CSC del
    /// MISMO modelo cambia tamaños — eso es lo normal al
    /// re-flashear y NO aborta. Lo que delata otro modelo es
    /// el conjunto de nombres:
    /// - Cualquier partición del teléfono que desaparece del
    ///   .pit del CSC aborta: la repartición la sacaría de la
    ///   tabla y el plan mapeado contra ese PIT ni siquiera
    ///   vería su imagen. Un PIT del mismo modelo trae las
    ///   mismas particiones en todas sus revisiones de
    ///   firmware; solo se mueven los tamaños o las posiciones
    ///   (bloques iniciales).
    /// - Si más de la mitad de las entradas del .pit del CSC
    ///   son nombres que el teléfono no conoce, aborta
    ///   también: la tabla parece de otro modelo aunque por
    ///   casualidad contenga los nombres del teléfono. Una o
    ///   dos particiones nuevas en minoría (una revisión de
    ///   firmware que añade una partición al mismo modelo)
    ///   son solo aviso, no aborto.
    /// El LOKE ya rechaza algunos PIT ajenos ("SECURE CHECK
    /// FAIL : PIT", caso A115F), pero eso es defensa del
    /// bootloader, no nuestra: si lo acepta, reformatea y
    /// borra todo sin vuelta. Esta comparación es la defensa
    /// en el host, ANTES de enviar nada por 0x65.
    pub fn wrong_model_reason(&self) -> Option<String> {
        if !self.missing_from_csc.is_empty() {
            return Some(format!(
                "the CSC .pit drops {} partition(s) the phone has ({}): repartition would remove them from the table",
                self.missing_from_csc.len(),
                join_limited(&self.missing_from_csc)
            ));
        }
        let csc_total = self.new_in_csc.len() + self.changed.len() + self.unchanged.len();
        if csc_total > 0 && self.new_in_csc.len() * 2 > csc_total {
            return Some(format!(
                "more than half of the CSC .pit entries ({} of {}) are partitions this phone does not have ({}): it looks like another model's PIT",
                self.new_in_csc.len(),
                csc_total,
                join_limited(&self.new_in_csc)
            ));
        }
        None
    }

    /// Resumen legible para el log, ANTES de enviar nada por
    /// 0x65: una línea si no hay diferencias, o el diff
    /// completo (qué cambia de tamaño, qué desaparece, qué
    /// aparece nuevo) con el veredicto (aborto o solo aviso).
    /// Las listas se capan a 20 nombres con "… and N more"
    /// para que un PIT grande no inunde el log.
    pub fn describe(&self) -> String {
        let device_total = self.missing_from_csc.len() + self.changed.len() + self.unchanged.len();
        let csc_total = self.new_in_csc.len() + self.changed.len() + self.unchanged.len();
        if self.is_empty() {
            return format!(
                "PIT check: the CSC .pit matches the phone's PIT ({device_total} partitions, no differences)."
            );
        }
        let mut out = format!(
            "PIT check: the CSC .pit differs from the phone's PIT (phone: {device_total} partitions, CSC: {csc_total}):"
        );
        if !self.missing_from_csc.is_empty() {
            out.push_str(&format!(
                "\n  partitions the phone has but the CSC .pit drops ({}): {}",
                self.missing_from_csc.len(),
                join_limited(&self.missing_from_csc)
            ));
        }
        if !self.new_in_csc.is_empty() {
            out.push_str(&format!(
                "\n  partitions only in the CSC .pit ({}): {}",
                self.new_in_csc.len(),
                join_limited(&self.new_in_csc)
            ));
        }
        for change in &self.changed {
            out.push_str(&format!("\n  {}", describe_pit_change(change)));
        }
        out.push_str(&format!(
            "\n  unchanged: {} partition(s).",
            self.unchanged.len()
        ));
        match self.wrong_model_reason() {
            Some(reason) => out.push_str(&format!("\n  Verdict: ABORT — {reason}.")),
            None if self.new_in_csc.is_empty() => out.push_str(
                "\n  Verdict: same partition set, only sizes/ids/start blocks changed — warn only, see above.",
            ),
            None => out.push_str(
                "\n  Verdict: same partition set plus a few new partitions — warn only, see above.",
            ),
        }
        out
    }
}

/// Nombres unidos por ", ", capados a 20 con "… and N more".
fn join_limited(names: &[String]) -> String {
    const PIT_DIFF_LIST_LIMIT: usize = 20;
    let mut out = names
        .iter()
        .take(PIT_DIFF_LIST_LIMIT)
        .cloned()
        .collect::<Vec<String>>()
        .join(", ");
    if names.len() > PIT_DIFF_LIST_LIMIT {
        out.push_str(&format!(
            " … and {} more",
            names.len() - PIT_DIFF_LIST_LIMIT
        ));
    }
    out
}

/// Una línea de cambio de tamaño/id/tipo/bloque inicial:
/// "BOOT: 200 blocks (102400 bytes) -> 300 blocks (153600
/// bytes)"; con id, device_type o bloque inicial si
/// cambiaron, y sin bytes si no se pudieron inferir. Una
/// partición solo reubicada (mismo tamaño, distinto bloque
/// inicial) se ve como "200 blocks -> 200 blocks (...)
/// (start block 100 -> 500)": sin el bloque inicial, el
/// cambio sería invisible en el log.
fn describe_pit_change(change: &PitPartitionChange) -> String {
    let mut out = format!("{}: ", change.name);
    if change.device_partition_id != change.csc_partition_id {
        out.push_str(&format!(
            "id {} -> {}, ",
            change.device_partition_id, change.csc_partition_id
        ));
    }
    out.push_str(&format!(
        "{} blocks -> {} blocks",
        change.device_blocks, change.csc_blocks
    ));
    match (change.device_bytes, change.csc_bytes) {
        (Some(device), Some(csc)) => {
            out.push_str(&format!(" ({device} -> {csc} bytes)"));
        }
        _ => out.push_str(" (size in bytes unknown: device_type is neither MMC nor UFS)"),
    }
    if change.device_start_block != change.csc_start_block {
        out.push_str(&format!(
            " (start block {} -> {})",
            change.device_start_block, change.csc_start_block
        ));
    }
    if change.device_type_changed {
        out.push_str(" (device_type changed)");
    }
    out
}

/// Compara el .pit del CSC con el PIT del teléfono (puro,
/// sin USB): nombres/ids/tamaños/bloques iniciales. Los nombres se comparan
/// sin distinguir mayúsculas; si un PIT trae el mismo nombre
/// dos veces con distinta mayúscula, gana la primera
/// entrada (parse_pit no lo prohíbe, pero un PIT real no lo
/// trae). Un PIT vacío en un lado no es "sin diff": todas
/// sus particiones caen en missing_from_csc o new_in_csc y
/// el veredicto es aborto (ver wrong_model_reason). Un .pit
/// corrupto nunca llega aquí: resolve_mapping_pit lo rechaza
/// antes con parse_pit.
pub fn compare_pit_with_device(csc_pit: &PitData, device_pit: &PitData) -> PitDiff {
    let mut diff = PitDiff::default();
    // Nombre en minúsculas -> entrada del teléfono.
    let mut device_by_name: Vec<(String, &PitEntry)> = Vec::with_capacity(device_pit.entries.len());
    for entry in &device_pit.entries {
        let lower = entry.name.to_lowercase();
        if !device_by_name.iter().any(|(name, _)| *name == lower) {
            device_by_name.push((lower, entry));
        }
    }
    let mut matched_device_names: Vec<String> = Vec::with_capacity(csc_pit.entries.len());
    for csc_entry in &csc_pit.entries {
        let lower = csc_entry.name.to_lowercase();
        match device_by_name
            .iter()
            .find(|(name, _)| *name == lower)
            .map(|(_, entry)| entry)
        {
            Some(device_entry) => {
                matched_device_names.push(lower);
                let device_type_changed = device_entry.device_type != csc_entry.device_type;
                if device_entry.partition_id != csc_entry.partition_id
                    || device_entry.block_count != csc_entry.block_count
                    || device_entry.block_size != csc_entry.block_size
                    || device_type_changed
                {
                    diff.changed.push(PitPartitionChange {
                        name: device_entry.name.clone(),
                        device_partition_id: device_entry.partition_id,
                        csc_partition_id: csc_entry.partition_id,
                        device_blocks: device_entry.block_count,
                        csc_blocks: csc_entry.block_count,
                        device_bytes: pit_entry_bytes(device_entry),
                        csc_bytes: pit_entry_bytes(csc_entry),
                        device_type_changed,
                        device_start_block: device_entry.block_size,
                        csc_start_block: csc_entry.block_size,
                    });
                } else {
                    diff.unchanged.push(device_entry.name.clone());
                }
            }
            None => diff.new_in_csc.push(csc_entry.name.clone()),
        }
    }
    for entry in &device_pit.entries {
        if !matched_device_names.contains(&entry.name.to_lowercase()) {
            diff.missing_from_csc.push(entry.name.clone());
        }
    }
    diff
}

/// Lee los bytes de una entrada de un fichero de firmware
/// (host-only): del tar por nombre de entrada, o el fichero
/// entero si es una imagen suelta (o un .pit suelto). Del tar
/// se lee con `entries_with_seek()`: si el .pit no es la
/// primera entrada del CSC, las anteriores se SALTAN con seek
/// en vez de leerse y descartarse (revisión profunda, ítem 6).
pub fn read_firmware_entry_bytes(path: &Path, entry_name: &str) -> Result<Vec<u8>, String> {
    match firmware_kind_of(path) {
        FirmwareFileKind::Tar => {
            let effective = firmware_tar_effective_len(path)
                .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
            let file = File::open(path)
                .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
            let mut archive = tar::Archive::new(file.take(effective));
            let entries = archive
                .entries_with_seek()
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
                    format!(
                        "cannot read tar entry {entry_name} in {}: {error}",
                        path.display()
                    )
                })?;
                return Ok(data);
            }
            Err(format!(
                "entry {entry_name} not found in {}",
                path.display()
            ))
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
            std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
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
                        unknown_partition: false,
                    });
                }
            } else {
                mapped.skipped.push(SkippedEntry {
                    planned: planned.clone(),
                    reason: "omitido: repartition desactivado (la repartición con el .pit borra los datos)"
                        .to_string(),
                    unknown_partition: false,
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
                unknown_partition: false,
            });
            continue;
        }
        if planned.size_bytes == 0 {
            mapped.skipped.push(SkippedEntry {
                planned: planned.clone(),
                reason: "empty file (0 bytes)".to_string(),
                unknown_partition: false,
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
                        unknown_partition: false,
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
                unknown_partition: true,
            }),
        }
    }
    mapped
}
