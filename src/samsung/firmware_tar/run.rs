// run.rs — El flujo de flasheo tar, UNA sola vez (P1-1).
//
// Antes el flujo vivía dos veces, línea por línea: en la
// consola (menu.rs::odin_flash_firmware, en español) y en la
// GUI (gui::panels_samsung::odin_flash_firmware_tar_job, en
// inglés). Los pasos son los mismos en los dos (abrir, PIT,
// backup, resolve_mapping_pit, mostrar el plan, check vacío,
// avisos, flash_firmware_slots_with_plans, colas); solo
// cambian el sumidero de salida, el idioma de los mensajes y
// las decisiones de UI. Esta función compartida hace el
// trabajo: emite cada línea por el `log` de la interfaz, en
// el idioma que le pide (`TarFlashLang`, patrón de
// mtk::da_chain::ChainLang/ChainMsg), y deja en la interfaz
// (`TarFlashUi`) solo lo que es decisión o política de cada
// UI: mostrar el PIT (la consola lo vuelca, la GUI no),
// confirmar el cambio de tamaños del PIT, elegir
// particiones, confirmar el flasheo, el progreso y el
// reinicio.
//
// Lo que sigue siendo de cada lado (y NO está aquí):
// - La parte delantera: la consola pregunta las rutas de los
//   5 slots, el borrado y la repartición con ask, y lee el
//   equipo con pick_device_by_mode; la GUI trae los slots,
//   las casillas y el plan ya inspeccionado en la
//   TarFlashRequest, y valida huellas + MD5 en el job antes
//   de llamar aquí (la consola no tiene opción MD5).
// - La apertura en sí: el núcleo abre con el OdinOpener que
//   le pasa el llamador, ya configurado (la GUI con
//   reintentos y puerto; la consola con un solo intento).
// - La selección por partición: la GUI la trae de los
//   checkboxes del panel (y la ventana de confirmación ya
//   preguntó); la consola pregunta por números.
// - El idioma: cada lado pasa el suyo (English/Spanish).
//
// Desviaciones deliberadas y mínimas respecto a los dos
// flujos viejos (cero cambio de comportamiento visible):
// - La consola ya no re-inspecciona los ficheros al
//   flashear: antes pasaba por flash_firmware_slots (que
//   inspecciona de nuevo) y ahora por
//   flash_firmware_slots_with_plans con el plan que ya
//   inspeccionó para mostrarlo (la GUI ya hacía esto).
//   Con los ficheros sin cambiar, el plan es el mismo.
// - La línea "ATENCIÓN: se flashea de verdad" solo la tenía la consola: la emite
//   la implementación de consola de confirm_flash, justo
//   antes de la pregunta final, en la misma posición.
// - El aviso de USERDATA del plan se decide por la imagen
//   (PlannedEntry::is_userdata_image), como la consola: la
//   GUI lo decidía por la entrada del PIT
//   (is_userdata_partition). Las dos fórmulas ya discrepaban
//   en el caso alias (una entrada que mapea por
//   flash_filename a un PIT con otro nombre); en firmware
//   real coinciden, y la imagen es lo que se flashea.
// - El núcleo no toca bytes de protocolo Odin, ni el
//   NandErase de finish_nand_erase, ni las garantías de
//   backup: todo eso sigue en flash.rs / odin/.

use std::path::PathBuf;
use std::time::Duration;

use crate::samsung::odin::{
    save_pit_backup, wait_for_download_device_gone, OdinOpener, OdinSession, PitData,
};

use super::flash::flash_firmware_slots_with_plans;
use super::mapping::{compare_pit_with_device, map_plan_to_pit, resolve_mapping_pit};
use super::plan::{should_reboot_after_flash, FlashSelection, PlannedEntry};
use super::slots::FirmwareSlot;

