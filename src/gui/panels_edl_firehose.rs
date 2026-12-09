// Paneles Firehose (EDL) de la GUI (egui): leer partición,
// programar y borrar.
//
// Espejo de qualcomm::firehose (FirehoseSession::read_partition,
// program, erase): llaman a las MISMAS APIs, pero todo el
// trabajo USB que bloquea va por GuiApp::spawn_job, nunca en
// el hilo de UI. Cada operación es un solo job que abre la
// sesión con open_firehose (panels_edl.rs: Sahara + subida del
// loader, o arranque directo si el programmer ya corre) y
// luego hace su operación. Programar y borrar piden
// confirmación en una ventana antes de escribir de verdad.
// Antes de escribir/borrar, la sesión toma una copia de
// seguridad exacta de la partición (misma convención que
// MTK) y aborta si la copia falla; tras programar, relee y
// compara SHA-256. Las particiones críticas (xbl, abl,
// boot, modem, fsg, fsc, ...) se avisan en el panel y en la
// ventana de confirmación, y el job llama a la variante
// explícita program_critical()/erase_critical() — esa doble
// confirmación es lo que autoriza a la sesión a tocarlas.
// JobEvent::Done lo manda solo spawn_job al salir del hilo (DoneGuard
// en app.rs): los jobs no lo mandan.

use std::sync::mpsc::Sender;

use eframe::egui;

use super::logos::Brand;
use super::theme::{error_text_color, warning_text_color};
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::gui::app::{
    panel_button_enabled, row_button, row_button_enabled, GuiApp, JobEvent, JobOutput,
};
use crate::gui::pickers;
use crate::qualcomm::{
    edl_critical_reason, flash_rawprogram_set, is_critical_edl_partition_name, FirehoseSession,
};

use super::panels_adb::send_line;
use super::panels_devices::{selected_device_in_mode, selected_device_line, show_output};
use super::panels_edl::{firehose_fields, open_firehose, FirehoseProgramRequest};

/// Tamaño máximo de una partición para leerla entera en RAM
/// (read_partition la carga entera): por encima, el panel se
/// niega y pide leer por trozos con read_raw_sectors, que no
/// está cableado aquí.
const MAX_READ_PARTITION_BYTES: u64 = 512 * 1024 * 1024;

/// EDL: lee una partición entera por su etiqueta del GPT y la
/// guarda en un fichero, como FirehoseSession::read_partition.
/// La partición entera queda en RAM: vale para boot o modem,
/// no para userdata (el panel se niega por encima de 512 MiB).
pub fn show_edl_read(app: &mut GuiApp, ui: &mut egui::Ui) {
    app.brand_header(ui, Brand::Qualcomm, "EDL: read partition");
    ui.label(selected_device_line(app));
    ui.label("Reads a whole partition (GPT label) and saves it to a file.");
    firehose_fields(app, ui);
    ui.label("Partition (GPT label, e.g. boot):");
    ui.text_edit_singleline(&mut app.edl_state.read_partition);
    ui.label("Save to file:");
    pickers::save_file_field(
        ui,
        &mut app.edl_state.read_out_path,
        pickers::BIN_FILTERS,
        None,
    );
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "Read partition").clicked() {
        let device = match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => device,
            Err(message) => {
                app.log_line(message);
                return;
            }
        };
        let partition = app.edl_state.read_partition.trim().to_string();
        if partition.is_empty() {
            app.log_line("Partition name is empty.".to_string());
            return;
        }
        let out_path = app.edl_state.read_out_path.trim().to_string();
        if out_path.is_empty() {
            app.log_line("Output file is empty.".to_string());
            return;
        }
        let loader_path = app.edl_state.loader_path.trim().to_string();
        let memory_name = app.edl_state.memory_name.trim().to_string();
        let already_running = app.edl_state.firehose_running;
        let extra_images = app.edl_state.extra_images.trim().to_string();
        let vip_tables_dir = app.edl_state.vip_tables_dir.trim().to_string();
        if !already_running && loader_path.is_empty() {
            app.log_line("Loader path is empty: give the programmer file, or tick \"programmer already running\".".to_string());
            return;
        }
        app.spawn_job("EDL read partition", JobOutput::EdlRead, move |tx| {
            edl_read_job(
                &tx,
                device,
                loader_path,
                memory_name,
                already_running,
                extra_images,
                vip_tables_dir,
                partition,
                out_path,
            );
        });
    }
    show_output(ui, &app.edl_state.read_output, app.is_busy());
}

