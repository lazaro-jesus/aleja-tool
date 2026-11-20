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
use crate::samsung::{
    is_userdata_partition, MtpSession, OdinSession, PitEntry, MTP_PARENT_ROOT,
    ODIN_OPEN_MAX_ATTEMPTS, ODIN_REAPPEAR_TIMEOUT, ZERO_OVERWRITE_NOT_AN_ERASE,
};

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
    /// Salida propia del último flujo de limpieza con ceros
    /// por partición.
    pub partitions_output: Vec<String>,
    /// Particiones del PIT leído por el job de limpieza con
    /// ceros (en orden del PIT; las rellena el job con
    /// líneas centinela, ver note_pit_partition_line).
    pub pit_partitions: Vec<PitEntry>,
    /// Checkbox por partición de `pit_partitions` (mismo
    /// índice): true si está seleccionada para limpiar con
    /// ceros. userdata nunca se marca: su checkbox va deshabilitado.
    pub pit_selected: Vec<bool>,
    /// True mientras la ventana de confirmación de la
    /// limpieza con ceros está abierta.
    pub confirm_zero_partitions: bool,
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

/// Centinelas del job de limpieza con ceros (ver
/// show_odin_zero_partitions): el job no puede devolver el
/// PIT al hilo de UI por el canal de texto, así que manda una
/// línea centinela por partición y GuiApp las registra al
/// vaciar el canal (note_pit_partition_line, llamada desde
/// app.rs::log_job_line), igual que las de FRP por AT
/// (panels_frp::note_frp_at_line). Formato por partición:
///   [pit-partition]\t<nombre>\t<binary_type>\t<device_type>
///     \t<partition_id>\t<block_size>\t<block_count>
/// La línea "[pit-partitions-begin]" vacía la lista antes de
/// rellenarla (un reintento no duplica entradas).
pub(crate) fn note_pit_partition_line(state: &mut SamsungState, line: &str) {
    if line == "[pit-partitions-begin]" {
        state.pit_partitions.clear();
        state.pit_selected.clear();
        return;
    }
    let Some(rest) = line.strip_prefix("[pit-partition]\t") else {
        return;
    };
    let fields: Vec<&str> = rest.split('\t').collect();
    if fields.len() != 6 {
        return;
    }
    let parsed: Option<(u32, u32, u32, u32, u32)> = (|| {
        Some((
            fields[1].parse().ok()?,
            fields[2].parse().ok()?,
            fields[3].parse().ok()?,
            fields[4].parse().ok()?,
            fields[5].parse().ok()?,
        ))
    })();
    let Some((binary_type, device_type, partition_id, block_size, block_count)) = parsed else {
        return;
    };
    state.pit_partitions.push(PitEntry {
        binary_type,
        device_type,
        partition_id,
        attributes: 0,
        update_attributes: 0,
        block_size,
        block_count,
        name: fields[0].to_string(),
        flash_filename: String::new(),
        fota_filename: String::new(),
    });
    state.pit_selected.push(false);
}

