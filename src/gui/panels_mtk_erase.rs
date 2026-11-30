// Panel de borrado MTK de la GUI (egui): borra una
// partición por nombre (frp, userdata, ...) por la sesión DA
// activa: legacy o XFlash, según el protocolo del chip (la
// selección es por el tipo de sesión, ver
// procedures::erase_partition_any).
//
// Espejo de mtk/da/legacy.rs (erase_partition_any) y de
// mtk/da/backup.rs (backup_partition_to_file): el job repite
// la cadena BROM -> DA1 -> DA2 de panels_mtk.rs
// (run_da_chain) y luego, en este orden: copia de seguridad
// de la partición en disco (raw; userdata solo en sparse y
// solo si se pide la opción, si no se borra sin copia),
// borrado crudo por rango (legacy: FORMAT_CMD 0xD4; XFlash:
// FORMAT 0x010003 del área de usuario — NO es el NandErase
// dedicado 0x64/0x07 de Odin, que solo existe para userdata
// en Samsung Download) y comprobación puntual tras el borrado (se
// releen los primeros 4 KiB y se verifica que están a cero;
// una relectura completa es inviable en particiones de
// varios GB como userdata: solo spot-check). En dry-run no
// se copia ni se borra nada: solo se valida y se anota el
// plan. Todo el trabajo USB que bloquea va por
// GuiApp::spawn_job, nunca en el hilo de UI. JobEvent::Done lo
// manda solo spawn_job al salir del hilo (DoneGuard en
// app.rs): los jobs no lo mandan.

use std::path::Path;
use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::gpt::GptTable;
use crate::core::pmt::PmtTable;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobEvent, JobOutput};
use super::logos::Brand;
use super::theme::{error_text_color, ok_text_color, warning_text_color};
use crate::gui::pickers;
use crate::mtk::da::{
    default_backup_dir, erase_backup_plan, inspect_backup, restore_partition_backup,
    EraseBackupPlan,
};
use crate::core::partition_names::is_userdata_name;
use crate::mtk::procedures::{backup_partition_before_erase, erase_partition_any,
    partition_range, spot_check_partition, BackupBeforeErase, BackupBeforeEraseError,
    MtkEraseMode, SpotCheck};
use crate::mtk::{patch_misc_wipe_data, PatchMiscError, PatchMiscOptions};

use super::panels_adb::{send_block, send_line};
use super::panels_devices::{
    selected_device_in_modes, selected_device_line, show_output,
};
use super::panels_mtk::{
    resolve_mtk_brom_session, run_da_chain, DaChain, DaChainSession,
    MtkEraseModesRequest, MtkEraseRequest, MtkPatchMiscRequest, MtkRestoreRequest,
};