/// Trabajo del job de lectura (hilo de trabajo, nunca UI).
fn edl_read_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    loader_path: String,
    memory_name: String,
    already_running: bool,
    extra_images: String,
    vip_tables_dir: String,
    partition: String,
    out_path: String,
) {
    let Some(mut session) = open_firehose(
        tx,
        &device,
        &loader_path,
        &memory_name,
        already_running,
        &extra_images,
        &vip_tables_dir,
    ) else {
        return;
    };
    // La partición se resuelve primero para saber su tamaño:
    // leerla entera por encima del tope no cabe en RAM.
    let size = match session.find_partition(&partition) {
        Ok(part) => part.size_bytes(session.sector_size),
        Err(error) => {
            send_line(tx, &format!("Partition \"{partition}\" not found: {error}"));
            return;
        }
    };
    if size > MAX_READ_PARTITION_BYTES {
        send_line(
            tx,
            &format!(
                "Partition \"{partition}\" is {size} bytes (over the {MAX_READ_PARTITION_BYTES} byte limit for a whole-partition read); read it in chunks instead."
            ),
        );
        return;
    }
    match session.read_partition(&partition) {
        Ok(bytes) => match std::fs::write(&out_path, &bytes) {
            Ok(()) => send_line(
                tx,
                &format!(
                    "Partition \"{partition}\" read ({} bytes) and saved to {out_path}.",
                    bytes.len()
                ),
            ),
            Err(error) => send_line(tx, &format!("Could not save {out_path}: {error}")),
        },
        Err(error) => send_line(tx, &format!("Could not read partition: {error}")),
    }
}

/// Enseña en la salida del job la copia de seguridad que la
/// sesión tomó antes de escribir/borrar (o que no tocaba
/// copia, en userdata). Se llama tras un program/erase con
/// éxito; si la operación falló, el propio error ya dice
/// desde dónde restaurar.
fn send_backup_line(tx: &Sender<JobEvent>, session: &FirehoseSession) {
    match session.last_backup() {
        Some(backup) => send_line(
            tx,
            &format!(
                "Backup saved before writing: {} ({} bytes, sha256 {}).",
                backup.path.display(),
                backup.size,
                backup.sha256
            ),
        ),
        None => send_line(
            tx,
            "No backup was taken (userdata is excluded from automatic backups).",
        ),
    }
}

/// EDL: programa una partición desde un fichero, como
/// FirehoseSession::program. Pide confirmación en una ventana
/// antes de escribir de verdad.
pub fn show_edl_program(app: &mut GuiApp, ui: &mut egui::Ui) {
    app.brand_header(ui, Brand::Qualcomm, "EDL: program partition");
    ui.label(selected_device_line(app));
    ui.colored_label(
        warning_text_color(ui.visuals().dark_mode),
        "Programming writes to the device for real. Confirmation is required.",
    );
    firehose_fields(app, ui);
    ui.label("Partition (GPT label, e.g. boot):");
    ui.text_edit_singleline(&mut app.edl_state.program_partition);
    if let Some(reason) = edl_critical_reason(app.edl_state.program_partition.trim()) {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            format!(
                "CRITICAL partition: {reason} A backup of the current contents is taken automatically before writing, and the confirmation window will ask again."
            ),
        );
    }
    ui.label("Image file:");
    pickers::open_file_field(
        ui,
        &mut app.edl_state.program_path,
        pickers::BIN_FILTERS,
        None,
    );
    if !app.edl_state.program_error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.edl_state.program_error.clone(),
        );
    }
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "Program").clicked() {
        app.edl_state.program_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => device,
            Err(message) => {
                app.edl_state.program_error = message;
                return;
            }
        };
        let partition = app.edl_state.program_partition.trim().to_string();
        if partition.is_empty() {
            app.edl_state.program_error =
                "Partition name is empty: use a GPT label (e.g. boot).".to_string();
            return;
        }
        let path = app.edl_state.program_path.trim().to_string();
        if path.is_empty() {
            app.edl_state.program_error = "Image file is empty.".to_string();
            return;
        }
        let loader_path = app.edl_state.loader_path.trim().to_string();
        if !app.edl_state.firehose_running && loader_path.is_empty() {
            app.edl_state.program_error =
                "Loader path is empty: give the programmer file, or tick \"programmer already running\".".to_string();
            return;
        }
        let request = FirehoseProgramRequest { partition, path };
        app.pin_confirm_device(Some(&device));
        app.edl_state.program_pending = Some(request);
        app.edl_state.confirm_program = true;
    }
    show_program_confirm_window(app, ui);
    show_output(ui, &app.edl_state.program_output, app.is_busy());
}