/// Idioma de las líneas que emite el flujo: la GUI en
/// inglés, la consola en español. Cada mensaje tiene sus
/// dos textos en `TarFlashMsg::render`; el flujo no cambia
/// el idioma a mitad de camino.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TarFlashLang {
    English,
    Spanish,
}

/// Un mensaje del flujo, con sus datos. `render` da la
/// línea exacta en el idioma pedido (copiada tal cual de la
/// versión que tenía ese lado antes de la unificación).
/// Las líneas que ya eran iguales en los dos lados (la
/// versión de protocolo, el backup del PIT, el plan por
/// entrada, el informe) no van aquí: el núcleo las emite
/// directamente.
#[derive(Debug)]
pub(crate) enum TarFlashMsg {
    OpenFailed(String),
    PitDumpFailed(String),
    WrongModelAbort(String),
    /// Aviso porque una o más imágenes no tienen partición
    /// en el PIT: no se adivina su destino, se saltan y se
    /// sigue flasheando el resto. El firmware stock trae de
    /// rutina imágenes sin partición en el PIT (sboot, param,
    /// cm, modem, fota.zip...), así que esto NO aborta el
    /// trabajo (antes de b8093134 se saltaban en silencio).
    UnknownPartitionWarn { names: Vec<String> },
    NothingToFlash { repartition: bool },
    Cancelled,
    EraseLine(bool),
    RepartitionLine(bool),
    RepartitionEntry(String),
    SkippedEntry { name: String, reason: String },
    Md5Line(bool),
    NoBackup,
    RepartitionWarning,
    RepartitionNoPit,
    UserdataWarning,
    EraseWarning,
    CancelledTail,
    RebootSent,
    RebootFailed(String),
    ManualReboot,
    NothingWritten,
}

