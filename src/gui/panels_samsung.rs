// Paneles Samsung de la GUI (egui): MTP y Download/Odin.
//
// Espejo de las funciones de consola de menu.rs (mtp_list_root,
// odin_backup_pit, odin_flash_lz4): llaman a las MISMAS APIs de
// samsung/ (MtpSession, OdinSession), pero todo el trabajo USB
// que bloquea va por GuiApp::spawn_job, nunca en el hilo de UI.
// Los resultados del job llegan al log de GuiApp por el canal y
// a la salida propia del panel (ver show_output): el truncado
// del registro global no puede desplazarla. JOB_DONE lo manda solo
// spawn_job al salir del hilo (DoneGuard en app.rs): los jobs
// no lo mandan.

use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::samsung::{MtpSession, OdinSession, MTP_PARENT_ROOT};

use crate::gui::app::{GuiApp, JobOutput};

/// Estado propio de los paneles Samsung. Vive en
/// GuiApp::samsung_state.
#[derive(Default)]
pub struct SamsungState {
    /// Salida propia del último listado MTP (vacía = aún no se
    /// ha corrido nada).
    pub mtp_output: Vec<String>,
    /// Salida propia del último volcado del PIT.
    pub pit_output: Vec<String>,
    /// Salida propia del último flasheo LZ4.
    pub lz4_output: Vec<String>,
    /// Salida propia del último borrado de userdata.
    pub erase_output: Vec<String>,
    /// Nombre de la partición a flashear (nombre del PIT).
    pub lz4_partition: String,
    /// Ruta del fichero .lz4.
    pub lz4_path: String,
    /// Tamaño descomprimido esperado en bytes (texto; vacío =
    /// desconocido, solo hace falta sin passthrough).
    pub lz4_expected_size: String,
    /// Error de validación del formulario, para mostrarlo en el
    /// panel sin tocar el log.
    pub lz4_error: String,
    /// True mientras la ventana de confirmación de flasheo está
    /// abierta.
    pub confirm_flash: bool,
    /// True mientras la ventana de confirmación de borrado de
    /// userdata está abierta.
    pub confirm_erase: bool,
    /// Petición de flasheo ya validada, esperando confirmación
    /// (o lista para lanzar en dry-run).
    pub lz4_pending: Option<Lz4FlashRequest>,
}

/// Una petición de flasheo Odin ya validada en el hilo de UI.
#[derive(Debug, Clone)]
pub struct Lz4FlashRequest {
    /// Nombre de la partición (nombre del PIT).
    pub partition: String,
    /// Ruta del fichero .lz4.
    pub path: String,
    /// Tamaño descomprimido esperado, si se conoce.
    pub expected_size: Option<u64>,
}

/// Manda una línea al log (por el canal del job). Si el receptor
/// ya no está, se ignora: el job sigue su curso.
fn send_line(tx: &Sender<String>, line: &str) {
    let _ = tx.send(line.to_string());
}

/// Manda un bloque de texto línea a línea, para que cada línea
/// sea una entrada propia del log.
fn send_block(tx: &Sender<String>, block: &str) {
    for line in block.lines() {
        send_line(tx, line);
    }
}

/// El equipo seleccionado en la lista de la app, si hay alguno.
fn selected_device(app: &GuiApp) -> Option<UsbDevice> {
    app.selected
        .and_then(|index| app.devices.get(index))
        .cloned()
}

/// El equipo seleccionado, exigiendo que esté en el modo dado.
/// Devuelve un mensaje de error legible si no lo está.
fn selected_device_in_mode(app: &GuiApp, mode: DeviceMode) -> Result<UsbDevice, String> {
    let Some(device) = selected_device(app) else {
        return Err("No device selected: pick one in the device list first.".to_string());
    };
    if device.mode != mode {
        return Err(format!(
            "Selected device is in mode {} ({}), expected {}.",
            device.mode.label(),
            device.display(),
            mode.label()
        ));
    }
    Ok(device)
}