/// Download/Odin: leer el PIT y limpiar particiones con ceros, como
/// menu.rs::odin_zero_partitions. Flujo en DOS jobs (la
/// sesión Odin vive solo dentro de cada job):
///   1. "Read PIT, reboot to Download and list partitions":
///      lee el PIT (con reintentos del handshake), lo
///      respalda, reinicia al MISMO modo Download, espera a
///      que el equipo reaparezca (30 s, con soporte del
///      botón Stop) y reabre la sesión para comprobarlo. La
///      lista de particiones llega al panel por centinelas.
///   2. "Overwrite selected partitions with zeros": reabre
///      la sesión y llama a
///      overwrite_partitions_with_zeros_and_reboot(), que
///      flashea una imagen de ceros del tamaño del PIT en
///      cada partición elegida (0x66) y reinicia al sistema.
///      ESTO NO ES UN BORRADO: no existe ningún comando Odin
///      verificado para borrar una partición arbitraria (ver
///      ZERO_OVERWRITE_NOT_AN_ERASE), y no hay backup del
///      contenido original, solo del PIT. userdata sale en la
///      lista con el checkbox deshabilitado: solo se borra
///      con su botón propio (NandErase 0x64/0x07). Con
///      dry-run se valida y se muestra el plan, sin enviar nada.
///
/// El reinicio a Download de la fase 1 corre también con
/// dry-run: es el paso del flujo en sí (como el panel de
/// respaldo del PIT, que también devuelve el equipo a
/// Download), no una escritura en flash; lo que el dry-run
/// protege es la sobrescritura con ceros.
pub fn show_odin_zero_partitions(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Download / Odin: overwrite partitions with zeros");
    ui.label(selected_device_line(app));
    ui.colored_label(
        egui::Color32::LIGHT_RED,
        "WARNING: overwriting a partition with zeros is destructive and irreversible. The original content is lost and cannot be recovered. There is no undo.",
    );
    ui.colored_label(
        egui::Color32::LIGHT_RED,
        "This is NOT a real erase: no verified Odin command erases an arbitrary partition. Each selected partition is overwritten with a zero image of its PIT size (normal 0x66 flash path). Odin cannot read the original content back, so there is no backup of it — only the PIT was backed up.",
    );
    ui.label("userdata is listed but cannot be selected here: erase it only with its own button (\"Download/Odin: erase userdata\").");
    if app.dry_run {
        ui.colored_label(
            egui::Color32::LIGHT_GREEN,
            "DRY-RUN enabled: the zero-overwrite is only validated and planned, nothing is sent.",
        );
    }
    let busy = app.is_busy();
    if ui
        .add_enabled(
            !busy,
            egui::Button::new("Read PIT, reboot to Download and list partitions"),
        )
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                app.spawn_job(
                    "Odin PIT partitions",
                    JobOutput::OdinZeroPartitions,
                    move |tx| {
                        odin_zero_partitions_read_job(&tx, device);
                    },
                );
            }
            Err(message) => app.log_line(message),
        }
    }
    // Lista de particiones con checkboxes (userdata
    // deshabilitada). Vacía hasta que el job de lectura
    // mande sus centinelas.
    if !app.samsung_state.pit_partitions.is_empty() {
        ui.separator();
        ui.label(format!(
            "Partitions from the PIT read ({}):",
            app.samsung_state.pit_partitions.len()
        ));
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                for index in 0..app.samsung_state.pit_partitions.len() {
                    let entry = &app.samsung_state.pit_partitions[index];
                    let label = entry.display();
                    if is_userdata_partition(entry) {
                        // userdata no se puede marcar: su
                        // checkbox iría deshabilitado y sin
                        // estado; se muestra como texto fijo.
                        ui.label(format!(
                            "[ ] {label} — userdata: use its own erase button"
                        ));
                    } else {
                        ui.checkbox(&mut app.samsung_state.pit_selected[index], label);
                    }
                }
            });
    }
    let selected: Vec<PitEntry> = app
        .samsung_state
        .pit_partitions
        .iter()
        .zip(app.samsung_state.pit_selected.iter())
        .filter(|(_, selected)| **selected)
        .map(|(entry, _)| entry.clone())
        .filter(|entry| !is_userdata_partition(entry))
        .collect();
    if ui
        .add_enabled(!busy && !selected.is_empty(), egui::Button::new("Overwrite selected partitions with zeros"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(_) => app.samsung_state.confirm_zero_partitions = true,
            Err(message) => app.log_line(message),
        }
    }
    show_zero_partitions_confirm_window(app, ui, selected);
    show_output(ui, &app.samsung_state.partitions_output, app.is_busy());
}

/// Ventana de confirmación de la limpieza con ceros: lista
/// las particiones elegidas y avisa de que NO es un borrado
/// real, es destructivo e irreversible y no hay backup del
/// contenido original (solo del PIT). La decisión se recoge
/// en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_zero_partitions_confirm_window(
    app: &mut GuiApp,
    ui: &mut egui::Ui,
    selected: Vec<PitEntry>,
) {
    if !app.samsung_state.confirm_zero_partitions {
        return;
    }
    let dry_run = app.dry_run;
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm overwrite partitions with zeros")
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                "This would overwrite the selected partitions with zeros. The original content is lost and cannot be recovered. There is no undo.",
            );
            for entry in &selected {
                ui.label(entry.display());
            }
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                ZERO_OVERWRITE_NOT_AN_ERASE,
            );
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                "There is no backup of the original content: only the PIT was backed up.",
            );
            if dry_run {
                ui.label("DRY-RUN is on: confirming only validates and plans, nothing is sent.");
            }
            ui.horizontal(|ui| {
                let label = if dry_run {
                    "Overwrite with zeros (dry-run)"
                } else {
                    "Overwrite with zeros"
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
        app.samsung_state.confirm_zero_partitions = false;
    }
    if confirmed {
        // El equipo puede haber cambiado mientras la ventana
        // estaba abierta: se vuelve a resolver la selección.
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                app.spawn_job(
                    "Odin overwrite partitions with zeros",
                    JobOutput::OdinZeroPartitions,
                    move |tx| {
                        odin_zero_partitions_job(&tx, device, selected, dry_run);
                    },
                );
            }
            Err(message) => app.log_line(message),
        }
    }
}