impl TarFlashMsg {
    /// La línea exacta del mensaje en el idioma pedido.
    pub(crate) fn render(self, lang: TarFlashLang) -> String {
        use TarFlashMsg::*;
        match lang {
            TarFlashLang::English => match self {
                OpenFailed(error) => format!("Could not open Download/Odin: {error}"),
                PitDumpFailed(error) => format!("Could not back up PIT file: {error}"),
                WrongModelAbort(reason) => format!(
                    "ABORTED: refusing to repartition: {reason} — flash the firmware for this phone model instead."
                ),
                UnknownPartitionWarn { names } => format!(
                    "WARNING: no partition in the PIT for: {} — skipping these images and flashing the rest.",
                    names.join(", ")
                ),
                NothingToFlash { repartition } => if repartition {
                    "Nothing to flash: no entry has a partition in the PIT, and no .pit was found for the requested repartition."
                        .to_string()
                } else {
                    "Nothing to flash: no entry has a partition in the PIT.".to_string()
                },
                // La GUI nunca lo emite (sus confirmaciones ya
                // pasaron por la ventana); el texto es el
                // equivalente del "Cancelado." de la consola.
                Cancelled => "Cancelled.".to_string(),
                EraseLine(true) => "  Erase user data: YES — userdata erase (NandErase) will run at the end of the flash, even if neither CSC nor USERDATA is flashed".to_string(),
                EraseLine(false) => "  Erase user data: NO".to_string(),
                RepartitionLine(true) => "  Re-partition: YES — the .pit from the CSC file will be sent first (0x65), before the partitions".to_string(),
                RepartitionLine(false) => {
                    "  Re-partition: NO — the flash uses the phone's current PIT table"
                        .to_string()
                }
                RepartitionEntry(name) => format!(
                    "    {name}: REPARTITION — flashing the PIT wipes ALL data (the bootloader applies the new partition table and reformats)"
                ),
                SkippedEntry { name, reason } => {
                    format!("    {name}: skipped ({reason})")
                }
                Md5Line(true) => "  The md5 of .tar.md5 files was verified in this job before opening the Odin session.".to_string(),
                Md5Line(false) => {
                    "  The md5 of .tar.md5 files is NOT verified (only stripped).".to_string()
                }
                NoBackup => "  Odin cannot read partition contents back: no backup of the original content, only the PIT was backed up.".to_string(),
                RepartitionWarning => "  WARNING: the plan includes repartition with the .pit: ALL DATA WILL BE WIPED.".to_string(),
                RepartitionNoPit => "  WARNING: repartition requested but no .pit was found in the CSC file — flashing WITHOUT repartition.".to_string(),
                UserdataWarning => {
                    "  WARNING: flashing USERDATA erases all user data (factory image)."
                        .to_string()
                }
                EraseWarning => "  WARNING: with erase ON, NandErase runs at the end of the flash (wipes all user data), even if neither CSC nor USERDATA is flashed.".to_string(),
                CancelledTail => "Stopped by user: the flash was interrupted. The partitions listed above as flashed are already written; run the flash again for the rest (the partition selector lets you skip the ones already done).".to_string(),
                RebootSent => "Flash OK. Reboot order sent to the phone.".to_string(),
                RebootFailed(error) => {
                    format!("Flash OK, but the reboot order failed: {error}")
                }
                ManualReboot => {
                    "Flash OK. Reboot the phone by hand to apply the change.".to_string()
                }
                NothingWritten => {
                    "Flash OK: nothing was written (all entries skipped).".to_string()
                }
            },
            TarFlashLang::Spanish => match self {
                OpenFailed(error) => format!("No se pudo abrir Download/Odin: {error}"),
                PitDumpFailed(error) => {
                    format!("No se pudo respaldar el archivo PIT: {error}")
                }
                WrongModelAbort(reason) => format!(
                    "ABORTADO: no se reparticiona: {reason} — flashea el firmware de este modelo."
                ),
                UnknownPartitionWarn { names } => format!(
                    "ATENCIÓN: sin partición en el PIT para: {} — se saltan estas imágenes y se flashea el resto.",
                    names.join(", ")
                ),
                NothingToFlash { repartition } => if repartition {
                    "Nada que flashear: ninguna entrada tiene partición en el PIT, y no se encontró ningún .pit para la repartición pedida.".to_string()
                } else {
                    "Nada que flashear: ninguna entrada tiene partición en el PIT."
                        .to_string()
                },
                Cancelled => "Cancelado.".to_string(),
                EraseLine(true) => "  Borrar datos: SÍ — se ejecutará el borrado de userdata (NandErase) al final del flasheo, aunque no se flasheen CSC ni USERDATA".to_string(),
                EraseLine(false) => "  Borrar datos: NO".to_string(),
                RepartitionLine(true) => "  Repartición: SÍ — se enviará el .pit del CSC por 0x65 antes de las particiones".to_string(),
                RepartitionLine(false) => "  Repartición: NO".to_string(),
                RepartitionEntry(name) => format!(
                    "    {name}: REPARTICIÓN — flashear el PIT borra TODOS los datos (el bootloader aplica la tabla nueva y reformatea)"
                ),
                SkippedEntry { name, reason } => {
                    format!("    {name}: se salta ({reason})")
                }
                // La consola nunca verifica MD5: el brazo
                // existe por exhaustividad, con la traducción
                // natural del texto inglés.
                Md5Line(true) => "  Los md5 de los .tar.md5 se verificaron antes de abrir la sesión Odin.".to_string(),
                Md5Line(false) => "  Los md5 de los .tar.md5 NO se verifican (solo se quita el trailer): verificarlos demora como en Odin 3.".to_string(),
                NoBackup => "  ATENCIÓN: en Odin no hay backup del contenido original (no hay comando de lectura verificado); solo se respaldó el PIT.".to_string(),
                RepartitionWarning => "  ATENCIÓN: el plan incluye repartición con el .pit: BORRA TODOS LOS DATOS.".to_string(),
                RepartitionNoPit => "  ATENCIÓN: pediste repartición pero no hay ningún .pit en el CSC: el flasheo seguirá SIN reparticionar.".to_string(),
                UserdataWarning => "  ATENCIÓN: flashear USERDATA borra todos los datos del usuario (imagen de fábrica).".to_string(),
                EraseWarning => "  ATENCIÓN: con el borrado activado se ejecutará NandErase al final del flasheo (borra todos los datos), aunque no se flasheen CSC ni USERDATA.".to_string(),
                CancelledTail => "Stopped by user: el flasheo se interrumpió. Las particiones listadas arriba como flasheadas ya están escritas; vuelve a flashear para el resto (el selector de particiones permite saltar las ya hechas).".to_string(),
                RebootSent => "Flasheo OK. Orden de reinicio enviada al teléfono.".to_string(),
                RebootFailed(error) => {
                    format!("Flasheo OK, pero falló la orden de reinicio: {error}")
                }
                // La consola siempre reinicia tras un éxito con
                // trabajo: el brazo existe por exhaustividad.
                ManualReboot => {
                    "Flasheo OK. Reinicia el teléfono a mano para aplicar el cambio."
                        .to_string()
                }
                NothingWritten => "Flasheo OK: no se escribió nada (todo saltado).".to_string(),
            },
        }
    }
}

