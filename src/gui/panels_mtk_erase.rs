// Panel de borrado MTK de la GUI (egui): borra una
// partición por nombre (frp, userdata, ...) por la DA legacy.
//
// Espejo de mtk/da/legacy.rs (erase_partition_any) y de
// mtk/da/backup.rs (backup_partition_to_file): el job repite
// la cadena BROM -> DA1 -> DA2 de panels_mtk.rs
// (run_da_chain) y luego, en este orden: copia de seguridad
// de la partición en disco (raw; userdata solo en sparse y
// solo si se pide la opción, si no se borra sin copia),
// borrado crudo por rango
// (FORMAT_CMD 0xD4 — NO es el NandErase dedicado 0x64/0x07
// de Odin, que solo existe para userdata en Samsung
// Download) y comprobación puntual tras el borrado (se
// releen los primeros 4 KiB y se verifica que están a cero;
// una relectura completa es inviable en particiones de
// varios GB como userdata: solo spot-check). En dry-run no
// se copia ni se borra nada: solo se valida y se anota el
// plan. Todo el trabajo USB que bloquea va por
// GuiApp::spawn_job, nunca en el hilo de UI. JOB_DONE lo
// manda solo spawn_job al salir del hilo (DoneGuard en
// app.rs): los jobs no lo mandan.

use std::path::Path;
use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::gpt::{resolve_partition, GptTable};
use crate::core::pmt::PmtTable;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobOutput};
use crate::gui::pickers;
use crate::mtk::da::{
    backup_partition_to_file, backup_partition_to_sparse_file, default_backup_dir,
    erase_backup_plan, inspect_backup, restore_partition_backup, DaSession, EraseBackupPlan,
    USERDATA_PARTITION_NAME, USERDATA_PMT_ALIAS,
};
use crate::mtk::procedures::MtkEraseMode;

use super::panels_adb::{send_block, send_line};
use super::panels_devices::{
    selected_device_in_modes, selected_device_line, show_output,
};
use super::panels_mtk::{
    resolve_mtk_brom_session, run_da_chain, DaChain, MtkEraseModesRequest, MtkEraseRequest,
    MtkRestoreRequest,
};

/// Primeros bytes que se releen tras el borrado para
/// comprobar que la partición quedó a cero (spot-check: una
/// relectura completa de userdata, de varios GB, no es
/// viable).
const ERASE_SPOT_CHECK_LEN: u32 = 4096;