/// El equipo seleccionado, exigiendo que exponga MTP: o su modo
/// es Mtp, o su resumen trae una interfaz de clase 0x06. Un
/// Samsung compuesto AT+MTP+ADB ya no se clasifica Mtp
/// (detect_mode prefiere el ADB), pero su MTP sigue ahí y el job
/// abre la sesión por id (MtpSession::open_by_id), sin mirar el
/// modo. Sin esto, el compuesto dejaba de poder listarse desde
/// este panel al reclasificarse como Adb.
fn selected_device_with_mtp(app: &GuiApp) -> Result<UsbDevice, String> {
    let Some(device) = selected_device(app) else {
        return Err("No device selected: pick one in the device list first.".to_string());
    };
    if device.mode != DeviceMode::Mtp && !device.has_mtp_interface() {
        return Err(format!(
            "Selected device is in mode {} ({}), and exposes no MTP interface.",
            device.mode.label(),
            device.display()
        ));
    }
    Ok(device)
}

/// Una línea con el equipo seleccionado (o su ausencia), para la
/// cabecera de cada panel.
fn selected_device_line(app: &GuiApp) -> String {
    match selected_device(app) {
        Some(device) => format!("Device: {}", device.display()),
        None => "Device: none selected.".to_string(),
    }
}

/// Muestra la salida propia del último job de este panel, en
/// un área de solo lectura con scroll. Vacía: aún no se ha
/// corrido nada (o el trabajo está en curso, si `running`).
fn show_output(ui: &mut egui::Ui, output: &[String], running: bool) {
    ui.separator();
    ui.label("Output:");
    if output.is_empty() {
        if running {
            ui.label("Running...");
        } else {
            ui.label("Nothing run yet.");
        }
        return;
    }
    let text = output.join("\n");
    egui::ScrollArea::vertical()
        .max_height(220.0)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut text.clone())
                    .desired_width(f32::INFINITY)
                    .desired_rows(10)
                    .interactive(false),
            );
        });
}

/// MTP: lista la raíz del dispositivo seleccionado (storages +
/// list_objects), como menu.rs::mtp_list_root. Hasta 50 objetos
/// por almacenamiento.
pub fn show_mtp(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTP: list storages and root");
    ui.label(selected_device_line(app));
    ui.label("Lists every storage and the first 50 objects of its root.");
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("List MTP root"))
        .clicked()
    {
        match selected_device_with_mtp(app) {
            Ok(device) => {
                app.spawn_job("MTP list root", JobOutput::Mtp, move |tx| {
                    mtp_list_root_job(&tx, device);
                });
            }
            Err(message) => app.log_line(message),
        }
    }
    show_output(ui, &app.samsung_state.mtp_output, app.is_busy());
}

/// Trabajo del job de MTP (hilo de trabajo, nunca UI).
fn mtp_list_root_job(tx: &Sender<String>, device: UsbDevice) {
    send_line(tx, &format!("MTP: listing root of {}", device.display()));
    let mut session = match MtpSession::open_by_id(device.id, 1) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open MTP: {error}"));
            return;
        }
    };
    send_block(tx, &session.device_info.display());
    match session.storages() {
        Ok(storages) => {
            for storage in &storages {
                send_line(tx, &format!("  {}", storage.display()));
                match session.list_objects(storage.id, MTP_PARENT_ROOT) {
                    Ok(objects) => {
                        for object in objects.iter().take(50) {
                            send_line(
                                tx,
                                &format!("    {} ({} bytes)", object.filename, object.size),
                            );
                        }
                        if objects.len() > 50 {
                            send_line(tx, &format!("    ... and {} more", objects.len() - 50));
                        }
                    }
                    Err(error) => send_line(tx, &format!("    Could not list: {error}")),
                }
            }
        }
        Err(error) => send_line(tx, &format!("Could not read storages: {error}")),
    }
    let _ = session.close();
}

/// Download/Odin: descarga y respalda exclusivamente el archivo PIT
/// del dispositivo seleccionado, como menu.rs::odin_backup_pit.
pub fn show_odin_pit(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Download / Odin: backup PIT file");
    ui.label(selected_device_line(app));
    ui.label("Reads only the PIT table and saves its original binary to a local backup file.");
    ui.label("This does not read or back up the content of any partition.");
    ui.label("%LOCALAPPDATA%\\ALEJA Tool\\pit-backups");
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Dump PIT"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                app.spawn_job("Odin PIT backup", JobOutput::OdinPit, move |tx| {
                    odin_dump_pit_job(&tx, device);
                });
            }
            Err(message) => app.log_line(message),
        }
    }
    show_output(ui, &app.samsung_state.pit_output, app.is_busy());
}