/// Una entrada del plan que se puede flashear (para la
/// selección por partición de la UI): slot, nombre en el tar
/// y si es la imagen userdata.
#[derive(Debug, Clone)]
pub(crate) struct FlashableEntry {
    pub slot: FirmwareSlot,
    pub name: String,
    pub is_userdata: bool,
}

/// Entrada del flujo de flasheo tar: lo que el llamador ya
/// decidió o preparó antes de abrir la sesión.
#[derive(Debug)]
pub(crate) struct TarFlashInput {
    /// Apertura ya configurada (equipo, reintentos, puerto):
    /// el núcleo solo la ejecuta.
    pub opener: OdinOpener,
    /// Plan ya inspeccionado por slot: (slot, fichero,
    /// entradas o error de inspección). Es el mismo formato
    /// que toma flash_firmware_slots_with_plans.
    pub plans: Vec<(FirmwareSlot, PathBuf, Result<Vec<PlannedEntry>, String>)>,
    /// Selección con la que se MUESTRA el plan (la GUI: los
    /// checkboxes del panel; la consola: todo marcado). La
    /// selección definitiva la devuelve select_partitions.
    pub display_selection: FlashSelection,
    /// Borrado opcional (NandErase garantizado al final).
    pub erase: bool,
    /// Repartición opcional (enviar el .pit por 0x65).
    pub repartition: bool,
    /// Flag "Boot update" opcional (intData[7] del commit de
    /// slice 0x66/0x03 y 0x66/0x07; Freya/SharpOdinClient lo
    /// manda a 1 en el flasheo completo y a 0 en el de un solo
    /// fichero). Por defecto false = comportamiento actual.
    pub boot_update: bool,
    /// True si los .tar.md5 ya se verificaron antes de
    /// abrir la sesión (solo la GUI, con Check MD5).
    pub md5_verified: bool,
}