/// MTK: Partition manager — borra una partición por nombre
/// o por modos (Wipe FRP / Wipe data / Wipe FRP and data),
/// con copia de seguridad antes y comprobación puntual
/// después. Sin dry-run pide confirmación en una ventana
/// antes de borrar de verdad. La restauración desde copia
/// vive en la sección de abajo, en el mismo panel. El botón
/// "Patch Misc (recovery wipe)" es otra acción del mismo
/// panel: escribe el BCB boot-recovery --wipe_data en misc
/// (con su copia antes, readback y reinicio en Normal) para
/// que el recovery del propio teléfono formatee la userdata;
/// comparte el patrón de job/salida del borrado (JobOutput::
/// MtkErase, mismo buffer de salida del panel).
pub fn show_mtk_erase(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::MediaTek, "MTK: Partition manager — erase partition");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the erase is only validated and planned, nothing is erased and no backup is taken.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: erasing deletes the partition for real. A backup is taken first (userdata: only the sparse image if its option is on, otherwise no backup); confirmation is required.",
        );
    }
    ui.label("DA file:");
    pickers::da_file_field(ui, &mut app.mtk_state.da_path);
    ui.label("Preloader file (optional, for the EMI blob if the DA needs DRAM config):");
    pickers::open_file_field(
        ui,
        &mut app.mtk_state.preloader_path,
        pickers::BIN_FILTERS,
        None,
    );
    ui.label("Partition to erase:");
    if app.mtk_state.gpt_partition_names.is_empty() {
        ui.text_edit_singleline(&mut app.mtk_state.erase_partition_name);
        ui.label("No GPT/PMT list yet: run \"Read partitions\" in the MTK procedures panel first, or type the name.");
    } else {
        // Nombre pre-rellenado con la lista GPT/PMT que dejó
        // el panel de DA (centinelas MTK-GPT/MTK-PMT).
        let names = app.mtk_state.gpt_partition_names.clone();
        egui::ComboBox::from_label("Partition (from the last GPT/PMT read)")
            .selected_text(app.mtk_state.erase_partition_name.clone())
            .show_ui(ui, |ui| {
                for name in &names {
                    ui.selectable_value(
                        &mut app.mtk_state.erase_partition_name,
                        name.clone(),
                        name.as_str(),
                    );
                }
            });
    }
    if is_userdata_name(&app.mtk_state.erase_partition_name) {
        ui.checkbox(
            &mut app.mtk_state.erase_backup_userdata_sparse,
            "Back up userdata as a sparse image first (optional: only blocks with data are stored)",
        );
        ui.label("Without it, userdata is erased with no backup. The sparse backup is small on disk, but the read still streams the whole partition.");
    }
    if !app.mtk_state.erase_error.is_empty() {
        ui.colored_label(error_text_color(ui.visuals().dark_mode), app.mtk_state.erase_error.clone());
    }
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Erase partition"))
            .clicked()
        {
            mtk_erase_clicked(app);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Wipe FRP"))
            .clicked()
        {
            mtk_erase_modes_clicked(app, MtkEraseMode::Frp);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Wipe data"))
            .clicked()
        {
            mtk_erase_modes_clicked(app, MtkEraseMode::Userdata);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Wipe FRP and data"))
            .clicked()
        {
            mtk_erase_modes_clicked(app, MtkEraseMode::FrpAndUserdata);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Patch Misc (recovery wipe)"))
            .clicked()
        {
            mtk_patch_misc_clicked(app);
        }
    });
    ui.label("Patch Misc writes the boot-recovery BCB (--wipe_data) into misc and reboots: the phone's own recovery then formats userdata. A backup of misc is taken first; the wipe itself is not confirmed by this tool.");
    show_mtk_erase_confirm_window(app, ui);
    show_mtk_erase_modes_confirm_window(app, ui);
    show_mtk_patch_misc_confirm_window(app, ui);
    show_output(ui, &app.mtk_state.erase_output, app.is_busy());
    show_mtk_restore_section(app, ui);
}

/// Restaura una partición desde una copia .bin (raw o sparse)
/// en el mismo panel: la partición destino sale del sidecar
/// de la copia; si la copia no tiene sidecar, se usa el
/// nombre de partición de arriba. La copia se verifica
/// entera (estructura + SHA-256) antes de escribir nada.
fn show_mtk_restore_section(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.separator();
    ui.heading("MTK: restore partition from backup");
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the backup is only verified and planned, nothing is written to the device.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: restoring writes the backup into the partition for real. The backup is verified (structure + SHA-256) before anything is written, and each 16 MiB chunk is read back and compared.",
        );
    }
    ui.label("Backup file (.bin, raw or sparse):");
    pickers::open_file_field(
        ui,
        &mut app.mtk_state.restore_backup_path,
        pickers::BIN_FILTERS,
        None,
    );
    ui.label("Target partition: from the backup's sidecar (.json next to the .bin); without a sidecar, the partition name above is used.");
    if !app.mtk_state.restore_error.is_empty() {
        ui.colored_label(error_text_color(ui.visuals().dark_mode), app.mtk_state.restore_error.clone());
    }
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Restore backup"))
        .clicked()
    {
        mtk_restore_clicked(app);
    }
    show_mtk_restore_confirm_window(app, ui);
    show_output(ui, &app.mtk_state.restore_output, app.is_busy());
}

/// Valida en el hilo de UI la petición de restauración
/// (equipo en BROM/Preloader, fichero DA, copia .bin) e
/// inspecciona la copia (sidecar + formato + tamaño +
/// SHA-256, sin leerla entera) para la ventana de
/// confirmación. Lanza el job (directo en dry-run, con
/// confirmación si escribe de verdad).
fn mtk_restore_clicked(app: &mut GuiApp) {
    app.mtk_state.restore_error.clear();
    // Sin equipo seleccionado no se falla: el job espera a que
    // aparezca el puerto MTK (ver resolve_mtk_brom_session).
    let device = selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
    let da_path = app.mtk_state.da_path.trim().to_string();
    if da_path.is_empty() {
        app.mtk_state.restore_error = "DA file path is empty.".to_string();
        return;
    }
    let backup_path = app.mtk_state.restore_backup_path.trim().to_string();
    if backup_path.is_empty() {
        app.mtk_state.restore_error = "Backup file path is empty.".to_string();
        return;
    }
    let inspection = match inspect_backup(std::path::Path::new(&backup_path)) {
        Ok(inspection) => inspection,
        Err(error) => {
            app.mtk_state.restore_error = format!("Cannot inspect the backup: {error}");
            return;
        }
    };
    // La partición destino: del sidecar si lo hay, si no del
    // campo de arriba (puede quedar vacío: el job lo rechaza
    // con un error claro antes de escribir nada).
    let partition_name = inspection
        .partition
        .clone()
        .unwrap_or_else(|| app.mtk_state.erase_partition_name.trim().to_string());
    let request = MtkRestoreRequest {
        da_path,
        preloader_path: app.mtk_state.preloader_path.trim().to_string(),
        auth_path: app.mtk_state.auth_path.trim().to_string(),
        sla_key_path: app.mtk_state.sla_key_path.trim().to_string(),
        backup_path,
        partition_name,
    };
    app.mtk_state.restore_inspection = Some(inspection);
    if app.dry_run {
        launch_mtk_restore_job(app, device, request);
    } else {
        app.pin_confirm_device(device.as_ref());
        app.mtk_state.restore_pending = Some(request);
        app.mtk_state.confirm_mtk_restore = true;
    }
}