/// Trabajo del job de respaldo exclusivo del archivo PIT.
fn odin_dump_pit_job(tx: &Sender<String>, device: UsbDevice) {
    send_line(
        tx,
        &format!("Odin: backing up PIT file of {}", device.display()),
    );
    let mut session = match OdinSession::begin_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    match session.dump_pit() {
        Ok(pit) => {
            send_block(tx, &pit.display());
            match crate::samsung::odin::save_pit_backup(&pit) {
                Ok(path) => send_line(tx, &format!("PIT backup saved: {}", path.display())),
                Err(error) => send_line(tx, &format!("PIT read, but backup failed: {error}")),
            }
            match session.finish_to_download() {
                Ok(()) => send_line(tx, "Device returned to Download Mode."),
                Err(error) => send_line(
                    tx,
                    &format!("PIT read, but failed to return to Download Mode: {error}"),
                ),
            }
        }
        Err(error) => {
            send_line(tx, &format!("Could not back up PIT file: {error}"));
            let _ = session.end_session();
        }
    }
}

/// Download/Odin: borra TODOS los datos de usuario del equipo
/// (factory reset, 0x64/0x07), como menu.rs::odin_erase_userdata.
/// DESTRUCTIVO e irreversible: sin dry-run, pide confirmación
/// en una ventana antes de borrar de verdad. Con dry-run solo
/// valida y anota el plan (también pasa por la ventana, para
/// que el aviso se vea siempre). Tras un borrado real, el
/// equipo se reinicia solo al sistema.
pub fn show_odin_erase_userdata(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Download / Odin: erase userdata");
    ui.label(selected_device_line(app));
    ui.colored_label(
        egui::Color32::LIGHT_RED,
        "WARNING: this erases ALL user data on the device (factory reset). There is no undo: back up anything important first. After the erase the phone restarts to the system on its own.",
    );
    if app.dry_run {
        ui.colored_label(
            egui::Color32::LIGHT_GREEN,
            "DRY-RUN enabled: the erase is only validated and planned, nothing is erased.",
        );
    } else {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Dry-run is OFF: this erases the device for real. Confirmation is required.",
        );
    }
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Erase userdata"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(_) => app.samsung_state.confirm_erase = true,
            Err(message) => app.log_line(message),
        }
    }
    show_erase_confirm_window(app, ui);
    show_output(ui, &app.samsung_state.erase_output, app.is_busy());
}

/// Ventana de confirmación del borrado de userdata. La decisión
/// se recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_erase_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.samsung_state.confirm_erase {
        return;
    }
    let dry_run = app.dry_run;
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm erase userdata")
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                "This erases ALL user data on the device (factory reset). There is no undo.",
            );
            ui.label("Back up anything important before erasing.");
            if dry_run {
                ui.label("DRY-RUN is on: confirming only plans the erase, nothing is erased.");
            } else {
                ui.label("After the erase, the phone restarts to the system on its own.");
            }
            ui.horizontal(|ui| {
                let label = if dry_run {
                    "Plan erase (dry-run)"
                } else {
                    "Erase for real"
                };
                if ui.button(label).clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        });
    if confirmed || cancelled || !window_open {
        app.samsung_state.confirm_erase = false;
    }
    if confirmed {
        // El equipo puede haber cambiado mientras la ventana
        // estaba abierta: se vuelve a resolver la selección.
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                app.spawn_job("Odin erase userdata", JobOutput::OdinErase, move |tx| {
                    odin_erase_userdata_job(&tx, device, dry_run);
                });
            }
            Err(message) => app.log_line(message),
        }
    }
}