/// Trabajo del job de lectura (hilo de trabajo, nunca UI):
/// abre la sesión con reintentos, lee el PIT y lo respalda,
/// manda la lista por centinelas, reinicia a Download,
/// espera la reaparición (30 s, Stop-aware) y reabre la
/// sesión para comprobarla. Si el equipo no reaparece o no
/// contesta LOKE, error claro y SIN escribir nada (la lista
/// queda visible, pero la limpieza reabrirá y fallará igual).
fn odin_zero_partitions_read_job(tx: &Sender<String>, device: UsbDevice) {
    send_line(
        tx,
        &format!(
            "Odin: reading PIT of {} to list partitions",
            device.display()
        ),
    );
    let mut session = match OdinSession::begin_by_id_with_retries(
        device.id,
        ODIN_OPEN_MAX_ATTEMPTS,
    ) {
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
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            send_line(tx, &format!("Could not read PIT: {error}"));
            let _ = session.end_session();
            return;
        }
    };
    match crate::samsung::odin::save_pit_backup(&pit) {
        Ok(path) => send_line(tx, &format!("PIT backup saved: {}", path.display())),
        Err(error) => send_line(tx, &format!("PIT read, but backup failed: {error}")),
    }
    send_line(tx, "[pit-partitions-begin]");
    send_block(tx, &pit.display());
    for entry in &pit.entries {
        send_line(
            tx,
            &format!(
                "[pit-partition]\t{}\t{}\t{}\t{}\t{}\t{}",
                entry.name,
                entry.binary_type,
                entry.device_type,
                entry.partition_id,
                entry.block_size,
                entry.block_count
            ),
        );
    }
    send_line(
        tx,
        &format!("[pit-partitions-end] {} partitions", pit.entries.len()),
    );
    match session.finish_to_download() {
        Ok(()) => send_line(tx, "Device rebooted to Download Mode; waiting for it to come back..."),
        Err(error) => send_line(
            tx,
            &format!("Could not return the device to Download Mode ({error}); waiting for it to come back anyway..."),
        ),
    }
    let Some(device) = OdinSession::wait_for_download_device(ODIN_REAPPEAR_TIMEOUT) else {
        send_line(
            tx,
            "The device did not come back in Download Mode within 30 s (or the wait was stopped): nothing written, try again.",
        );
        return;
    };
    send_line(
        tx,
        &format!("Device is back in Download Mode: {}", device.display()),
    );
    match OdinSession::begin_by_id_with_retries(device.id, ODIN_OPEN_MAX_ATTEMPTS) {
        Ok(mut reopened) => {
            send_line(
                tx,
                &format!(
                    "Odin protocol v{} ({}) — session reopened after reboot. Select partitions above to overwrite with zeros.",
                    reopened.protocol_version,
                    reopened.transport_description()
                ),
            );
            let _ = reopened.end_session();
        }
        Err(error) => {
            send_line(
                tx,
                &format!("The device came back, but Download/Odin could not be reopened: {error}. Nothing written."),
            );
        }
    }
}

/// Trabajo del job de limpieza con ceros (hilo de trabajo,
/// nunca UI): reabre la sesión con reintentos y llama a
/// overwrite_partitions_with_zeros_and_reboot(), que flashea
/// ceros en cada partición elegida y reinicia al sistema.
/// En dry-run se muestra además el plan validado.
fn odin_zero_partitions_job(
    tx: &Sender<String>,
    device: UsbDevice,
    selected: Vec<PitEntry>,
    dry_run: bool,
) {
    let names: Vec<&str> = selected.iter().map(|entry| entry.name.as_str()).collect();
    send_line(
        tx,
        &format!(
            "Odin: overwriting partitions {} of {} with zeros (NOT a real erase)",
            names.join(", "),
            device.display()
        ),
    );
    let mut session = match OdinSession::begin_by_id_with_retries(
        device.id,
        ODIN_OPEN_MAX_ATTEMPTS,
    ) {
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
        send_line(tx, "DRY-RUN enabled: nothing is sent to the device.");
    }
    // El helper ya cierra la sesión y reinicia al sistema
    // tras una escritura real; en dry-run o si la escritura
    // falla la sesión sigue abierta y se cierra aquí.
    let mut session_closed = false;
    match session.overwrite_partitions_with_zeros_and_reboot(&selected) {
        Ok(outcome) => {
            if dry_run {
                send_line(tx, "Dry-run OK (nothing written):");
                send_block(tx, &session.dry_run_plan());
            } else {
                session_closed = true;
                for (name, size) in &outcome.overwritten {
                    send_line(tx, &format!("{name}: {size} zero bytes written."));
                }
                if outcome.reboot_sent {
                    send_line(
                        tx,
                        "Reboot sent: the phone boots to the system; the wipe only takes effect on a normal boot.",
                    );
                } else {
                    send_line(
                        tx,
                        "Could not send the reboot; the write already happened, reboot the phone by hand.",
                    );
                }
            }
        }
        Err(error) => {
            if dry_run {
                send_line(tx, "Dry-run (nothing sent):");
                send_block(tx, &session.dry_run_plan());
            }
            send_line(tx, &format!("Zero-overwrite failed: {error}"));
            send_line(tx, "The device was not rebooted.");
        }
    }
    if !session_closed {
        let _ = session.end_session();
    }
}
