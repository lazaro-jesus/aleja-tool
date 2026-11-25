use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::samsung::odin::{is_userdata_partition, OdinSession, PitData};
use super::inspect::{
    firmware_kind_of, inspect_firmware_file, planned_session_total_bytes, FirmwareFileKind,
};
use super::mapping::map_plan_to_pit;
use super::md5::firmware_tar_effective_len;
use super::plan::{FirmwareFlashReport, FlashSelection, FlashedEntry, MappedEntry, MappingPit};
use super::slots::FirmwareSlot;

/// Flashea los ficheros de firmware dados en una sola sesión Odin
/// ya abierta: si el plan trae un .pit (repartition encendido), se
/// envía PRIMERO por 0x65 (repartición, como samloader-rs) y
/// luego se flashean las particiones en orden de slot (BL, AP,
/// CP, CSC, USERDATA) y, dentro de cada tar, en el orden del
/// fichero. Con el borrado encendido y sin fallos, al final se
/// ejecuta el NandErase garantizado (erase_userdata(), 0x64/0x07)
/// antes de devolver el control. `log` recibe una línea por
/// evento. Se detiene en el primer fallo (tras un fallo no se
/// borra nada). En dry-run solo valida y anota el plan, sin
/// escribir nada (lo hacen los métodos de OdinSession).
pub fn flash_firmware_slots(
    session: &mut OdinSession,
    mapping: &MappingPit,
    slots: &[(FirmwareSlot, PathBuf)],
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
    log: &mut dyn FnMut(&str),
) -> FirmwareFlashReport {
    let mut report = FirmwareFlashReport::default();
    // El PIT va primero: el bootloader aplica la tabla nueva
    // antes de que se escriba ninguna partición.
    if let Some(bytes) = &mapping.pit_bytes {
        let source = mapping
            .pit_source
            .clone()
            .unwrap_or_else(|| "PIT".to_string());
        log(&format!(
            "  REPARTITION: flashing PIT {source} ({} bytes) — the bootloader applies the new partition table and reformats (wipes all data).",
            bytes.len()
        ));
        match session.send_pit(bytes) {
            Ok(()) => {
                log("  PIT sent.");
                report.pit_flashed = Some(source);
            }
            Err(error) => {
                report.failed = Some(format!("sending PIT {source} failed: {error}"));
                return report;
            }
        }
    }
    // Total de la sesión, UNA sola vez (0x64/0x02): el teléfono
    // muestra su barra con el total de TODAS las particiones
    // (descomprimido), no por partición — antes se re-anunciaba
    // en cada partición y la barra del teléfono no reflejaba el
    // flasheo completo (log 2026-11-23 20:40 EST). Si el total
    // no se puede calcular (algún .lz4 sin content size, o
    // error leyendo un fichero), se sigue con el anuncio por
    // partición de siempre: el pre-pase nunca bloquea el flasheo.
    match planned_session_total_bytes(slots, &mapping.pit, erase, repartition, selection) {
        Ok(Some(total)) => {
            log(&format!(
                "  Session total: {total} bytes (decompressed) announced once for the phone progress bar."
            ));
            if let Err(error) = session.announce_session_total_bytes(total) {
                log(&format!(
                    "  WARNING: could not announce session total ({error}); falling back to per-partition totals."
                ));
            }
        }
        Ok(None) => {
            log("  Session total unknown (some .lz4 without content size, or nothing to flash): per-partition totals as before.");
        }
        Err(error) => {
            log(&format!(
                "  WARNING: could not compute session total ({error}); per-partition totals as before."
            ));
        }
    }
    // Slots en orden BL, AP, CP, CSC, USERDATA, venga como venga
    // la lista del que llama.
    let mut ordered: Vec<&(FirmwareSlot, PathBuf)> = slots.iter().collect();
    ordered.sort_by_key(|(slot, _)| slot.order());
    for (slot, path) in ordered {
        if let Err(error) = flash_one_firmware_file(
            session,
            &mapping.pit,
            *slot,
            path,
            erase,
            repartition,
            selection,
            log,
            &mut report,
        ) {
            report.failed = Some(error);
            break;
        }
    }
    // Borrado GARANTIZADO (casilla encendida): aunque no se
    // hayan flasheado CSC ni USERDATA, el borrado ocurre igual:
    // al final de las particiones, dentro de la misma sesión y
    // antes del reinicio final, se ejecuta el NandErase
    // 0x64/0x07 verificado de OdinSession::erase_userdata()
    // (la misma función que usa la acción separada "Erase
    // userdata"; no se duplica la lógica). NO se usa la
    // variante con reinicio (erase_userdata_and_reboot): este
    // flujo cierra la sesión con end_session() y el reinicio lo
    // hace el usuario a mano, así que aquí no se cierra ni se
    // reinicia nada. Tras un fallo de flasheo no se borra nada.
    // En dry-run erase_userdata() solo anota el plan ("odin
    // erase userdata") y no envía nada.
    // Ni tras un fallo ni tras un Stop: si el usuario paró
    // durante la última partición y el flasheo llegó a
    // terminar, el borrado no debe arrancar igual (Gemini
    // tanda 8).
    if erase && report.failed.is_none() && !crate::core::cancel::cancel_requested() {
        log("  NandErase: erasing userdata (0x64/0x07) at the end of the flash — guaranteed wipe, even if neither CSC nor USERDATA was flashed.");
        match session.erase_userdata() {
            Ok(sectors) => {
                if session.dry_run().is_enabled() {
                    log("  NandErase planned (dry-run): userdata erase would run at the end of the flash.");
                } else {
                    log(&format!("  Userdata erased (NandErase, {sectors} sectors)."));
                    report.userdata_erased = true;
                }
            }
            Err(error) => {
                report.failed =
                    Some(format!("erasing userdata (NandErase) failed: {error}"));
                return report;
            }
        }
    }
    report
}

