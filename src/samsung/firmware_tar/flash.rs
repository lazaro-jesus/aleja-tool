use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use super::inspect::{
    firmware_kind_of, inspect_firmware_file, planned_session_total_bytes_with_plans,
    FirmwareFileKind,
};
use super::mapping::{compare_pit_with_device, map_plan_to_pit};
use super::md5::firmware_tar_effective_len;
use super::plan::{
    FirmwareFlashReport, FlashSelection, FlashedEntry, MappedEntry, MappingPit, PlannedEntry,
};
use super::slots::FirmwareSlot;
use crate::samsung::odin::{is_userdata_partition, OdinSession, PitData, ODIN_LZ4_MAX_HEADER_LEN};

/// Nota de escritura parcial para `report.failed` (revisión
/// Grok S4a, hallazgo 1): si el flasheo de una entrada falla
/// tras haber podido escribir slices, la partición puede
/// quedar a medias y hay que reflashearla. Se aplica donde el
/// error cae en el informe, no en cada camino, así cubre todos
/// los orígenes por igual (crudo, LZ4 en host, passthrough y
/// errores de lectura del tar). Si el error ya trae una nota de
/// escritura parcial (caminos crudo y LZ4 en host, lote S1+S2)
/// no se duplica.
/// No se aplica a los fallos del envío del PIT (antes de
/// escribir ninguna partición), ni al borrado final NandErase
/// (las particiones ya están completas; el fallo es el borrado,
/// no una escritura), ni al error de inspección de un slot (el
/// plan falló antes de flashear esa entrada).
fn with_partial_write_note(error: String) -> String {
    if error.contains("partial write") || error.contains("partially written") {
        error
    } else {
        format!("{error}; one or more partitions may be partially written, reflash required")
    }
}

/// Flashea los ficheros de firmware dados en una sola sesión Odin
/// ya abierta: si el plan trae un .pit (repartition encendido), se
/// envía PRIMERO por 0x65 (repartición, como samloader-rs) y
/// luego se flashean las particiones en orden de slot (BL, AP,
/// CP, CSC, USERDATA) y, dentro de cada tar, en el orden del
/// fichero. Con el borrado encendido y sin fallos, al final se
/// ejecuta el NandErase garantizado (erase_userdata(), 0x64/0x07)
/// antes de devolver el control. `log` recibe una línea por
/// evento. Se detiene en el primer fallo (tras un fallo no se
/// borra nada).
/// Sin llamadores hoy (desde P1-1, la consola pasa por
/// run_tar_flash con el plan ya inspeccionado): se conserva
/// como entrada de conveniencia para quien tenga rutas sin
/// inspeccionar, igual que OdinOpener::open_first.
#[allow(dead_code)]
pub fn flash_firmware_slots(
    session: &mut OdinSession,
    mapping: &MappingPit,
    slots: &[(FirmwareSlot, PathBuf)],
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
    log: &mut dyn FnMut(&str),
) -> FirmwareFlashReport {
    // Una sola inspección por fichero (con seek: solo
    // cabeceras): el total de sesión y el flasheo por slot
    // comparten ese plan en vez de re-inspeccionar cada uno
    // (revisión profunda, ítem 6). El resultado por slot se
    // guarda, también el error: si un fichero no se puede
    // leer, el total avisa como antes y el flasheo se detiene
    // en ese slot, tras flashear los anteriores.
    let mut plans: Vec<(FirmwareSlot, PathBuf, Result<Vec<PlannedEntry>, String>)> = Vec::new();
    for (slot, path) in slots {
        plans.push((*slot, path.clone(), inspect_firmware_file(*slot, path)));
    }
    flash_firmware_slots_with_plans(session, mapping, &plans, erase, repartition, selection, log)
}