/// MTK: Partition manager — borra una partición por nombre
/// o por modos (Wipe FRP / Wipe data / Wipe FRP and data),
/// con copia de seguridad antes y comprobación puntual
/// después. Sin dry-run pide confirmación en una ventana
/// antes de borrar de verdad. La restauración desde copia
/// vive en la sección de abajo, en el mismo panel.
pub fn show_mtk_erase(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTK: Partition manager — erase partition");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            egui::Color32::LIGHT_GREEN,
            "DRY-RUN enabled: the erase is only validated and planned, nothing is erased and no backup is taken.",
        );
    } else {
        ui.colored_label(
            egui::Color32::YELLOW,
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
    if app
        .mtk_state
        .erase_partition_name
        .trim()
        .eq_ignore_ascii_case(USERDATA_PARTITION_NAME)
    {
        ui.checkbox(
            &mut app.mtk_state.erase_backup_userdata_sparse,
            "Back up userdata as a sparse image first (optional: only blocks with data are stored)",
        );
        ui.label("Without it, userdata is erased with no backup. The sparse backup is small on disk, but the read still streams the whole partition.");
    }
    if !app.mtk_state.erase_error.is_empty() {
        ui.colored_label(egui::Color32::LIGHT_RED, app.mtk_state.erase_error.clone());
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
    });
    show_mtk_erase_confirm_window(app, ui);
    show_mtk_erase_modes_confirm_window(app, ui);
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
            egui::Color32::LIGHT_GREEN,
            "DRY-RUN enabled: the backup is only verified and planned, nothing is written to the device.",
        );
    } else {
        ui.colored_label(
            egui::Color32::YELLOW,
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
        ui.colored_label(egui::Color32::LIGHT_RED, app.mtk_state.restore_error.clone());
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
        backup_path,
        partition_name,
    };
    app.mtk_state.restore_inspection = Some(inspection);
    if app.dry_run {
        launch_mtk_restore_job(app, device, request);
    } else {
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
        return;
    };
    let inspection = app.mtk_state.restore_inspection.clone();
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm MTK restore")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                "This writes the backup into the partition for real.",
            );
            if request.partition_name.is_empty() {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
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
        });
    if confirmed || cancelled || !window_open {
        app.mtk_state.confirm_mtk_restore = false;
    }
    if confirmed {
        let device =
            selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
        launch_mtk_restore_job(app, device, request);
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
    tx: &Sender<String>,
    selected: Option<UsbDevice>,
    request: MtkRestoreRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "")
    else {
        return;
    };
    chain.session.set_dry_run(dry_run);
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
        &mut chain.session,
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
        partition_name: name,
        backup_userdata_sparse: app.mtk_state.erase_backup_userdata_sparse,
    };
    if app.dry_run {
        launch_mtk_erase_job(app, device, request);
    } else {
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
        return;
    };
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm MTK erase")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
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
                        egui::Color32::YELLOW,
                        "Backup: none — userdata will be erased without a backup.",
                    );
                }
            }
            if request
                .partition_name
                .eq_ignore_ascii_case(USERDATA_PARTITION_NAME)
            {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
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
        });
    if confirmed || cancelled || !window_open {
        app.mtk_state.confirm_mtk_erase = false;
    }
    if confirmed {
        let device =
            selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
        launch_mtk_erase_job(app, device, request);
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
        return;
    };
    let (proposed, confirmed) = request
        .mode
        .proposed_list(request.catalog_set.as_deref());
    let has_userdata = proposed.iter().any(|name| {
        name.eq_ignore_ascii_case(USERDATA_PARTITION_NAME)
            || name.eq_ignore_ascii_case(USERDATA_PMT_ALIAS)
    });
    let mut window_open = true;
    let mut confirmed_button = false;
    let mut cancelled = false;
    egui::Window::new("Confirm MTK wipe")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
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
                            egui::Color32::YELLOW,
                            "Backup: none — userdata will be erased without a backup.",
                        );
                    }
                }
            }
            if has_userdata {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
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
        });
    if confirmed_button || cancelled || !window_open {
        app.mtk_state.confirm_mtk_erase_modes = false;
    }
    if confirmed_button {
        let device =
            selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
        launch_mtk_erase_modes_job(app, device, request);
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
/// spot-check: por GPT primero y por PMT si no está en la
/// GPT. None si no está en ninguna tabla.
fn erase_range(
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
) -> Option<(u64, u64)> {
    if let Some(table) = gpt {
        if let Ok(found) = resolve_partition(name, table) {
            return Some(found);
        }
    }
    if let Some(table) = pmt {
        if let Some(partition) = table.find(name) {
            return Some((partition.offset_bytes, partition.size_bytes));
        }
    }
    None
}

/// Termina la sesión DA2 (hilo de trabajo): lo que repiten
/// todos los jobs de borrado al salir, también al cancelar.
fn finish_chain(tx: &Sender<String>, mut chain: DaChain) {
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
}

/// Fase 1 del borrado en dos fases: copia de seguridad de
/// una partición antes de borrarla. Devuelve Ok(Some(resumen))
/// si se guardó copia, Ok(None) si no tocaba copia (userdata
/// sin sparse) o si solo se anotó el plan (dry-run), y
/// Err(motivo) si la copia falló: el llamador cancela el
/// borrado. `dir` es None en dry-run (no se copia nada).
fn backup_partition_for_erase(
    tx: &Sender<String>,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
    sparse_userdata: bool,
    dir: Option<&Path>,
    dry_run: bool,
) -> Result<Option<String>, String> {
    match erase_backup_plan(name, sparse_userdata) {
        EraseBackupPlan::Skip => {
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
        EraseBackupPlan::Raw => {
            if dry_run {
                send_line(tx, "Backup plan: full raw backup of the partition.");
                return Ok(None);
            }
            let Some(dir) = dir else {
                return Err("no backup dir".to_string());
            };
            backup_partition_to_file(session, name, gpt, pmt, dir)
                .map(|info| Some(info.display()))
                .map_err(|error| error.to_string())
        }
        EraseBackupPlan::Sparse => {
            if dry_run {
                send_line(
                    tx,
                    "Backup plan: sparse image of userdata (only blocks with data).",
                );
                return Ok(None);
            }
            let Some(dir) = dir else {
                return Err("no backup dir".to_string());
            };
            backup_partition_to_sparse_file(session, name, gpt, pmt, dir)
                .map(|info| Some(info.display()))
                .map_err(|error| error.to_string())
        }
    }
}

/// Fase 2 del borrado en dos fases: borra una partición por
/// erase_partition_any y hace la comprobación puntual (se
/// releen los primeros 4 KiB y se verifica que están a cero;
/// una relectura completa es inviable en particiones de
/// varios GB como userdata). En dry-run solo la planea (sin
/// spot-check). Err si el borrado falló; el spot-check
/// fallido solo es un aviso en el log, no un error.
fn erase_partition_with_spot_check(
    tx: &Sender<String>,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
    address: u64,
    dry_run: bool,
) -> Result<(), String> {
    session
        .erase_partition_any(name, gpt, pmt)
        .map_err(|error| error.to_string())?;
    if dry_run {
        return Ok(());
    }
    send_line(tx, &format!("Partition {name} erased."));
    match u32::try_from(address) {
        Ok(address32) => match session.read_flash(address32, ERASE_SPOT_CHECK_LEN) {
            Ok(bytes) => {
                if bytes.iter().all(|byte| *byte == 0) {
                    send_line(tx, "Spot-check OK: the first 4 KiB read back as zero.");
                } else {
                    send_line(
                        tx,
                        "WARNING: spot-check FAILED: the first 4 KiB are not all zero after the erase.",
                    );
                }
            }
            Err(error) => {
                send_line(tx, &format!("Spot-check read failed: {error}"));
            }
        },
        Err(_) => {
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
fn mtk_erase_job(tx: &Sender<String>, selected: Option<UsbDevice>, request: MtkEraseRequest, dry_run: bool) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "")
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
    let Some((address, size)) = erase_range(chain.gpt.as_ref(), chain.pmt.as_ref(), name) else {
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
    tx: &Sender<String>,
    selected: Option<UsbDevice>,
    request: MtkEraseModesRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "")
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
        let Some((address, size)) = erase_range(chain.gpt.as_ref(), chain.pmt.as_ref(), name)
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