/// Ventana de confirmación del programado real. La decisión se
/// recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_program_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.edl_state.confirm_program {
        return;
    }
    let Some(request) = app.edl_state.program_pending.clone() else {
        app.edl_state.confirm_program = false;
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
    let response = egui::Modal::new(egui::Id::unique("confirm-firehose-program")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Firehose program");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes to the device for real.",
            );
            ui.label(format!("Partition: {}", request.partition));
            ui.label(format!("File: {}", request.path));
            if let Some(reason) = edl_critical_reason(&request.partition) {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    format!(
                        "CRITICAL partition: {reason} Confirming here is the second confirmation; the first was the Program button."
                    ),
                );
            }
            ui.label("A backup of the current contents is taken automatically before writing; its path is shown in the job output.");
            ui.horizontal(|ui| {
                if row_button(ui, "Program for real").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.edl_state.confirm_program = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::Edl) {
            Ok(device) => launch_program_job(app, device, request),
            Err(message) => {
                app.edl_state.program_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de programar (hilo de trabajo, nunca UI).
fn launch_program_job(app: &mut GuiApp, device: UsbDevice, request: FirehoseProgramRequest) {
    app.edl_state.program_pending = None;
    let loader_path = app.edl_state.loader_path.trim().to_string();
    let memory_name = app.edl_state.memory_name.trim().to_string();
    let already_running = app.edl_state.firehose_running;
    let extra_images = app.edl_state.extra_images.trim().to_string();
    let vip_tables_dir = app.edl_state.vip_tables_dir.trim().to_string();
    app.spawn_job("EDL program partition", JobOutput::EdlProgram, move |tx| {
        edl_program_job(
            &tx,
            device,
            loader_path,
            memory_name,
            already_running,
            extra_images,
            vip_tables_dir,
            request,
        );
    });
}

/// Trabajo del job de programar (hilo de trabajo, nunca UI).
fn edl_program_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    loader_path: String,
    memory_name: String,
    already_running: bool,
    extra_images: String,
    vip_tables_dir: String,
    request: FirehoseProgramRequest,
) {
    let data = match std::fs::read(&request.path) {
        Ok(bytes) => bytes,
        Err(error) => {
            send_line(tx, &format!("Could not read {}: {error}", request.path));
            return;
        }
    };
    let Some(mut session) = open_firehose(
        tx,
        &device,
        &loader_path,
        &memory_name,
        already_running,
        &extra_images,
        &vip_tables_dir,
    ) else {
        return;
    };
    // El nombre de fichero del <program> es el del fichero de
    // la imagen; sin nombre usable, la etiqueta de la partición.
    let filename = std::path::Path::new(&request.path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| request.partition.clone());
    let critical = is_critical_edl_partition_name(&request.partition);
    let result = if critical {
        session.program_critical(&request.partition, &filename, &data)
    } else {
        session.program(&request.partition, &filename, &data)
    };
    match result {
        Ok(()) => {
            send_backup_line(tx, &session);
            send_line(
                tx,
                &format!("Partition \"{}\" programmed OK.", request.partition),
            );
        }
        Err(error) => send_line(tx, &format!("Program failed: {error}")),
    }
}

/// EDL: borra una partición por su etiqueta del GPT, como
/// FirehoseSession::erase. Pide confirmación en una ventana antes
/// de borrar de verdad. Nunca borres particiones de arranque
/// sin saber lo que haces: el equipo puede no volver a arrancar.
pub fn show_edl_erase(app: &mut GuiApp, ui: &mut egui::Ui) {
    app.brand_header(ui, Brand::Qualcomm, "EDL: erase partition");
    ui.label(selected_device_line(app));
    ui.colored_label(
        warning_text_color(ui.visuals().dark_mode),
        "Erasing writes to the device for real. Confirmation is required.",
    );
    firehose_fields(app, ui);
    ui.label("Partition (GPT label, e.g. boot):");
    ui.text_edit_singleline(&mut app.edl_state.erase_partition);
    if let Some(reason) = edl_critical_reason(app.edl_state.erase_partition.trim()) {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            format!(
                "CRITICAL partition: {reason} A backup of the current contents is taken automatically before erasing, and the confirmation window will ask again."
            ),
        );
    }
    if !app.edl_state.erase_error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.edl_state.erase_error.clone(),
        );
    }
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "Erase").clicked() {
        let partition = app.edl_state.erase_partition.trim().to_string();
        start_erase_confirm(app, partition, "Erase partition");
    }
    ui.horizontal(|ui| {
        if row_button_enabled(ui, !busy, "Wipe FRP")
            .on_hover_text("Erase the frp partition by name (backup taken first).")
            .clicked()
        {
            start_erase_confirm(app, "frp".to_string(), "Wipe FRP");
        }
        if row_button_enabled(ui, !busy, "Wipe data (factory reset)")
            .on_hover_text("Erase userdata: factory reset. No backup is taken for userdata.")
            .clicked()
        {
            start_erase_confirm(app, "userdata".to_string(), "Wipe data (factory reset)");
        }
    });
    show_erase_confirm_window(app, ui);
    show_output(ui, &app.edl_state.erase_output, app.is_busy());
}

