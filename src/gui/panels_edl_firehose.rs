// Paneles Firehose (EDL) de la GUI (egui): leer partición,
// programar y borrar.
//
// Espejo de qualcomm::firehose (FirehoseSession::read_partition,
// program, erase): llaman a las MISMAS APIs, pero todo el
// trabajo USB que bloquea va por GuiApp::spawn_job, nunca en
// el hilo de UI. Cada operación es un solo job que abre la
// sesión con open_firehose (panels_edl.rs: Sahara + subida del
// loader, o arranque directo si el programmer ya corre) y
// luego hace su operación. Con dry-run solo se valida y se
// anota el plan; sin dry-run, programar y borrar piden
// confirmación en una ventana antes de escribir de verdad.
// JOB_DONE lo manda solo spawn_job al salir del hilo (DoneGuard
// en app.rs): los jobs no lo mandan.

use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobOutput};
use super::logos::Brand;
use super::theme::{error_text_color, ok_text_color, warning_text_color};
use crate::gui::pickers;

use super::panels_adb::{send_block, send_line};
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
    if ui
        .add_enabled(!busy, egui::Button::new("Read partition"))
        .clicked()
    {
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
                partition,
                out_path,
            );
        });
    }
    show_output(ui, &app.edl_state.read_output, app.is_busy());
}

/// Trabajo del job de lectura (hilo de trabajo, nunca UI).
fn edl_read_job(
    tx: &Sender<String>,
    device: UsbDevice,
    loader_path: String,
    memory_name: String,
    already_running: bool,
    partition: String,
    out_path: String,
) {
    let Some(mut session) = open_firehose(tx, &device, &loader_path, &memory_name, already_running)
    else {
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

/// EDL: programa una partición desde un fichero, como
/// FirehoseSession::program. Con dry-run solo valida y anota
/// el plan. Sin dry-run, pide confirmación en una ventana
/// antes de escribir de verdad.
pub fn show_edl_program(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Qualcomm, "EDL: program partition");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the program is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: programming writes to the device for real. Confirmation is required.",
        );
    }
    firehose_fields(app, ui);
    ui.label("Partition (GPT label, e.g. boot):");
    ui.text_edit_singleline(&mut app.edl_state.program_partition);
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
    if ui
        .add_enabled(!busy, egui::Button::new("Program"))
        .clicked()
    {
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
        if app.dry_run {
            launch_program_job(app, device, request);
        } else {
            app.edl_state.program_pending = Some(request);
            app.edl_state.confirm_program = true;
        }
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
        return;
    };
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm Firehose program")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes to the device for real.",
            );
            ui.label(format!("Partition: {}", request.partition));
            ui.label(format!("File: {}", request.path));
            ui.horizontal(|ui| {
                if ui.button("Program for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        });
    if confirmed || cancelled || !window_open {
        app.edl_state.confirm_program = false;
    }
    if confirmed {
        match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => launch_program_job(app, device, request),
            Err(message) => app.log_line(message),
        }
    }
}

/// Lanza el job de programar (hilo de trabajo, nunca UI).
fn launch_program_job(app: &mut GuiApp, device: UsbDevice, request: FirehoseProgramRequest) {
    app.edl_state.program_pending = None;
    let dry_run = app.dry_run;
    let loader_path = app.edl_state.loader_path.trim().to_string();
    let memory_name = app.edl_state.memory_name.trim().to_string();
    let already_running = app.edl_state.firehose_running;
    app.spawn_job("EDL program partition", JobOutput::EdlProgram, move |tx| {
        edl_program_job(
            &tx,
            device,
            loader_path,
            memory_name,
            already_running,
            request,
            dry_run,
        );
    });
}

/// Trabajo del job de programar (hilo de trabajo, nunca UI).
fn edl_program_job(
    tx: &Sender<String>,
    device: UsbDevice,
    loader_path: String,
    memory_name: String,
    already_running: bool,
    request: FirehoseProgramRequest,
    dry_run: bool,
) {
    let data = match std::fs::read(&request.path) {
        Ok(bytes) => bytes,
        Err(error) => {
            send_line(tx, &format!("Could not read {}: {error}", request.path));
            return;
        }
    };
    let Some(mut session) = open_firehose(tx, &device, &loader_path, &memory_name, already_running)
    else {
        return;
    };
    session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is written to the device.");
    }
    // El nombre de fichero del <program> es el del fichero de
    // la imagen; sin nombre usable, la etiqueta de la partición.
    let filename = std::path::Path::new(&request.path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| request.partition.clone());
    match session.program(&request.partition, &filename, &data) {
        Ok(()) => {
            if dry_run {
                send_line(tx, "Dry-run OK (nothing written):");
                send_block(tx, &session.dry_run_plan());
            } else {
                send_line(
                    tx,
                    &format!("Partition \"{}\" programmed OK.", request.partition),
                );
            }
        }
        Err(error) => send_line(tx, &format!("Program failed: {error}")),
    }
}