/// Trabajo del job de borrado de userdata (hilo de trabajo,
/// nunca UI). Espejo de menu.rs::odin_erase_userdata: abre la
/// sesión Odin, borra (o anota el plan en dry-run), cierra la
/// sesión y reinicia el equipo al sistema si el borrado fue
/// real. Si el borrado falla, no se reinicia.
fn odin_erase_userdata_job(tx: &Sender<String>, device: UsbDevice, dry_run: bool) {
    send_line(
        tx,
        &format!("Odin: erasing userdata of {}", device.display()),
    );
    let mut session = match OdinSession::begin_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is erased.");
    }
    // El helper ya cierra la sesión tras un borrado real
    // (antes de reiniciar); en dry-run o si el borrado falla
    // la sesión sigue abierta y se cierra aquí.
    let mut session_closed = false;
    match session.erase_userdata_and_reboot() {
        Ok(outcome) => {
            if dry_run {
                send_line(tx, "Dry-run OK (nothing erased):");
                send_block(tx, &session.dry_run_plan());
            } else {
                session_closed = true;
                send_line(
                    tx,
                    &format!("Erase OK (device erase sector size: {}).", outcome.sectors),
                );
                if outcome.reboot_sent {
                    send_line(tx, "Reboot sent: the phone restarts to the system.");
                } else {
                    send_line(tx, "The reboot command could not be sent; the erase already succeeded, reboot the phone by hand.");
                }
            }
        }
        Err(error) => send_line(tx, &format!("Erase failed: {error}")),
    }
    if !session_closed {
        let _ = session.end_session();
    }
}

/// Download/Odin: flashea una partición desde un fichero .lz4,
/// como menu.rs::odin_flash_lz4. Si el equipo anuncia LZ4 y el
/// frame cumple el sobre, se manda comprimido (LOKE descomprime
/// en el equipo); si no, se descomprime en el host. Con dry-run
/// solo valida y anota el plan. Sin dry-run, pide confirmación
/// en una ventana antes de flashear de verdad: nunca se escribe
/// en el equipo sin confirmar.
pub fn show_odin_lz4(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Download / Odin: flash .lz4");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            egui::Color32::LIGHT_GREEN,
            "DRY-RUN enabled: the flash is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Dry-run is OFF: flashing writes to the device for real. Confirmation is required.",
        );
    }
    ui.label("Partition (PIT name, e.g. BOOT):");
    ui.text_edit_singleline(&mut app.samsung_state.lz4_partition);
    ui.label("File (.lz4):");
    ui.text_edit_singleline(&mut app.samsung_state.lz4_path);
    ui.label(
        "Expected decompressed size in bytes (empty if unknown; only needed without passthrough):",
    );
    ui.text_edit_singleline(&mut app.samsung_state.lz4_expected_size);
    if !app.samsung_state.lz4_error.is_empty() {
        ui.colored_label(
            egui::Color32::LIGHT_RED,
            app.samsung_state.lz4_error.clone(),
        );
    }
    let busy = app.is_busy();
    if ui.add_enabled(!busy, egui::Button::new("Flash")).clicked() {
        // Validación en el hilo de UI: sin USB, sin bloqueo.
        app.samsung_state.lz4_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => device,
            Err(message) => {
                app.samsung_state.lz4_error = message;
                return;
            }
        };
        let partition = app.samsung_state.lz4_partition.trim().to_string();
        if partition.is_empty() {
            app.samsung_state.lz4_error =
                "Partition name is empty: use a PIT name (e.g. BOOT).".to_string();
            return;
        }
        let path = app.samsung_state.lz4_path.trim().to_string();
        if path.is_empty() {
            app.samsung_state.lz4_error = "File path is empty.".to_string();
            return;
        }
        let expected_size = {
            let text = app.samsung_state.lz4_expected_size.trim();
            if text.is_empty() {
                None
            } else {
                match text.parse::<u64>() {
                    Ok(size) => Some(size),
                    Err(_) => {
                        app.samsung_state.lz4_error =
                            format!("Expected size is not a number: {text}");
                        return;
                    }
                }
            }
        };
        let request = Lz4FlashRequest {
            partition,
            path,
            expected_size,
        };
        if app.dry_run {
            // En dry-run no se escribe nada: no hace falta
            // confirmar, se lanza directo.
            launch_lz4_job(app, device, request);
        } else {
            // Flasheo real: se guarda la petición validada y se
            // abre la ventana de confirmación.
            app.samsung_state.lz4_pending = Some(request);
            app.samsung_state.confirm_flash = true;
        }
    }
    show_lz4_confirm_window(app, ui);
    show_output(ui, &app.samsung_state.lz4_output, app.is_busy());
}