/// Como `flash_firmware_slots`, pero sobre planes ya
/// inspeccionados: (slot, fichero, entradas o error de
/// inspección). Es el punto de entrada para quien ya tiene el
/// plan (la GUI: su petición trae el plan inspeccionado en
/// la UI y validado contra el fichero); la consola pasa por
/// `flash_firmware_slots`, que inspecciona una sola vez por
/// fichero. Un plan con error no bloquea el total ni los
/// slots anteriores: el total avisa y el flasheo se detiene
/// en ese slot, como antes.
pub fn flash_firmware_slots_with_plans(
    session: &mut OdinSession,
    mapping: &MappingPit,
    plans: &[(FirmwareSlot, PathBuf, Result<Vec<PlannedEntry>, String>)],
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
        // Verificar la repartición releyendo el PIT del equipo
        // (Freya/SharpOdinClient hace Read_Pit justo después de
        // Write_Pit, en la misma sesión): el PIT que el teléfono
        // aplica debe ser el que se le envió. Si el volcado falla,
        // solo se avisa y se sigue (el PIT enviado ya se validó
        // antes de enviarlo; un fallo de lectura suele ser ruido
        // del transporte, no una repartición fallida). Si el PIT
        // releído es el de OTRO modelo (o pierde particiones del
        // enviado), la repartición no se aplicó: se aborta antes
        // de escribir ninguna partición.
        match session.dump_pit() {
            Ok(fresh) => {
                let diff = compare_pit_with_device(&mapping.pit, &fresh);
                log(&format!("  {}", diff.describe()));
                if let Some(reason) = diff.wrong_model_reason() {
                    report.failed = Some(format!(
                        "repartition verification failed: the phone's PIT after sending the new PIT still looks wrong ({reason}); refusing to flash partitions on a wrong table"
                    ));
                    return report;
                }
            }
            Err(error) => {
                log(&format!(
                    "  WARNING: could not re-read the PIT after repartition ({error}); continuing with the sent PIT (it was validated before sending)."
                ));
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
    // El total se calcula sobre el plan ya inspeccionado, sin
    // re-abrir ningún tar (los tamaños descomprimidos van
    // guardados en cada PlannedEntry).
    let mut inspected: Vec<(FirmwareSlot, PathBuf, Vec<PlannedEntry>)> = Vec::new();
    let mut inspect_error: Option<String> = None;
    for (slot, path, plan) in plans {
        match plan {
            Ok(entries) => inspected.push((*slot, path.clone(), entries.clone())),
            Err(error) => {
                if inspect_error.is_none() {
                    inspect_error = Some(error.clone());
                }
            }
        }
    }
    let total_result = match inspect_error {
        Some(error) => Err(error),
        None => planned_session_total_bytes_with_plans(
            &inspected,
            &mapping.pit,
            erase,
            repartition,
            selection,
        ),
    };
    match total_result {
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
    let mut ordered: Vec<&(FirmwareSlot, PathBuf, Result<Vec<PlannedEntry>, String>)> =
        plans.iter().collect();
    ordered.sort_by_key(|(slot, _, _)| slot.order());
    // Nombres de entrada ya flasheados en esta sesión
    // (SharpOdinClient dedup: un mismo nombre de fichero solo
    // se flashea una vez por sesión y gana el primer slot;
    // ver flash_tar_data).
    let mut flashed_names: HashSet<String> = HashSet::new();
    for (slot, path, plan) in ordered {
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                report.failed = Some(error.clone());
                break;
            }
        };
        if let Err(error) = flash_one_firmware_file(
            session,
            &mapping.pit,
            *slot,
            path,
            plan,
            erase,
            repartition,
            selection,
            &mut flashed_names,
            log,
            &mut report,
        ) {
            // El flasheo de la entrada falló a mitad: la
            // partición puede quedar a medias (ver
            // with_partial_write_note).
            report.failed = Some(with_partial_write_note(error));
            break;
        }
    }
    finish_nand_erase(session, erase, log, &mut report);
    report
}

/// Borrado GARANTIZADO final (casilla encendida): aunque no se
/// hayan flasheado CSC ni USERDATA, el borrado ocurre igual:
/// al final de las particiones, dentro de la misma sesión y
/// antes del reinicio final, se ejecuta el NandErase
/// 0x64/0x07 verificado de OdinSession::erase_userdata()
/// (la misma función que usa la acción separada "Erase
/// userdata"; no se duplica la lógica). NO se usa la
/// variante con reinicio (erase_userdata_and_reboot): este
/// flujo cierra la sesión con end_session() y el reinicio lo
/// hace el usuario a mano, así que aquí no se cierra ni se
/// reinicia nada. Tras un fallo de flasheo no se borra nada.
/// Ni tras un fallo ni tras un Stop: si el usuario paró
/// durante la última partición y el flasheo llegó a
/// terminar, el borrado no debe arrancar igual (Gemini
/// tanda 8).
fn finish_nand_erase(
    session: &mut OdinSession,
    erase: bool,
    log: &mut dyn FnMut(&str),
    report: &mut FirmwareFlashReport,
) {
    if erase && report.failed.is_none() && !crate::core::cancel::cancel_requested() {
        log("  NandErase: erasing userdata (0x64/0x07) at the end of the flash — guaranteed wipe, even if neither CSC nor USERDATA was flashed.");
        match session.erase_userdata() {
            Ok(sectors) => {
                log(&format!(
                    "  Userdata erased (NandErase, {sectors} sectors)."
                ));
                report.userdata_erased = true;
            }
            Err(error) => {
                report.failed = Some(format!("erasing userdata (NandErase) failed: {error}"));
            }
        }
    }
}

/// Flashea un solo fichero de firmware (un slot) con su plan
/// ya inspeccionado: mapea al PIT (con la política de borrado
/// y la selección del usuario), salta lo que no tiene
/// partición y flashea el resto por el camino que le toca a
/// cada entrada. El .pit no se flashea aquí: ya se envió
/// antes, en flash_firmware_slots. El plan viene de fuera
/// (una sola inspección por fichero, compartida con el total
/// de sesión): aquí no se re-inspecciona nada.
fn flash_one_firmware_file(
    session: &mut OdinSession,
    pit: &PitData,
    slot: FirmwareSlot,
    path: &Path,
    plan: &[PlannedEntry],
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
    flashed_names: &mut HashSet<String>,
    log: &mut dyn FnMut(&str),
    report: &mut FirmwareFlashReport,
) -> Result<(), String> {
    let mapped = map_plan_to_pit(pit, plan, erase, repartition, selection);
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
        FirmwareFileKind::Tar => flash_tar_data(
            session,
            path,
            &mapped.partitions,
            flashed_names,
            log,
            report,
        ),
        FirmwareFileKind::SingleImage => {
            // Una imagen suelta es una sola entrada mapeada.
            // Se flashea por streaming desde el fichero (sin
            // cargarlo entero en RAM, como el tar): el lector
            // es el File abierto y el tamaño, su metadata.
            let mapped_entry = &mapped.partitions[0];
            // Mismo nombre ya flasheado desde otro slot: se
            // salta, como el duplicado dentro de un tar.
            if !flashed_names.insert(mapped_entry.planned.entry_name.clone()) {
                log(&format!(
                    "  {}: duplicate entry, already flashed, skipped",
                    mapped_entry.planned.entry_name
                ));
                return Ok(());
            }
            let mut file = File::open(path)
                .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
            let total_len = file
                .metadata()
                .map_err(|error| format!("cannot stat {}: {error}", path.display()))?
                .len();
            let flashed = flash_planned_entry(session, mapped_entry, &mut file, total_len, log)?;
            report.flashed.push(flashed);
            Ok(())
        }
    }
}