/// Valida el borrado pedido (equipo en EDL, partición no
/// vacía, loader salvo que el programmer ya corra), fija el
/// equipo confirmado y abre la ventana de confirmación con
/// la etiqueta de la operación ("Wipe FRP",
/// "Wipe data (factory reset)" o "Erase partition").
fn start_erase_confirm(app: &mut GuiApp, partition: String, label: &'static str) {
    app.edl_state.erase_error.clear();
    let device = match selected_device_in_mode(app, DeviceMode::Edl) {
        Ok(device) => device,
        Err(message) => {
            app.edl_state.erase_error = message;
            return;
        }
    };
    if partition.is_empty() {
        app.edl_state.erase_error =
            "Partition name is empty: use a GPT label (e.g. boot).".to_string();
        return;
    }
    let loader_path = app.edl_state.loader_path.trim().to_string();
    if !app.edl_state.firehose_running && loader_path.is_empty() {
        app.edl_state.erase_error =
            "Loader path is empty: give the programmer file, or tick \"programmer already running\".".to_string();
        return;
    }
    app.pin_confirm_device(Some(&device));
    app.edl_state.erase_pending = Some(partition);
    app.edl_state.erase_pending_label = Some(label.to_string());
    app.edl_state.confirm_erase = true;
}

/// Texto que explica lo que hace el borrado pendiente en la
/// ventana de confirmación, según la partición: frp y userdata
/// son las dos operaciones con nombre (wipe frp, wipe data).
fn edl_erase_explanation(partition: &str) -> &'static str {
    match partition {
        "frp" => "Removes the FRP partition (factory reset protection). A backup of the current contents is taken automatically before erasing.",
        "userdata" => "Factory reset: erases ALL user data. No backup is taken for userdata (project rule).",
        _ => "This erases a partition on the device for real.",
    }
}