/// EDL: borra una partición por su etiqueta del GPT, como
/// FirehoseSession::erase. Con dry-run solo valida y anota el
/// plan. Sin dry-run, pide confirmación en una ventana antes
/// de borrar de verdad. Nunca borres particiones de arranque
/// sin saber lo que haces: el equipo puede no volver a arrancar.
pub fn show_edl_erase(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Qualcomm, "EDL: erase partition");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the erase is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: erasing writes to the device for real. Confirmation is required.",
        );
    }
    firehose_fields(app, ui);
    ui.label("Partition (GPT label, e.g. boot):");
    ui.text_edit_singleline(&mut app.edl_state.erase_partition);
    if !app.edl_state.erase_error.is_empty() {
        ui.colored_label(error_text_color(ui.visuals().dark_mode), app.edl_state.erase_error.clone());
    }
    let busy = app.is_busy();
    if ui.add_enabled(!busy, egui::Button::new("Erase")).clicked() {
        app.edl_state.erase_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => device,
            Err(message) => {
                app.edl_state.erase_error = message;
                return;
            }
        };
        let partition = app.edl_state.erase_partition.trim().to_string();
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
        if app.dry_run {
            launch_erase_job(app, device, partition);
        } else {
            app.edl_state.erase_pending = Some(partition);
            app.edl_state.confirm_erase = true;
        }
    }
    show_erase_confirm_window(app, ui);
    show_output(ui, &app.edl_state.erase_output, app.is_busy());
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
        return;
    };
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm Firehose erase")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This erases a partition on the device for real.",
            );
            ui.label(format!("Partition: {partition}"));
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
        app.edl_state.confirm_erase = false;
    }
    if confirmed {
        match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => launch_erase_job(app, device, partition),
            Err(message) => app.log_line(message),
        }
    }
}

/// Lanza el job de borrar (hilo de trabajo, nunca UI).
fn launch_erase_job(app: &mut GuiApp, device: UsbDevice, partition: String) {
    app.edl_state.erase_pending = None;
    let dry_run = app.dry_run;
    let loader_path = app.edl_state.loader_path.trim().to_string();
    let memory_name = app.edl_state.memory_name.trim().to_string();
    let already_running = app.edl_state.firehose_running;
    app.spawn_job("EDL erase partition", JobOutput::EdlErase, move |tx| {
        edl_erase_job(
            &tx,
            device,
            loader_path,
            memory_name,
            already_running,
            partition,
            dry_run,
        );
    });
}

/// Trabajo del job de borrar (hilo de trabajo, nunca UI).
fn edl_erase_job(
    tx: &Sender<String>,
    device: UsbDevice,
    loader_path: String,
    memory_name: String,
    already_running: bool,
    partition: String,
    dry_run: bool,
) {
    let Some(mut session) = open_firehose(tx, &device, &loader_path, &memory_name, already_running)
    else {
        return;
    };
    session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is written to the device.");
    }
    match session.erase(&partition) {
        Ok(()) => {
            if dry_run {
                send_line(tx, "Dry-run OK (nothing written):");
                send_block(tx, &session.dry_run_plan());
            } else {
                send_line(tx, &format!("Partition \"{partition}\" erased OK."));
            }
        }
        Err(error) => send_line(tx, &format!("Erase failed: {error}")),
    }
}