/// Interfaz mínima de UI del flasheo tar: sumideros de
/// salida y las decisiones que solo cada UI puede tomar.
/// Todo lo demás (orden de pasos, condiciones, mensajes)
/// vive en run_tar_flash, una sola vez.
pub(crate) trait TarFlashUi {
    /// Una línea de log.
    fn log(&mut self, line: &str);
    /// Un bloque de texto (informe, diff del PIT): la GUI lo manda línea a línea por el canal
    /// del job; la consola lo vuelca tal cual.
    fn log_block(&mut self, block: &str);
    /// El PIT leído, para mostrarlo: la consola lo vuelca;
    /// la GUI no lo muestra en el log del job (el panel PIT
    /// lo muestra aparte).
    fn show_pit(&mut self, pit: &PitData);
    /// El .pit del CSC cambia tamaños respecto al PIT del
    /// teléfono: ¿seguir con la repartición? La consola
    /// pregunta; la GUI ya lo confirmó en la ventana
    /// (devuelve true).
    fn confirm_pit_resize(&mut self) -> bool;
    /// Elegir qué entradas del plan se flashean (la lista
    /// son las mapeadas al PIT, en orden de muestra). La
    /// consola pregunta por números y avisa de AVB/userdata;
    /// la GUI devuelve la selección de los checkboxes. None
    /// = abortar antes de escribir (la consola, si todo
    /// quedó desmarcado sin PIT ni borrado: la GUI nunca
    /// aborta aquí y siempre devuelve Some).
    fn select_partitions(
        &mut self,
        flashable: &[FlashableEntry],
        has_pit: bool,
        erase: bool,
    ) -> Option<FlashSelection>;
    /// Confirmación final de todo lo listado. La consola
    /// pregunta; la GUI ya la dio en la ventana (true).
    fn confirm_flash(&mut self) -> bool;
    /// Instalar el callback de progreso de la sesión: cada UI construye el suyo
    /// (GUI cada 5% con total general y estado compartido;
    /// consola cada 10% por partición).
    fn setup_progress(
        &mut self,
        session: &mut OdinSession,
        total_bytes: u64,
        total_mapped: usize,
    );
    /// ¿Reiniciar el equipo tras un éxito con trabajo? La
    /// GUI lo dice su casilla Reboot; la consola siempre.
    fn reboot_after_flash(&self) -> bool;
}