/// Ventana de confirmación del borrado real. La decisión se
/// recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_erase_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.edl_state.confirm_erase {
        return;
    }
    let Some(partition) = app.edl_state.erase_pending.clone() else {
        app.edl_state.confirm_erase = false;
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let heading = app
        .edl_state
        .erase_pending_label
        .clone()
        .unwrap_or_else(|| "Confirm Firehose erase".to_string());
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-firehose-erase")).show(
        ui.ctx(),
        |ui| {
            ui.heading(heading.as_str());
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                edl_erase_explanation(&partition),
            );
            ui.label(format!("Partition: {partition}"));
            if let Some(reason) = edl_critical_reason(&partition) {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    format!(
                        "CRITICAL partition: {reason} Confirming here is the second confirmation; the first was the Erase button."
                    ),
                );
            }
            if partition == "userdata" {
                ui.label("No backup is taken for userdata (project rule).");
            } else {
                ui.label("A backup of the current contents is taken automatically before erasing; its path is shown in the job output.");
            }
            ui.horizontal(|ui| {
                if row_button(ui, "Erase for real").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.edl_state.confirm_erase = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::Edl) {
            Ok(device) => launch_erase_job(app, device, partition),
            Err(message) => {
                app.edl_state.erase_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de borrar (hilo de trabajo, nunca UI).
fn launch_erase_job(app: &mut GuiApp, device: UsbDevice, partition: String) {
    app.edl_state.erase_pending = None;
    let loader_path = app.edl_state.loader_path.trim().to_string();
    let memory_name = app.edl_state.memory_name.trim().to_string();
    let already_running = app.edl_state.firehose_running;
    let extra_images = app.edl_state.extra_images.trim().to_string();
    let vip_tables_dir = app.edl_state.vip_tables_dir.trim().to_string();
    app.spawn_job("EDL erase partition", JobOutput::EdlErase, move |tx| {
        edl_erase_job(
            &tx,
            device,
            loader_path,
            memory_name,
            already_running,
            extra_images,
            vip_tables_dir,
            partition,
        );
    });
}

/// Trabajo del job de borrar (hilo de trabajo, nunca UI).
fn edl_erase_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    loader_path: String,
    memory_name: String,
    already_running: bool,
    extra_images: String,
    vip_tables_dir: String,
    partition: String,
) {
    let Some(mut session) = open_firehose(
        tx,
        &device,
        &loader_path,
        &memory_name,
        already_running,
        &extra_images,
        &vip_tables_dir,
    ) else {
        return;
    };
    let critical = is_critical_edl_partition_name(&partition);
    let result = if critical {
        session.erase_critical(&partition)
    } else {
        session.erase(&partition)
    };
    match result {
        Ok(()) => {
            send_backup_line(tx, &session);
            send_line(tx, &format!("Partition \"{partition}\" erased OK."));
        }
        Err(error) => send_line(tx, &format!("Erase failed: {error}")),
    }
}

/// EDL: flashea un set rawprogram/patch (debrick Samsung por
/// EDL), como qualcomm::flash_rawprogram_set. Escribe por
/// sector absoluto (xbl, tz, GPT, ...) sin resolver por
/// etiqueta: es lo que revive un equipo brickeado sin GPT
/// válida. Pide confirmación en una ventana antes de
/// escribir de verdad. NO se toma copia de seguridad de
/// nada: el equipo ya está brickeado, ese es el punto; la
/// ventana lo avisa y la confirmación es doble.
pub fn show_edl_rawprogram(app: &mut GuiApp, ui: &mut egui::Ui) {
    app.brand_header(ui, Brand::Qualcomm, "EDL: flash rawprogram set");
    ui.label(selected_device_line(app));
    ui.colored_label(
        warning_text_color(ui.visuals().dark_mode),
        "Flashing a rawprogram set writes xbl, tz and GPT by absolute sector, with NO backup. Only for a bricked device. Confirmation is required.",
    );
    firehose_fields(app, ui);
    ui.label("Rawprogram set directory (rawprogram1–5.xml + patch0–5.xml + images):");
    pickers::open_folder_field(ui, &mut app.edl_state.rawprogram_dir);
    if !app.edl_state.rawprogram_error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.edl_state.rawprogram_error.clone(),
        );
    }
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "Flash rawprogram set").clicked() {
        app.edl_state.rawprogram_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => device,
            Err(message) => {
                app.edl_state.rawprogram_error = message;
                return;
            }
        };
        let dir = app.edl_state.rawprogram_dir.trim().to_string();
        if dir.is_empty() {
            app.edl_state.rawprogram_error = "Rawprogram set directory is empty.".to_string();
            return;
        }
        if !std::path::Path::new(&dir).is_dir() {
            app.edl_state.rawprogram_error = format!("Not a directory: {dir}");
            return;
        }
        let loader_path = app.edl_state.loader_path.trim().to_string();
        if !app.edl_state.firehose_running && loader_path.is_empty() {
            app.edl_state.rawprogram_error =
                "Loader path is empty: give the programmer file, or tick \"programmer already running\".".to_string();
            return;
        }
        app.pin_confirm_device(Some(&device));
        app.edl_state.rawprogram_pending = Some(dir);
        app.edl_state.confirm_rawprogram = true;
    }
    show_rawprogram_confirm_window(app, ui);
    show_output(ui, &app.edl_state.rawprogram_output, app.is_busy());
}