/// Flashea un solo fichero de firmware (un slot): inspecciona,
/// mapea al PIT (con la política de borrado y la selección del
/// usuario), salta lo que no tiene partición y flashea el resto
/// por el camino que le toca a cada entrada. El .pit no se
/// flashea aquí: ya se envió antes, en flash_firmware_slots.
fn flash_one_firmware_file(
    session: &mut OdinSession,
    pit: &PitData,
    slot: FirmwareSlot,
    path: &Path,
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
    log: &mut dyn FnMut(&str),
    report: &mut FirmwareFlashReport,
) -> Result<(), String> {
    let plan = inspect_firmware_file(slot, path)?;
    let mapped = map_plan_to_pit(pit, &plan, erase, repartition, selection);
    for skipped_entry in &mapped.skipped {
        log(&format!(
            "  [{}] {}: skipped ({})",
            slot.label(),
            skipped_entry.planned.entry_name,
            skipped_entry.reason
        ));
    }
    report.skipped.extend(mapped.skipped);
    if mapped.partitions.is_empty() {
        log(&format!(
            "  [{}] nothing to flash from {}",
            slot.label(),
            path.display()
        ));
        return Ok(());
    }
    match firmware_kind_of(path) {
        FirmwareFileKind::Tar => {
            flash_tar_data(session, path, &mapped.partitions, log, report)
        }
        FirmwareFileKind::SingleImage => {
            // Una imagen suelta es una sola entrada mapeada.
            let mapped_entry = &mapped.partitions[0];
            let data = std::fs::read(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            let flashed = flash_planned_entry(session, mapped_entry, &data, log)?;
            report.flashed.push(flashed);
            Ok(())
        }
    }
}

/// Flashea las entradas mapeadas de un tar, leyéndolas por
/// orden del fichero (streaming: cada entrada se lee, se
/// flashea y se suelta antes de pasar a la siguiente).
fn flash_tar_data(
    session: &mut OdinSession,
    path: &Path,
    mapped: &[MappedEntry],
    log: &mut dyn FnMut(&str),
    report: &mut FirmwareFlashReport,
) -> Result<(), String> {
    // Nombre de entrada -> entrada mapeada (la primera gana si
    // el tar trae el mismo nombre dos veces).
    let mut by_name: HashMap<String, &MappedEntry> = HashMap::new();
    for entry in mapped {
        by_name
            .entry(entry.planned.entry_name.clone())
            .or_insert(entry);
    }
    let effective = firmware_tar_effective_len(path)
        .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
    let file =
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let mut archive = tar::Archive::new(file.take(effective));
    let entries = archive
        .entries()
        .map_err(|error| format!("cannot read tar {}: {error}", path.display()))?;
    // Una entrada duplicada no se flashea dos veces.
    let mut flashed_names: HashSet<String> = HashSet::new();
    for entry in entries {
        let mut entry = entry
            .map_err(|error| format!("cannot read tar entry in {}: {error}", path.display()))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry
            .path()
            .map_err(|error| format!("cannot read tar entry name in {}: {error}", path.display()))?;
        let Some(file_name) = entry_path.file_name() else {
            continue;
        };
        let name = file_name.to_string_lossy().into_owned();
        let Some(mapped_entry) = by_name.get(&name) else {
            continue;
        };
        if !flashed_names.insert(name.clone()) {
            log(&format!("  {name}: duplicate entry, already flashed, skipped"));
            continue;
        }
        // La imagen de la entrada vive entera en RAM al
        // flashearla, igual que el flasheo de un .lz4 suelto.
        let mut data = Vec::new();
        entry
            .read_to_end(&mut data)
            .map_err(|error| format!("cannot read tar entry {name} in {}: {error}", path.display()))?;
        let flashed = flash_planned_entry(session, mapped_entry, &data, log)?;
        report.flashed.push(flashed);
    }
    Ok(())
}

/// Flashea una entrada ya mapeada por el camino que le toca:
/// .img crudo -> flash(); .img.lz4 -> passthrough comprimido si
/// el equipo lo admite, si no descompresión en el host.
fn flash_planned_entry(
    session: &mut OdinSession,
    mapped: &MappedEntry,
    data: &[u8],
    log: &mut dyn FnMut(&str),
) -> Result<FlashedEntry, String> {
    let slot = mapped.planned.slot;
    if is_userdata_partition(&mapped.pit_entry) {
        log("    WARNING: flashing USERDATA (factory image) erases all user data.");
    }
    log(&format!(
        "  [{}] flashing {} -> {} ({} bytes{})",
        slot.label(),
        mapped.planned.entry_name,
        mapped.pit_name,
        data.len(),
        if mapped.planned.compressed { ", lz4" } else { "" },
    ));
    let result = if mapped.planned.compressed {
        if session.accepts_lz4_passthrough(data) {
            log("    LZ4 passthrough: the device supports it and the frame fits; LOKE decompresses.");
            session.flash_lz4_compressed(&mapped.pit_entry, data)
        } else {
            log("    No passthrough: decompressing on the host.");
            session.flash_lz4(&mapped.pit_entry, data, None)
        }
    } else {
        session.flash(&mapped.pit_entry, data)
    };
    result.map_err(|error| {
        format!(
            "flash of {} (partition {}) failed: {error}",
            mapped.planned.entry_name, mapped.pit_name
        )
    })?;
    Ok(FlashedEntry {
        slot,
        partition: mapped.pit_name.clone(),
        entry_name: mapped.planned.entry_name.clone(),
        source_file: mapped.planned.source_file.clone(),
        size_bytes: data.len() as u64,
        compressed: mapped.planned.compressed,
    })
}