/// Ventana de confirmación de la restauración real. La
/// decisión se recoge en variables locales y el job se lanza
/// fuera de la ventana, para no prestar `app` dentro de su
/// propio cierre.
fn show_mtk_restore_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.mtk_state.confirm_mtk_restore {
        return;
    }
    let Some(request) = app.mtk_state.restore_pending.clone() else {
        app.mtk_state.confirm_mtk_restore = false;
        app.clear_confirm_device();
        return;
    };
    let inspection = app.mtk_state.restore_inspection.clone();
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-mtk-restore")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm MTK restore");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes the backup into the partition for real.",
            );
            if request.partition_name.is_empty() {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "Target partition: unknown (the backup has no sidecar and no partition name was given).",
                );
            } else {
                ui.label(format!("Partition: {}", request.partition_name));
            }
            match &inspection {
                Some(inspection) => {
                    ui.label(format!("Backup: {}", inspection.display()));
                }
                None => {
                    ui.label("Backup: could not be inspected.");
                }
            }
            ui.label("The backup is verified in full (structure + SHA-256 against the sidecar) before anything is written; the size must match the partition exactly. Each 16 MiB chunk is read back and compared after writing.");
            ui.horizontal(|ui| {
                if ui.button("Restore for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.mtk_state.confirm_mtk_restore = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana (si lo
        // había: sin equipo el job espera a que aparezca el
        // puerto); si la selección cambió, se rechaza sin
        // ejecutar nada.
        match app.resolve_pinned_device_in_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) {
            Ok(device) => launch_mtk_restore_job(app, device, request),
            Err(message) => {
                app.mtk_state.restore_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de restauración MTK (hilo de trabajo, nunca UI).
fn launch_mtk_restore_job(app: &mut GuiApp, device: Option<UsbDevice>, request: MtkRestoreRequest) {
    app.mtk_state.restore_pending = None;
    let dry_run = app.dry_run;
    app.spawn_job(
        "MTK restore partition",
        JobOutput::MtkRestore,
        move |tx| {
            mtk_restore_job(&tx, device, request, dry_run);
        },
    );
}

/// Trabajo del job de restauración MTK (hilo de trabajo,
/// nunca UI): cadena DA y restauración por
/// restore_partition_backup (verificación previa en el host,
/// escritura por tramos con readback por tramo). En dry-run
/// solo se valida y se anota el plan: no se escribe nada.
fn mtk_restore_job(
    tx: &Sender<JobEvent>,
    selected: Option<UsbDevice>,
    request: MtkRestoreRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", &request.auth_path, &request.sla_key_path)
    else {
        return;
    };
    // La restauración solo existe en legacy (escribe por
    // DaSession): con una sesión XFlash se aborta con un
    // mensaje claro, sin escribir nada (y se termina la
    // sesión, para no dejar el equipo en modo DA).
    let Some(legacy) = chain.session.as_legacy_mut() else {
        send_line(
            tx,
            "Restore is not supported on XFlash sessions (legacy DA only).",
        );
        finish_chain(tx, chain);
        return;
    };
    legacy.set_dry_run(dry_run);
    if dry_run {
        send_line(
            tx,
            "DRY-RUN enabled: the backup is only verified and planned, nothing is written.",
        );
    }
    let name = if request.partition_name.trim().is_empty() {
        None
    } else {
        Some(request.partition_name.as_str())
    };
    match restore_partition_backup(
        legacy,
        std::path::Path::new(&request.backup_path),
        name,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        dry_run,
    ) {
        Ok(report) => {
            if dry_run {
                send_line(tx, &format!("Dry-run OK (nothing written): {}", report.display()));
            } else {
                send_line(tx, &report.display());
            }
        }
        Err(error) => {
            send_line(
                tx,
                &format!("Could not restore the backup: {error}. Nothing was written."),
            );
        }
    }
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
}

/// Valida en el hilo de UI la petición de borrado (equipo en
/// BROM/Preloader, fichero DA, nombre no vacío) y lanza el
/// job (directo en dry-run, con confirmación si borra de
/// verdad). El nombre es el del campo del panel.
fn mtk_erase_clicked(app: &mut GuiApp) {
    app.mtk_state.erase_error.clear();
    let name = app.mtk_state.erase_partition_name.trim().to_string();
    if name.is_empty() {
        app.mtk_state.erase_error = "Partition name is empty.".to_string();
        return;
    }
    // Sin equipo seleccionado no se falla: el job espera a que
    // aparezca el puerto MTK (ver resolve_mtk_brom_session).
    let device = selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
    let da_path = app.mtk_state.da_path.trim().to_string();
    if da_path.is_empty() {
        app.mtk_state.erase_error = "DA file path is empty.".to_string();
        return;
    }
    let request = MtkEraseRequest {
        da_path,
        preloader_path: app.mtk_state.preloader_path.trim().to_string(),
        auth_path: app.mtk_state.auth_path.trim().to_string(),
        sla_key_path: app.mtk_state.sla_key_path.trim().to_string(),
        partition_name: name,
        backup_userdata_sparse: app.mtk_state.erase_backup_userdata_sparse,
    };
    if app.dry_run {
        launch_mtk_erase_job(app, device, request);
    } else {
        app.pin_confirm_device(device.as_ref());
        app.mtk_state.erase_pending = Some(request);
        app.mtk_state.confirm_mtk_erase = true;
    }
}

/// Ventana de confirmación del borrado real. La decisión se
/// recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
/// Con userdata se avisa además del factory reset.
fn show_mtk_erase_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.mtk_state.confirm_mtk_erase {
        return;
    }
    let Some(request) = app.mtk_state.erase_pending.clone() else {
        app.mtk_state.confirm_mtk_erase = false;
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-mtk-erase")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm MTK erase");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This erases the partition for real.",
            );
            ui.label(format!("Partition: {}", request.partition_name));
            match erase_backup_plan(&request.partition_name, request.backup_userdata_sparse) {
                EraseBackupPlan::Raw => {
                    ui.label("Backup: the full partition is saved first.");
                }
                EraseBackupPlan::Sparse => {
                    ui.label("Backup: a sparse image of userdata is saved first (only blocks with data).");
                }
                EraseBackupPlan::Skip => {
                    ui.colored_label(
                        warning_text_color(ui.visuals().dark_mode),
                        "Backup: none — userdata will be erased without a backup.",
                    );
                }
            }
            if is_userdata_name(&request.partition_name) {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "Factory reset: ALL user data on the device is lost.",
                );
            }
            ui.label("The address and size are resolved from the GPT/PMT in the job; after the erase, the first 4 KiB are re-read and checked to be zero (spot-check only: a full readback of a multi-GB partition is not feasible).");
            ui.horizontal(|ui| {
                if ui.button("Erase for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.mtk_state.confirm_mtk_erase = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana (si lo
        // había: sin equipo el job espera a que aparezca el
        // puerto); si la selección cambió, se rechaza sin
        // ejecutar nada.
        match app.resolve_pinned_device_in_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) {
            Ok(device) => launch_mtk_erase_job(app, device, request),
            Err(message) => {
                app.mtk_state.erase_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de borrado MTK (hilo de trabajo, nunca UI).
fn launch_mtk_erase_job(app: &mut GuiApp, device: Option<UsbDevice>, request: MtkEraseRequest) {
    app.mtk_state.erase_pending = None;
    let dry_run = app.dry_run;
    app.spawn_job("MTK erase partition", JobOutput::MtkErase, move |tx| {
        mtk_erase_job(&tx, device, request, dry_run);
    });
}

/// Valida en el hilo de UI la petición de Patch Misc
/// (equipo en BROM/Preloader, fichero DA) y lanza el job
/// (directo en dry-run, con confirmación si escribe de
/// verdad). La partición es siempre `misc`: el job la
/// resuelve en la GPT/PMT del equipo. Espejo de
/// mtk_erase_clicked, mismo embudo.
fn mtk_patch_misc_clicked(app: &mut GuiApp) {
    app.mtk_state.erase_error.clear();
    // Sin equipo seleccionado no se falla: el job espera a que
    // aparezca el puerto MTK (ver resolve_mtk_brom_session).
    let device = selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
    let da_path = app.mtk_state.da_path.trim().to_string();
    if da_path.is_empty() {
        app.mtk_state.erase_error = "DA file path is empty.".to_string();
        return;
    }
    let request = MtkPatchMiscRequest {
        da_path,
        preloader_path: app.mtk_state.preloader_path.trim().to_string(),
        auth_path: app.mtk_state.auth_path.trim().to_string(),
        sla_key_path: app.mtk_state.sla_key_path.trim().to_string(),
    };
    if app.dry_run {
        launch_mtk_patch_misc_job(app, device, request);
    } else {
        app.pin_confirm_device(device.as_ref());
        app.mtk_state.patch_misc_pending = Some(request);
        app.mtk_state.confirm_mtk_patch_misc = true;
    }
}

/// Ventana de confirmación de Patch Misc. La decisión se
/// recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
/// Avisa de que el formateo lo hace el recovery del propio
/// teléfono (la herramienta no lo confirma) y de que si el
/// readback no coincide el teléfono NO se reinicia.
fn show_mtk_patch_misc_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.mtk_state.confirm_mtk_patch_misc {
        return;
    }
    let Some(request) = app.mtk_state.patch_misc_pending.clone() else {
        app.mtk_state.confirm_mtk_patch_misc = false;
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-mtk-patch-misc")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm MTK Patch Misc");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes the BCB (boot-recovery --wipe_data) into misc for real and reboots the phone.",
            );
            ui.label("Partition: misc (resolved from the GPT/PMT in the job; it must be at least 1088 bytes).");
            ui.label("Backup: the full misc partition is saved first.");
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "Factory reset: the phone should enter recovery and wipe userdata — ALL user data on the device is lost.",
            );
            ui.label("The wipe itself is NOT confirmed by this tool: after the reboot the phone leaves DA mode and the format happens in recovery, unseen. Check that the phone enters recovery and formats userdata. If the readback does not match what was written, the phone is NOT rebooted: restore the misc backup first.");
            ui.horizontal(|ui| {
                if ui.button("Patch Misc for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.mtk_state.confirm_mtk_patch_misc = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana (si lo
        // había: sin equipo el job espera a que aparezca el
        // puerto); si la selección cambió, se rechaza sin
        // ejecutar nada.
        match app.resolve_pinned_device_in_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) {
            Ok(device) => launch_mtk_patch_misc_job(app, device, request),
            Err(message) => {
                app.mtk_state.erase_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de Patch Misc MTK (hilo de trabajo, nunca
/// UI). Misma salida que el borrado (JobOutput::MtkErase):
/// el panel muestra un solo "Output:" y solo corre un job
/// a la vez, así que no hace falta otra variante ni otro
/// buffer.
fn launch_mtk_patch_misc_job(
    app: &mut GuiApp,
    device: Option<UsbDevice>,
    request: MtkPatchMiscRequest,
) {
    app.mtk_state.patch_misc_pending = None;
    let dry_run = app.dry_run;
    app.spawn_job("MTK patch misc", JobOutput::MtkErase, move |tx| {
        mtk_patch_misc_job(&tx, device, request, dry_run);
    });
}

/// Trabajo del job de Patch Misc MTK (hilo de trabajo, nunca
/// UI): cadena DA y flujo patch_misc_wipe_data (backup de
/// `misc` → escribir el BCB de 1088 B en el offset 0 →
/// readback → reinicio en modo Normal). En dry-run no se
/// copia, no se escribe, no se relee ni se reinicia nada:
/// solo se valida y se anota el plan.
///
/// El flujo ya reinicia el teléfono por dentro cuando tiene
/// éxito en vivo (session.finish() dentro de
/// patch_misc_wipe_data), así que en ese caso NO se llama a
/// finish_chain: un segundo FINISH mandaría el comando a una
/// sesión ya cerrada y ensuciaría la salida con un error
/// falso. En dry-run sí se termina la cadena como los demás
/// jobs (el finish en dry-run no escribe nada: solo cierra
/// la sesión DA). Y en error se termina solo si el flujo
/// abortó antes de verificar nada (Aborted: nada escrito
/// que restaurar, como el borrado al fallar); con
/// ReadbackMismatch o RebootFailed NO se reinicia: el
/// primero lo prohíbe el propio error (restaurar el backup
/// de `misc` y NO reiniciar) y el segundo ya intentó
/// reiniciar y pide reiniciar a mano.
fn mtk_patch_misc_job(
    tx: &Sender<JobEvent>,
    selected: Option<UsbDevice>,
    request: MtkPatchMiscRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", &request.auth_path, &request.sla_key_path)
    else {
        return;
    };
    if dry_run {
        send_line(
            tx,
            "DRY-RUN enabled: nothing is written, read back or rebooted; no backup is taken.",
        );
    }
    let backup_dir = if dry_run {
        None
    } else {
        match default_backup_dir("partition-backups") {
            Ok(dir) => Some(dir),
            Err(error) => {
                send_line(tx, &format!("Patch Misc aborted: cannot locate backup dir: {error}"));
                finish_chain(tx, chain);
                return;
            }
        }
    };
    let options = PatchMiscOptions {
        backup_dir,
        dry_run,
        hw_code: chain.hw_code,
    };
    match patch_misc_wipe_data(
        &mut chain.session,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        &options,
    ) {
        Ok(outcome) => {
            for line in &outcome.log {
                send_line(tx, line);
            }
            if dry_run {
                send_line(tx, "Dry-run plan:");
                send_block(tx, &chain.session.dry_run_plan());
                finish_chain(tx, chain);
            }
            // En vivo no hay finish_chain: el flujo ya
            // reinició el teléfono (ver el comentario de
            // arriba); la sesión se suelta sin más.
        }
        Err(error) => {
            send_line(tx, &format!("Patch Misc failed: {error}"));
            match error {
                PatchMiscError::Aborted(_) => {
                    // Nada verificado escrito: se cierra la
                    // sesión como los demás jobs al fallar.
                    finish_chain(tx, chain);
                }
                PatchMiscError::ReadbackMismatch(_) | PatchMiscError::RebootFailed(_) => {
                    // NO reiniciar (ver el comentario de
                    // arriba): la sesión se deja sin terminar
                    // y el teléfono sigue en modo DA hasta que
                    // se restaure el backup de misc o se
                    // reinicie a mano, según diga el error.
                    send_line(
                        tx,
                        "DA session left open: the phone is still in DA mode. Follow the instruction above before rebooting it.",
                    );
                }
            }
        }
    }
}

/// Valida en el hilo de UI la petición de borrado por modos
/// (equipo en BROM/Preloader, fichero DA) y lanza el job
/// (directo en dry-run, con confirmación si borra de
/// verdad). El conjunto "Wipe data" es el del dispositivo
/// del catálogo elegido (None = valor por defecto, solo
/// userdata); el plan exacto se resuelve en el job contra la
/// tabla del equipo. pub(crate): la usa también el panel de
/// procedimientos (sus botones de borrado).
pub(crate) fn mtk_erase_modes_clicked(app: &mut GuiApp, mode: MtkEraseMode) {
    app.mtk_state.erase_error.clear();
    // Sin equipo seleccionado no se falla: el job espera a que
    // aparezca el puerto MTK (ver resolve_mtk_brom_session).
    let device = selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
    let da_path = app.mtk_state.da_path.trim().to_string();
    if da_path.is_empty() {
        app.mtk_state.erase_error = "DA file path is empty.".to_string();
        return;
    }
    let catalog_device = app.mtk_state.catalog_device.clone();
    let request = MtkEraseModesRequest {
        da_path,
        preloader_path: app.mtk_state.preloader_path.trim().to_string(),
        auth_path: app.mtk_state.auth_path.trim().to_string(),
        sla_key_path: app.mtk_state.sla_key_path.trim().to_string(),
        mode,
        catalog_set: catalog_device
            .as_ref()
            .and_then(|device| device.wipe_data_partitions.clone()),
        device_label: catalog_device
            .as_ref()
            .map(|device| device.detail())
            .unwrap_or_default(),
        backup_userdata_sparse: app.mtk_state.erase_backup_userdata_sparse,
    };
    if app.dry_run {
        launch_mtk_erase_modes_job(app, device, request);
    } else {
        app.pin_confirm_device(device.as_ref());
        app.mtk_state.erase_modes_pending = Some(request);
        app.mtk_state.confirm_mtk_erase_modes = true;
    }
}

/// Ventana de confirmación del borrado por modos. Muestra el
/// plan que se propone borrar (modo + conjunto del modelo o
/// valor por defecto + backup por partición) y avisa del
/// factory reset si userdata está en el plan. La tabla del
/// equipo se comprueba en el job: las particiones del
/// conjunto que no estén en ella se saltan con aviso. La
/// decisión se recoge en variables locales y el job se lanza
/// fuera de la ventana, para no prestar `app` dentro de su
/// propio cierre.
fn show_mtk_erase_modes_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.mtk_state.confirm_mtk_erase_modes {
        return;
    }
    let Some(request) = app.mtk_state.erase_modes_pending.clone() else {
        app.mtk_state.confirm_mtk_erase_modes = false;
        app.clear_confirm_device();
        return;
    };
    let (proposed, confirmed) = request
        .mode
        .proposed_list(request.catalog_set.as_deref());
    let has_userdata = proposed.iter().any(|name| is_userdata_name(name));
    let device_line = app.confirm_device_label();
    let mut confirmed_button = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-mtk-wipe")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm MTK wipe");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This erases the partitions for real.",
            );
            ui.label(format!("Mode: {}", request.mode.label()));
            if request.device_label.is_empty() {
                ui.label("Device: no catalog device selected (default wipe set).");
            } else {
                ui.label(format!("Device: {}", request.device_label));
            }
            ui.label(format!(
                "Partitions to erase (in order): {}",
                proposed.join(", ")
            ));
            if confirmed {
                ui.label("Wipe data set confirmed by the model's catalog entry (recovery).");
            } else if matches!(
                request.mode,
                MtkEraseMode::Userdata | MtkEraseMode::FrpAndUserdata
            ) {
                ui.label("Wipe data set is the default (userdata only): the model has no curated set yet.");
            }
            for name in &proposed {
                match erase_backup_plan(name, request.backup_userdata_sparse) {
                    EraseBackupPlan::Raw => {
                        ui.label(format!("Backup: the full {name} partition is saved first."));
                    }
                    EraseBackupPlan::Sparse => {
                        ui.label("Backup: a sparse image of userdata is saved first (only blocks with data).");
                    }
                    EraseBackupPlan::Skip => {
                        ui.colored_label(
                            warning_text_color(ui.visuals().dark_mode),
                            "Backup: none — userdata will be erased without a backup.",
                        );
                    }
                }
            }
            if has_userdata {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "Factory reset: ALL user data on the device is lost.",
                );
            }
            ui.label("The addresses and sizes are resolved from the GPT/PMT in the job; partitions of the set that are not in the phone's table are skipped with a warning. After each erase, the first 4 KiB are re-read and checked to be zero (spot-check only: a full readback of a multi-GB partition is not feasible).");
            ui.horizontal(|ui| {
                if ui.button("Erase for real").clicked() {
                    confirmed_button = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed_button || cancelled || response.should_close();
    if closing {
        app.mtk_state.confirm_mtk_erase_modes = false;
    }
    if confirmed_button {
        // El equipo es el fijado al abrir la ventana (si lo
        // había: sin equipo el job espera a que aparezca el
        // puerto); si la selección cambió, se rechaza sin
        // ejecutar nada.
        match app.resolve_pinned_device_in_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) {
            Ok(device) => launch_mtk_erase_modes_job(app, device, request),
            Err(message) => {
                app.mtk_state.erase_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de borrado MTK por modos (hilo de trabajo,
/// nunca UI).
fn launch_mtk_erase_modes_job(
    app: &mut GuiApp,
    device: Option<UsbDevice>,
    request: MtkEraseModesRequest,
) {
    app.mtk_state.erase_modes_pending = None;
    let dry_run = app.dry_run;
    let label = format!("MTK {}", request.mode.label());
    app.spawn_job(&label, JobOutput::MtkErase, move |tx| {
        mtk_erase_modes_job(&tx, device, request, dry_run);
    });
}

/// (dirección, tamaño) de la partición, para el log y el

/// Termina la sesión DA2 (hilo de trabajo): lo que repiten
/// todos los jobs de borrado al salir, también al cancelar.
fn finish_chain(tx: &Sender<JobEvent>, mut chain: DaChain) {
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
}

/// Fase 1 del borrado en dos fases: copia de seguridad de
/// una partición antes de borrarla. Envoltorio de
/// procedures::backup_partition_before_erase, que hace el
/// trabajo; aquí solo se anota el plan en inglés. Devuelve
/// Ok(Some(resumen)) si se guardó copia, Ok(None) si no
/// tocaba copia (userdata sin sparse) o si solo se anotó el
/// plan (dry-run), y Err(motivo) si la copia falló: el
/// llamador cancela el borrado. `dir` es None en dry-run
/// (no se copia nada).
fn backup_partition_for_erase(
    tx: &Sender<JobEvent>,
    session: &mut DaChainSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
    sparse_userdata: bool,
    dir: Option<&Path>,
    dry_run: bool,
    hw_code: Option<u16>,
) -> Result<Option<String>, String> {
    match backup_partition_before_erase(
        session, name, sparse_userdata, gpt, pmt, dir, dry_run, hw_code,
    ) {
        Ok(BackupBeforeErase::Skipped) => {
            if dry_run {
                send_line(
                    tx,
                    "Backup plan: none for userdata (sparse backup not requested).",
                );
            } else {
                send_line(
                    tx,
                    "userdata backup skipped (sparse backup not requested): erasing userdata without a backup.",
                );
            }
            Ok(None)
        }
        Ok(BackupBeforeErase::RawPlanned) => {
            send_line(tx, "Backup plan: full raw backup of the partition.");
            Ok(None)
        }
        Ok(BackupBeforeErase::SparsePlanned) => {
            send_line(
                tx,
                "Backup plan: sparse image of userdata (only blocks with data).",
            );
            Ok(None)
        }
        Ok(BackupBeforeErase::Saved(info)) => Ok(Some(info)),
        Err(BackupBeforeEraseError::NoDir) => Err("no backup dir".to_string()),
        Err(BackupBeforeEraseError::Failed(error)) => Err(error),
    }
}


/// Fase 2 del borrado en dos fases: borra una partición por
/// erase_partition_any (legacy o XFlash según la sesión
/// activa) y hace la comprobación puntual (se releen los
/// primeros 4 KiB y se verifica que están a cero; una
/// relectura completa es inviable en particiones de varios
/// GB como userdata). En dry-run solo la planea (sin
/// spot-check). Err si el borrado falló; el spot-check
/// fallido solo es un aviso en el log, no un error.
fn erase_partition_with_spot_check(
    tx: &Sender<JobEvent>,
    session: &mut DaChainSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
    address: u64,
    dry_run: bool,
) -> Result<(), String> {
    erase_partition_any(session, name, gpt, pmt).map_err(|error| error.to_string())?;
    if dry_run {
        return Ok(());
    }
    send_line(tx, &format!("Partition {name} erased."));
    match spot_check_partition(session, address) {
        SpotCheck::Ok => {
            send_line(tx, "Spot-check OK: the first 4 KiB read back as zero.");
        }
        SpotCheck::NotZero => {
            send_line(
                tx,
                "WARNING: spot-check FAILED: the first 4 KiB are not all zero after the erase.",
            );
        }
        SpotCheck::ReadFailed(error) => {
            send_line(tx, &format!("Spot-check read failed: {error}"));
        }
        SpotCheck::AddressTooBig => {
            send_line(
                tx,
                "Spot-check skipped: partition address does not fit in u32.",
            );
        }
    }
    Ok(())
}

/// Trabajo del job de borrado MTK (hilo de trabajo, nunca
/// UI): cadena DA, copia de seguridad de la partición en
/// disco (raw; userdata en sparse si se pidió la opción y
/// sin copia si no), borrado por erase_partition_any y
/// comprobación puntual tras el borrado. En dry-run no se
/// copia ni se borra nada: solo se valida y se anota el plan.
fn mtk_erase_job(tx: &Sender<JobEvent>, selected: Option<UsbDevice>, request: MtkEraseRequest, dry_run: bool) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", &request.auth_path, &request.sla_key_path)
    else {
        return;
    };
    chain.session.set_dry_run(dry_run);
    if dry_run {
        send_line(
            tx,
            "DRY-RUN enabled: nothing is erased and no backup is taken.",
        );
    }
    let name = request.partition_name.as_str();
    let Some((address, size)) = partition_range(chain.gpt.as_ref(), chain.pmt.as_ref(), name) else {
        send_line(
            tx,
            &format!("Partition {name} not found in the GPT/PMT tables."),
        );
        finish_chain(tx, chain);
        return;
    };
    send_line(
        tx,
        &format!("Erasing partition {name} at 0x{address:x} ({size} bytes)."),
    );
    // Copia de seguridad antes de borrar (en vivo): si
    // falla, el borrado se cancela. Userdata solo se
    // copia en sparse y solo si se pidió la opción.
    let backup_dir = if dry_run {
        None
    } else {
        match default_backup_dir("partition-backups") {
            Ok(dir) => Some(dir),
            Err(error) => {
                send_line(tx, &format!("Erase aborted: cannot locate backup dir: {error}"));
                finish_chain(tx, chain);
                return;
            }
        }
    };
    match backup_partition_for_erase(
        tx,
        &mut chain.session,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        name,
        request.backup_userdata_sparse,
        backup_dir.as_deref(),
        dry_run,
        chain.hw_code,
    ) {
        Ok(Some(info)) => send_line(tx, &format!("Partition backup saved: {info}")),
        Ok(None) => {}
        Err(error) => {
            send_line(
                tx,
                &format!("Erase aborted: the backup failed: {error}. Nothing was erased."),
            );
            finish_chain(tx, chain);
            return;
        }
    }
    match erase_partition_with_spot_check(
        tx,
        &mut chain.session,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        name,
        address,
        dry_run,
    ) {
        Ok(()) => {
            if dry_run {
                send_line(tx, "Dry-run plan:");
                send_block(tx, &chain.session.dry_run_plan());
            }
        }
        Err(error) => send_line(tx, &format!("Could not erase partition {name}: {error}")),
    }
    finish_chain(tx, chain);
}

/// Trabajo del job de borrado MTK por modos (hilo de
/// trabajo, nunca UI): cadena DA y, en una sola sesión, el
/// plan del modo (modo + conjunto del modelo del catálogo +
/// tabla del equipo) en DOS fases: primero la copia de
/// seguridad de TODAS las particiones del plan (si una
/// falla, no se borra nada) y luego el borrado en orden (FRP
/// primero, userdata la última), con spot-check por
/// partición. Si un borrado falla, se para el resto del
/// plan. En dry-run no se copia ni se borra nada: solo se
/// valida y se anota el plan.
fn mtk_erase_modes_job(
    tx: &Sender<JobEvent>,
    selected: Option<UsbDevice>,
    request: MtkEraseModesRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", &request.auth_path, &request.sla_key_path)
    else {
        return;
    };
    chain.session.set_dry_run(dry_run);
    if dry_run {
        send_line(
            tx,
            "DRY-RUN enabled: nothing is erased and no backup is taken.",
        );
    }
    // El plan: modo + conjunto del modelo, resuelto contra
    // la tabla leída del equipo (solo confirma existencia).
    let (to_erase, missing, confirmed) = request.mode.erase_list(
        request.catalog_set.as_deref(),
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
    );
    send_line(tx, &format!("Mode: {}", request.mode.label()));
    if !request.device_label.is_empty() {
        send_line(tx, &format!("Device: {}", request.device_label));
    }
    if confirmed {
        send_line(
            tx,
            "Wipe data set confirmed by the model's catalog entry (recovery).",
        );
    } else if matches!(
        request.mode,
        MtkEraseMode::Userdata | MtkEraseMode::FrpAndUserdata
    ) {
        send_line(
            tx,
            "Wipe data set is the default (userdata only): the model has no curated set yet.",
        );
    }
    if !missing.is_empty() {
        send_line(
            tx,
            &format!(
                "Partitions of the set not found in the phone's table (skipped): {}",
                missing.join(", ")
            ),
        );
    }
    if to_erase.is_empty() {
        send_line(
            tx,
            "Nothing to erase: no partition of the plan is in the phone's table.",
        );
        finish_chain(tx, chain);
        return;
    }
    send_line(
        tx,
        &format!("Partitions to erase (in order): {}", to_erase.join(", ")),
    );
    let backup_dir = if dry_run {
        None
    } else {
        match default_backup_dir("partition-backups") {
            Ok(dir) => Some(dir),
            Err(error) => {
                send_line(tx, &format!("Erase aborted: cannot locate backup dir: {error}"));
                finish_chain(tx, chain);
                return;
            }
        }
    };
    // Fase 1: copias de todas las particiones del plan. Si
    // una falla, no se borra nada.
    for name in &to_erase {
        match backup_partition_for_erase(
            tx,
            &mut chain.session,
            chain.gpt.as_ref(),
            chain.pmt.as_ref(),
            name,
            request.backup_userdata_sparse,
            backup_dir.as_deref(),
            dry_run,
            chain.hw_code,
        ) {
            Ok(Some(info)) => send_line(tx, &format!("Partition backup saved: {info}")),
            Ok(None) => {}
            Err(error) => {
                send_line(
                    tx,
                    &format!(
                        "Erase aborted: the backup of {name} failed: {error}. Nothing was erased."
                    ),
                );
                finish_chain(tx, chain);
                return;
            }
        }
    }
    // Fase 2: borrado en orden, con spot-check por
    // partición. Si uno falla, se para el resto del plan.
    for name in &to_erase {
        let Some((address, size)) = partition_range(chain.gpt.as_ref(), chain.pmt.as_ref(), name)
        else {
            send_line(
                tx,
                &format!("Partition {name} not found in the GPT/PMT tables; stopping the plan."),
            );
            finish_chain(tx, chain);
            return;
        };
        send_line(
            tx,
            &format!("Erasing partition {name} at 0x{address:x} ({size} bytes)."),
        );
        if let Err(error) = erase_partition_with_spot_check(
            tx,
            &mut chain.session,
            chain.gpt.as_ref(),
            chain.pmt.as_ref(),
            name,
            address,
            dry_run,
        ) {
            send_line(
                tx,
                &format!("Could not erase partition {name}: {error}. Stopping the rest of the plan."),
            );
            finish_chain(tx, chain);
            return;
        }
    }
    if dry_run {
        send_line(tx, "Dry-run plan:");
        send_block(tx, &chain.session.dry_run_plan());
    }
    finish_chain(tx, chain);
}