/// Flashea las entradas mapeadas de un tar, leyéndolas por
/// orden del fichero (streaming: cada entrada se lee, se
/// flashea y se suelta antes de pasar a la siguiente). Con
/// `entries_with_seek()`, las entradas que no se flashean
/// (sin partición en el PIT, o desmarcadas) se SALTAN con
/// seek en vez de leerse y descartarse: antes, con
/// `entries()`, saltar un super de 2,5 GB sin mapear leía el
/// fichero entero del disco (revisión profunda, ítem 6). El
/// streaming no cambia: la entrada mapeada sigue siendo el
/// lector y solo vive en RAM el slice en curso (30 MiB).
fn flash_tar_data(
    session: &mut OdinSession,
    path: &Path,
    mapped: &[MappedEntry],
    flashed_names: &mut HashSet<String>,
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
        .entries_with_seek()
        .map_err(|error| format!("cannot read tar {}: {error}", path.display()))?;
    // Una entrada duplicada no se flashea dos veces: el
    // conjunto vive en la sesión entera (lo crea
    // flash_firmware_slots_with_plans), así que un mismo
    // nombre en dos slots distintos tampoco se repite.
    for entry in entries {
        let mut entry = entry
            .map_err(|error| format!("cannot read tar entry in {}: {error}", path.display()))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry.path().map_err(|error| {
            format!("cannot read tar entry name in {}: {error}", path.display())
        })?;
        let Some(file_name) = entry_path.file_name() else {
            continue;
        };
        let name = file_name.to_string_lossy().into_owned();
        let Some(mapped_entry) = by_name.get(&name) else {
            continue;
        };
        if !flashed_names.insert(name.clone()) {
            log(&format!(
                "  {name}: duplicate entry, already flashed, skipped"
            ));
            continue;
        }
        // La entrada se flashea por streaming desde el tar:
        // el lector es la entrada misma y solo vive en RAM
        // el slice en curso (30 MiB), nunca la imagen entera.
        // Antes era Vec::new() + read_to_end por entrada.
        let size = entry.header().entry_size().map_err(|error| {
            format!(
                "cannot read tar entry size of {name} in {}: {error}",
                path.display()
            )
        })?;
        let flashed = flash_planned_entry(session, mapped_entry, &mut entry, size, log)?;
        report.flashed.push(flashed);
    }
    Ok(())
}