/// Ventana de confirmación del flasheo rawprogram. La
/// decisión se recoge en variables locales y el job se
/// lanza fuera de la ventana, para no prestar `app` dentro
/// de su propio cierre. Misma estructura que la ventana de
/// programar/borrar: modal, Esc o clic en el fondo cierran
/// sin ejecutar nada.
fn show_rawprogram_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.edl_state.confirm_rawprogram {
        return;
    }
    let Some(dir) = app.edl_state.rawprogram_pending.clone() else {
        app.edl_state.confirm_rawprogram = false;
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-firehose-rawprogram")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm rawprogram flash");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes xbl, tz and GPT by absolute sector, with NO backup. Only for a bricked device: if the set is for another model, the device may stay bricked.",
            );
            ui.label(format!("Set directory: {dir}"));
            ui.label("rawprogram1–5.xml + patch0–5.xml are flashed in order (missing files are skipped); rawprogram0.xml and provision_samsung.xml are never touched. The device resets at the end.");
            ui.horizontal(|ui| {
                if row_button(ui, "Flash for real").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.edl_state.confirm_rawprogram = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::Edl) {
            Ok(device) => launch_rawprogram_job(app, device, dir),
            Err(message) => {
                app.edl_state.rawprogram_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de flashear el set rawprogram (hilo de
/// trabajo, nunca UI).
fn launch_rawprogram_job(app: &mut GuiApp, device: UsbDevice, dir: String) {
    app.edl_state.rawprogram_pending = None;
    let loader_path = app.edl_state.loader_path.trim().to_string();
    let memory_name = app.edl_state.memory_name.trim().to_string();
    let already_running = app.edl_state.firehose_running;
    let extra_images = app.edl_state.extra_images.trim().to_string();
    let vip_tables_dir = app.edl_state.vip_tables_dir.trim().to_string();
    app.spawn_job(
        "EDL flash rawprogram set",
        JobOutput::EdlRawprogram,
        move |tx| {
            edl_rawprogram_job(
                &tx,
                device,
                loader_path,
                memory_name,
                already_running,
                extra_images,
                vip_tables_dir,
                dir,
            );
        },
    );
}

/// Trabajo del job rawprogram (hilo de trabajo, nunca UI):
/// abre la sesión con open_firehose (Sahara + subida del
/// loader, o arranque directo si el programmer ya corre) y
/// flashea el set. flash_rawprogram_set ya reinicia el
/// equipo con power_reset al final, así que aquí no se
/// llama a power_reset de nuevo.
fn edl_rawprogram_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    loader_path: String,
    memory_name: String,
    already_running: bool,
    extra_images: String,
    vip_tables_dir: String,
    dir: String,
) {
    let Some(mut session) = open_firehose(
        tx,
        &device,
        &loader_path,
        &memory_name,
        already_running,
        &extra_images,
        &vip_tables_dir,
    ) else {
        return;
    };
    match flash_rawprogram_set(&mut session, std::path::Path::new(&dir), true) {
        Ok(()) => send_line(
            tx,
            "Rawprogram set flashed OK. The device was reset: it should boot to Download mode.",
        ),
        Err(error) => send_line(tx, &format!("Rawprogram flash failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::edl_erase_explanation;

    #[test]
    fn erase_explanation_names_frp_and_userdata() {
        let frp = edl_erase_explanation("frp");
        assert!(frp.contains("FRP"), "{frp}");
        assert!(frp.contains("backup"), "{frp}");
        let userdata = edl_erase_explanation("userdata");
        assert!(userdata.contains("Factory reset"), "{userdata}");
        assert!(userdata.contains("No backup"), "{userdata}");
        let generic = edl_erase_explanation("boot");
        assert!(generic.contains("erases a partition"), "{generic}");
        assert!(!generic.contains("FRP"));
    }
}