/// Ventana de confirmación del flasheo real. La decisión se
/// recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_lz4_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.samsung_state.confirm_flash {
        return;
    }
    let Some(request) = app.samsung_state.lz4_pending.clone() else {
        app.samsung_state.confirm_flash = false;
        return;
    };
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm Odin flash")
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                "This writes to the device for real. Reboot the phone by hand afterwards.",
            );
            ui.label(format!("Partition: {}", request.partition));
            ui.label(format!("File: {}", request.path));
            match request.expected_size {
                Some(size) => ui.label(format!("Expected decompressed size: {size} bytes")),
                None => ui.label("Expected decompressed size: unknown"),
            };
            ui.horizontal(|ui| {
                if ui.button("Flash for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        });
    if confirmed || cancelled || !window_open {
        app.samsung_state.confirm_flash = false;
    }
    if confirmed {
        // El equipo puede haber cambiado mientras la ventana
        // estaba abierta: se vuelve a resolver la selección.
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => launch_lz4_job(app, device, request),
            Err(message) => app.log_line(message),
        }
    }
}

/// Lanza el job de flasheo LZ4 (hilo de trabajo, nunca UI).
fn launch_lz4_job(app: &mut GuiApp, device: UsbDevice, request: Lz4FlashRequest) {
    app.samsung_state.lz4_pending = None;
    let dry_run = app.dry_run;
    app.spawn_job("Odin flash .lz4", JobOutput::OdinLz4, move |tx| {
        odin_flash_lz4_job(&tx, device, request, dry_run);
    });
}

/// Trabajo del job de flasheo LZ4 (hilo de trabajo, nunca UI).
/// Espejo de menu.rs::odin_flash_lz4: vuelca el PIT, busca la
/// partición, decide passthrough o descompresión en el host, y
/// flashea (o anota el plan en dry-run). No reinicia el equipo.
fn odin_flash_lz4_job(
    tx: &Sender<String>,
    device: UsbDevice,
    request: Lz4FlashRequest,
    dry_run: bool,
) {
    send_line(
        tx,
        &format!("Odin: flashing {} from {}", request.partition, request.path),
    );
    let compressed = match std::fs::read(&request.path) {
        Ok(bytes) => bytes,
        Err(error) => {
            send_line(tx, &format!("Could not read {}: {error}", request.path));
            return;
        }
    };
    let mut session = match OdinSession::begin_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is written to the device.");
    }
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            send_line(tx, &format!("Could not back up PIT file: {error}"));
            let _ = session.end_session();
            return;
        }
    };
    let Some(entry) = pit.find_entry(&request.partition).cloned() else {
        send_line(
            tx,
            &format!("No partition {} in the PIT.", request.partition),
        );
        let _ = session.end_session();
        return;
    };
    // Si el equipo anuncia LZ4 y el frame cumple el sobre, se
    // manda comprimido y LOKE descomprime en el equipo (sin
    // descomprimir en el host y sin pedir el tamaño esperado).
    // Si no, se descomprime en el host como antes, y ahí sí hace
    // falta el tamaño esperado.
    let passthrough = session.accepts_lz4_passthrough(&compressed);
    if passthrough {
        send_line(
            tx,
            "  LZ4 passthrough: the device supports it and the frame fits; LOKE decompresses.",
        );
    } else {
        send_line(tx, "  No passthrough: decompressing on the host.");
    }
    send_line(tx, &format!("  {}", entry.display()));
    send_line(
        tx,
        &format!(
            "  file: {} ({} compressed bytes)",
            request.path,
            compressed.len()
        ),
    );
    if let Some(size) = request.expected_size {
        send_line(tx, &format!("  expected decompressed size: {size} bytes"));
    }
    let result = if passthrough {
        session.flash_lz4_compressed(&entry, &compressed)
    } else {
        session.flash_lz4(&entry, &compressed, request.expected_size)
    };
    match result {
        Ok(()) => {
            if dry_run {
                send_line(tx, "Dry-run OK (nothing written):");
                send_block(tx, &session.dry_run_plan());
            } else {
                send_line(
                    tx,
                    "Flash OK. Reboot the phone by hand to apply the change.",
                );
            }
        }
        Err(error) => send_line(tx, &format!("Flash failed: {error}")),
    }
    let _ = session.end_session();
}