/// Flashea una entrada ya mapeada por el camino que le toca:
/// .img crudo -> flash_from_reader(); .img.lz4 -> passthrough
/// comprimido si el equipo lo admite, si no descompresión en
/// el host por bloques. El lector solo se lee hacia delante,
/// en orden, y `total_len` es su longitud exacta (tamaño de
/// la entrada en el tar o del fichero suelto).
/// Para decidir el passthrough basta la cabecera del frame
/// (19 bytes como mucho): se leen esos bytes, se comprueba
/// el sobre con accepts_lz4_passthrough() y se reinyectan
/// delante del resto del flujo, sin leer el frame entero.
fn flash_planned_entry(
    session: &mut OdinSession,
    mapped: &MappedEntry,
    reader: &mut dyn Read,
    total_len: u64,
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
        total_len,
        if mapped.planned.compressed {
            ", lz4"
        } else {
            ""
        },
    ));
    let result = if mapped.planned.compressed {
        let mut header = Vec::new();
        (&mut *reader)
            .take(ODIN_LZ4_MAX_HEADER_LEN as u64)
            .read_to_end(&mut header)
            .map_err(|error| {
                format!(
                    "cannot read LZ4 header of {}: {error}",
                    mapped.planned.entry_name
                )
            })?;
        // accepts_lz4_passthrough() solo parsea la cabecera,
        // así que el prefijo leído basta para decidir.
        let passthrough = session.accepts_lz4_passthrough(&header);
        let mut chained = Cursor::new(header).chain(reader);
        if passthrough {
            log("    LZ4 passthrough: the device supports it and the frame fits; LOKE decompresses.");
            session.flash_lz4_compressed_from_reader(&mapped.pit_entry, &mut chained, total_len)
        } else {
            log("    No passthrough: decompressing on the host.");
            session.flash_lz4_from_reader(&mapped.pit_entry, &mut chained, total_len, None)
        }
    } else {
        session.flash_from_reader(&mapped.pit_entry, reader, total_len)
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
        size_bytes: total_len,
        compressed: mapped.planned.compressed,
    })
}