/// Flasheo de firmware tar, UNA sola vez para la GUI y la
/// consola: abrir → PIT → backup → resolve_mapping_pit →
/// mostrar el plan → check vacío → selección → avisos →
/// confirmación → flash_firmware_slots_with_plans → colas
/// (cancelado / éxito con o sin reinicio / fallo).
/// En cada punto de salida la sesión se cierra sin
/// reiniciar, salvo el éxito con trabajo y reinicio
/// permitido (finish(true)). No devuelve nada: todo el
/// resultado sale por el log de la UI.
pub(crate) fn run_tar_flash(
    input: TarFlashInput,
    lang: TarFlashLang,
    ui: &mut dyn TarFlashUi,
) {
    let mut session = match input.opener.open() {
        Ok(session) => session,
        Err(error) => {
            ui.log(&TarFlashMsg::OpenFailed(error.to_string()).render(lang));
            return;
        }
    };
    ui.log(&format!(
        "Odin protocol v{} ({})",
        session.protocol_version,
        session.transport_description()
    ));
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            ui.log(&TarFlashMsg::PitDumpFailed(error.to_string()).render(lang));
            let _ = session.end_session();
            return;
        }
    };
    ui.show_pit(&pit);
    match save_pit_backup(&pit) {
        Ok(path) => ui.log(&format!("PIT backup saved: {}", path.display())),
        Err(error) => ui.log(&format!("PIT read, but backup failed: {error}")),
    }
    // resolve_mapping_pit toma el plan sin el Result (solo
    // busca el .pit): un plan con error no trae entradas, así
    // que mapea como vacío y el error sale después, en el
    // flasheo, como antes.
    let resolve_plans: Vec<(FirmwareSlot, String, Vec<PlannedEntry>)> = input
        .plans
        .iter()
        .map(|(slot, path, plan)| {
            (
                *slot,
                path.display().to_string(),
                plan.clone().unwrap_or_default(),
            )
        })
        .collect();
    let mapping = match resolve_mapping_pit(&pit, &resolve_plans, input.repartition) {
        Ok(mapping) => mapping,
        Err(error) => {
            ui.log(&error);
            let _ = session.end_session();
            return;
        }
    };
    // Comparación con el PIT del teléfono: un .pit de otro
    // modelo que parsee bien se aborta aquí, con la sesión
    // cerrada y sin escribir. Si solo cambian tamaños, la
    // confirmación extra la pide la UI (la consola pregunta;
    // la GUI ya la dio en la ventana).
    if mapping.pit_bytes.is_some() {
        let diff = compare_pit_with_device(&mapping.pit, &pit);
        ui.log_block(&diff.describe());
        if let Some(reason) = diff.wrong_model_reason() {
            ui.log(&TarFlashMsg::WrongModelAbort(reason).render(lang));
            let _ = session.end_session();
            return;
        }
        if !diff.is_empty() && !ui.confirm_pit_resize() {
            ui.log(&TarFlashMsg::Cancelled.render(lang));
            let _ = session.end_session();
            return;
        }
    }
    // Plan completo por archivo (mapeo definitivo al PIT),
    // con la selección de muestra de cada UI.
    let mut total_mapped = 0usize;
    let mut total_bytes = 0u64;
    let mut flashable: Vec<FlashableEntry> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    ui.log(&TarFlashMsg::EraseLine(input.erase).render(lang));
    ui.log(&TarFlashMsg::RepartitionLine(input.repartition).render(lang));
    for (slot, path, plan) in &input.plans {
        let Ok(entries) = plan else {
            continue;
        };
        let mapped = map_plan_to_pit(
            &mapping.pit,
            entries,
            input.erase,
            input.repartition,
            &input.display_selection,
        );
        total_mapped += mapped.partitions.len();
        total_bytes += mapped
            .partitions
            .iter()
            .map(|entry| entry.planned.size_bytes)
            .sum::<u64>();
        ui.log(&format!("  [{}] {}:", slot.label(), path.display()));
        if let Some(pit_entry) = &mapped.pit {
            ui.log(
                &TarFlashMsg::RepartitionEntry(pit_entry.entry_name.clone()).render(lang),
            );
        }
        for entry in &mapped.partitions {
            flashable.push(FlashableEntry {
                slot: *slot,
                name: entry.planned.entry_name.clone(),
                is_userdata: entry.planned.is_userdata_image(),
            });
            ui.log(&format!(
                "    {} -> {} ({} bytes{})",
                entry.planned.entry_name,
                entry.pit_name,
                entry.planned.size_bytes,
                if entry.planned.compressed { ", lz4" } else { "" }
            ));
        }
        for entry in &mapped.skipped {
            ui.log(
                &TarFlashMsg::SkippedEntry {
                    name: entry.planned.entry_name.clone(),
                    reason: entry.reason.clone(),
                }
                .render(lang),
            );
            if entry.unknown_partition {
                unknown.push(entry.planned.entry_name.clone());
            }
        }
    }
    // Una imagen sin partición en el PIT ya NO aborta el
    // trabajo: el firmware stock trae de rutina imágenes
    // que no van a ninguna partición del PIT (sboot, param,
    // cm, modem, fota.zip...). Se avisa bien visible y se
    // sigue flasheando el resto, como antes de b8093134.
    // La sesión NO se cierra por esto.
    if !unknown.is_empty() {
        ui.log(
            &TarFlashMsg::UnknownPartitionWarn { names: unknown }.render(lang),
        );
    }
    // Si solo hay un .pit y nada más que flashear, igual hay
    // algo que hacer (la repartición): total_mapped no lo
    // cuenta. Con el borrado encendido también hay algo que
    // hacer aunque nada mapee al PIT: el NandErase garantizado
    // al final.
    let has_pit = mapping.pit_bytes.is_some();
    if total_mapped == 0 && !has_pit && !input.erase {
        ui.log(
            &TarFlashMsg::NothingToFlash {
                repartition: input.repartition,
            }
            .render(lang),
        );
        let _ = session.end_session();
        return;
    }
    let Some(selection) = ui.select_partitions(&flashable, has_pit, input.erase) else {
        let _ = session.end_session();
        return;
    };
    // El aviso de USERDATA solo vale si su imagen se flashea.
    let any_userdata = flashable
        .iter()
        .any(|entry| entry.is_userdata && selection.is_selected_named(entry.slot, &entry.name));
    // Avisos honestos y UNA sola confirmación para todo.
    ui.log(&TarFlashMsg::Md5Line(input.md5_verified).render(lang));
    ui.log(&TarFlashMsg::NoBackup.render(lang));
    if has_pit {
        ui.log(&TarFlashMsg::RepartitionWarning.render(lang));
    }
    if input.repartition && !has_pit {
        ui.log(&TarFlashMsg::RepartitionNoPit.render(lang));
    }
    if any_userdata {
        ui.log(&TarFlashMsg::UserdataWarning.render(lang));
    }
    if input.erase {
        ui.log(&TarFlashMsg::EraseWarning.render(lang));
    }
    if !ui.confirm_flash() {
        ui.log(&TarFlashMsg::Cancelled.render(lang));
        let _ = session.end_session();
        return;
    }
    // Flasheo en una sola sesión, en orden de slot.
    ui.setup_progress(&mut session, total_bytes, total_mapped);
    session.set_boot_update(input.boot_update);
    let mut report = flash_firmware_slots_with_plans(
        &mut session,
        &mapping,
        &input.plans,
        input.erase,
        input.repartition,
        &selection,
        &mut |line: &str| ui.log(line),
    );
    session.clear_flash_progress();
    if crate::core::cancel::cancel_requested() {
        // Si el fallo ES la cancelación, no se muestra como
        // FAILED; queda una sola línea clara con el estado y
        // el siguiente paso (Gemini tanda 8).
        if report
            .failed
            .as_ref()
            .is_some_and(|error| error.contains("cancelled by user"))
        {
            report.failed = None;
        }
        ui.log_block(&report.display());
        ui.log(&TarFlashMsg::CancelledTail.render(lang));
        // Cancelado: se cierra sin reiniciar.
        let _ = session.end_session();
    } else {
        ui.log_block(&report.display());
        if report.is_success() {
            if should_reboot_after_flash(
                &report,
                crate::core::cancel::cancel_requested(),
            ) {
                // Éxito con trabajo: cerrar (0x67/0x00) y pedir
                // el reinicio (0x67/0x01) si la UI lo permite.
                // El Ok solo dice que la orden se envió, no que
                // el teléfono reinició.
                if ui.reboot_after_flash() {
                    match session.finish(true) {
                        Ok(()) => {
                            ui.log(&TarFlashMsg::RebootSent.render(lang));
                            // Confirmar que el teléfono sale de Download
                            // Mode (SharpOdinClient PDAToNormal espera
                            // hasta 60 s a que se cierre el puerto): aquí
                            // se espera a que desaparezca de la lista USB
                            // (30 s, como la reaparición). No es un fallo
                            // si no se confirma: el reinicio ya se pidió
                            // y el teléfono puede tardar en re-enumerar.
                            if wait_for_download_device_gone(Duration::from_secs(30)) {
                                ui.log("Phone left Download Mode.");
                            } else {
                                ui.log("WARNING: could not confirm the phone left Download Mode (the reboot order was sent; it may still be rebooting).");
                            }
                        }
                        Err(error) => ui.log(
                            &TarFlashMsg::RebootFailed(error.to_string()).render(lang),
                        ),
                    }
                } else {
                    let _ = session.end_session();
                    ui.log(&TarFlashMsg::ManualReboot.render(lang));
                }
            } else {
                // Éxito sin trabajo (todo saltado): nada cambió,
                // no hay nada que reiniciar.
                let _ = session.end_session();
                ui.log(&TarFlashMsg::NothingWritten.render(lang));
            }
        } else {
            // Fallo real: se cierra sin reiniciar.
            let _ = session.end_session();
        }
    }
}
