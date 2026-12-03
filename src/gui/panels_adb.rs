// panels_adb.rs — Paneles ADB / Fastboot para la GUI egui.
//
// Espejo de menu.rs (adb_reboot, adb_read_info,
// fastboot_reboot): llaman a las MISMAS APIs, pero todo el
// trabajo USB que bloquea va por GuiApp::spawn_job, nunca en
// el hilo de UI. Los resultados del job llegan al log de
// GuiApp por el canal y a la salida propia del panel (ver
// show_output en panels_devices.rs): el truncado del registro
// global no puede desplazarla.
//
// ADB y Fastboot se ejecutan mediante los binarios de
// platform-tools (incluidos primero, instalación existente después).
//
use std::path::Path;
use std::sync::mpsc::Sender;

use eframe::egui;

use crate::adb::cli::{self, AdbRebootMode};
use crate::adb::transport::{open_adb_shell, OpenedAdbShell};
use crate::core::bulk_channel::ChannelError;
use crate::device_info::{read_adb_info, read_fastboot_info};
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::fastboot::{FastbootCli, FastbootRebootMode, FastbootScript, diagnose_after_flash};

use super::app::{
    GuiApp, JobEvent, JobOutput, panel_button_enabled, row_button, row_button_enabled,
};
use super::pickers;
use super::theme::{error_text_color, warning_text_color};
use super::panels_devices::{selected_device_in_mode, selected_device_line, show_output};

/// Estado propio de los paneles ADB/Fastboot (lo guarda GuiApp
/// en `adb_state`).
#[derive(Default)]
pub struct AdbState {
    /// Salida propia del último reboot o lectura de info por Fastboot.
    pub fastboot_reboot_output: Vec<String>,
    /// Salida propia del último reboot o lectura de info por
    /// ADB (panel ADB: reboot e info).
    pub reboot_output: Vec<String>,
    /// Flash por Fastboot: partición y fichero a flashear.
    pub fastboot_flash_partition: String,
    pub fastboot_flash_file: String,
    /// Diagnóstico post-flash (opt-in, por defecto apagado):
    /// tras flashear, reiniciar a sistema y leer build, slot
    /// y kernel por ADB.
    pub fastboot_flash_diagnose: bool,
    /// Erase por Fastboot: partición a borrar.
    pub fastboot_erase_partition: String,
    /// Script de flasheo (.bat/.xml): ruta, pasos parseados y
    /// error de parseo.
    pub fastboot_script_path: String,
    pub fastboot_script: Option<FastbootScript>,
    pub fastboot_script_error: String,
    /// Peticiones pendientes de confirmación (flash / erase /
    /// script) y último error de validación.
    pub fastboot_confirm_flash: bool,
    pub fastboot_flash_pending: Option<FastbootFlashRequest>,
    pub fastboot_confirm_erase: bool,
    pub fastboot_erase_pending: Option<String>,
    pub fastboot_confirm_script: bool,
    pub fastboot_error: String,
}

/// Petición de flasheo por Fastboot pendiente de confirmación.
#[derive(Clone, Debug)]
pub struct FastbootFlashRequest {
    pub partition: String,
    pub file: String,
    /// Diagnóstico post-flash pedido (reiniciar a sistema y
    /// leer build, slot y kernel por ADB tras el flash).
    pub diagnose: bool,
}

/// Manda una línea al log (por el canal del job). Si el receptor
/// ya no está, se ignora: el job sigue su curso.
pub(crate) fn send_line(tx: &Sender<JobEvent>, line: &str) {
    send_event(tx, JobEvent::Log(line.to_string()));
}

/// Manda un bloque de texto línea a línea, para que cada línea
/// sea una entrada propia del log.
pub(crate) fn send_block(tx: &Sender<JobEvent>, block: &str) {
    for line in block.lines() {
        send_line(tx, line);
    }
}

/// Manda un evento estructurado al canal del job (P1-4): los
/// datos que la UI necesita (una partición, una fase, el
/// estado del seccfg...) viajan tipados, no parseando el
/// texto del log. Si el receptor ya no está, se ignora.
pub(crate) fn send_event(tx: &Sender<JobEvent>, event: JobEvent) {
    let _ = tx.send(event);
}

/// Abre una shell ADB para el equipo elegido con `adb.exe`
/// (incluido primero, instalación existente como respaldo).
/// La usan también panels_devices, panels_frp y panels_xiaomi.
pub(crate) fn open_adb_shell_for(
    device: &UsbDevice,
    tx: &Sender<JobEvent>,
) -> Result<OpenedAdbShell, ChannelError> {
    let serial = device.serial_number.clone().unwrap_or_default();
    let mut log = |line: &str| send_line(tx, line);
    let opened = open_adb_shell(&serial, &mut log)?;
    send_line(tx, &format!("ADB por adb.exe (serie {})", opened.serial));
    Ok(opened)
}

/// Panel de reboot por ADB + lectura de info: un botón por
/// destino (system, download, recovery, bootloader, power off)
/// y un botón para leer la información del equipo por ADB.
///
/// Los reboot van por `adb reboot <modo>` con adb.exe
/// (incluido primero, instalado después: cli::find_adb),
/// NUNCA por USB propio: el comando es del CLI, no del
/// protocolo. El reinicio corta la conexión ADB: es el efecto
/// buscado, no un fallo — el panel lo dice antes de mandar
/// nada. La info se lee con read_adb_info por la cadena
/// completa (open_adb_shell_for) y su display() solo muestra
/// los campos que se pudieron leer, sin huecos ni "-".
pub fn show_adb_reboot(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("ADB: reboot e info");
    ui.label(selected_device_line(app));
    let device = match selected_device_in_mode(app, DeviceMode::Adb) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            show_output(ui, &app.adb_state.reboot_output, app.is_busy());
            return;
        }
    };
    ui.label(
        "Reboot (por adb.exe, incluido o instalado): el equipo entra al modo elegido o se apaga.",
    );
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        for mode in AdbRebootMode::ALL {
            let label = format!("Reboot: {}", mode.label());
            if row_button_enabled(ui, !busy, label).clicked() {
                let serial = device.serial_number.clone().unwrap_or_default();
                let display = device.display();
                app.spawn_job(
                    &format!("ADB reboot {}", mode.label()),
                    JobOutput::AdbReboot,
                    move |tx| {
                        adb_reboot_job(&tx, &display, &serial, mode);
                    },
                );
            }
        }
    });
    ui.separator();
    ui.label("Información del equipo por ADB (solo lectura, sin campos en blanco):");
    if panel_button_enabled(ui, !busy, "Leer información").clicked()
    {
        app.spawn_job(
            "ADB info",
            JobOutput::AdbReboot,
            move |tx| match open_adb_shell_for(&device, &tx) {
                Ok(mut opened) => match read_adb_info(&mut opened.shell) {
                    Ok(info) => send_block(&tx, &info.display()),
                    Err(error) => {
                        send_line(&tx, &format!("No se pudo leer la información: {error}"))
                    }
                },
                Err(error) => send_line(&tx, &format!("No se pudo conectar por ADB: {error}")),
            },
        );
    }
    if app.is_busy() {
        ui.label("Trabajando…");
    }
    show_output(ui, &app.adb_state.reboot_output, app.is_busy());
}

/// Trabajo del job de reboot (hilo de trabajo, nunca UI):
/// localiza adb.exe (incluido primero) y manda
/// `adb reboot <modo>` para la serie del equipo. No abre
/// shell ni toca el USB propio.
fn adb_reboot_job(tx: &Sender<JobEvent>, display: &str, serial: &str, mode: AdbRebootMode) {
    let Some(location) = cli::find_adb() else {
        send_line(tx, "No hay adb.exe (ni incluido ni instalado).");
        return;
    };
    send_line(
        tx,
        &format!(
            "Reiniciando {display} en modo {} (adb.exe {})...",
            mode.label(),
            location.source.label()
        ),
    );
    match cli::reboot(&location.adb, serial, mode) {
        Ok(()) => send_line(
            tx,
            &format!(
                "Reboot enviado: el equipo se reinicia en modo {} (la conexión ADB se corta, es normal).",
                mode.label()
            ),
        ),
        Err(error) => send_line(tx, &format!("Reboot falló: {error}")),
    }
}

/// Panel de Fastboot: botones de reinicio por destino y lectura de información.
pub fn show_fastboot_reboot(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Fastboot: reboot e info");
    ui.label(selected_device_line(app));
    let device = match selected_device_in_mode(app, DeviceMode::Fastboot) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            show_output(ui, &app.adb_state.fastboot_reboot_output, app.is_busy());
            return;
        }
    };
    ui.label("Los destinos OEM dependen del dispositivo. EDL requiere el bootloader desbloqueado.");
    let serial = device.serial_number.clone().unwrap_or_default();
    let display = device.display();
    let busy = app.is_busy();
    ui.horizontal_wrapped(|ui| {
        for mode in FastbootRebootMode::ALL {
            let label = format!("Reboot: {}", mode.label());
            if row_button_enabled(ui, !busy, label).clicked() {
                let serial = serial.clone();
                let display = display.clone();
                app.spawn_job(
                    &format!("Fastboot reboot {}", mode.label()),
                    JobOutput::FastbootReboot,
                    move |tx| fastboot_reboot_job(&tx, &display, &serial, mode),
                );
            }
        }
    });
    ui.separator();
    if panel_button_enabled(ui, !busy, "Leer información").clicked()
    {
        let serial = serial.clone();
        app.spawn_job("Fastboot info", JobOutput::FastbootReboot, move |tx| {
            match FastbootCli::connect(&serial) {
                Ok(mut connection) => match read_fastboot_info(&mut connection) {
                    Ok(info) => send_block(&tx, &info.display()),
                    Err(error) => {
                        send_line(&tx, &format!("No se pudo leer la información: {error}"))
                    }
                },
                Err(error) => send_line(&tx, &format!("No se pudo conectar por Fastboot: {error}")),
            }
        });
    }
    ui.separator();
    ui.heading("Fastboot: flash");
    ui.colored_label(
        warning_text_color(ui.visuals().dark_mode),
        "Fastboot no puede leer particiones: no hay respaldo previo. El punto de restauración son los ficheros del firmware.",
    );
    ui.label("Partición (p. ej. boot, init_boot, super):");
    ui.text_edit_singleline(&mut app.adb_state.fastboot_flash_partition);
    ui.label("Imagen:");
    pickers::open_file_field(
        ui,
        &mut app.adb_state.fastboot_flash_file,
        pickers::FASTBOOT_IMAGE_FILTERS,
        None,
    );
    ui.checkbox(
        &mut app.adb_state.fastboot_flash_diagnose,
        "Diagnóstico post-flash: reiniciar a sistema y leer build, slot y kernel por ADB (hasta 2 min; si ADB no aparece, solo queda un aviso)",
    );
    if !app.adb_state.fastboot_error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.adb_state.fastboot_error.clone(),
        );
    }
    if panel_button_enabled(ui, !busy, "Flashear partición").clicked() {
        app.adb_state.fastboot_error.clear();
        let partition = app.adb_state.fastboot_flash_partition.trim().to_string();
        if partition.is_empty() {
            app.adb_state.fastboot_error =
                "Partition name is empty (e.g. boot, init_boot).".to_string();
        } else {
            let file = app.adb_state.fastboot_flash_file.trim().to_string();
            if file.is_empty() {
                app.adb_state.fastboot_error = "Image file is empty.".to_string();
            } else if !Path::new(&file).is_file() {
                app.adb_state.fastboot_error =
                    format!("No existe el fichero: {file}");
            } else {
                app.pin_confirm_device(Some(&device));
                app.adb_state.fastboot_flash_pending = Some(FastbootFlashRequest {
                    partition,
                    file,
                    diagnose: app.adb_state.fastboot_flash_diagnose,
                });
                app.adb_state.fastboot_confirm_flash = true;
            }
        }
    }
    ui.separator();
    ui.label("Borrar partición (erase, sin respaldo posible):");
    ui.text_edit_singleline(&mut app.adb_state.fastboot_erase_partition);
    if panel_button_enabled(ui, !busy, "Borrar partición").clicked() {
        app.adb_state.fastboot_error.clear();
        let partition = app.adb_state.fastboot_erase_partition.trim().to_string();
        if partition.is_empty() {
            app.adb_state.fastboot_error =
                "Partition name is empty (e.g. userdata).".to_string();
        } else {
            app.pin_confirm_device(Some(&device));
            app.adb_state.fastboot_erase_pending = Some(partition);
            app.adb_state.fastboot_confirm_erase = true;
        }
    }
    ui.separator();
    ui.label("Script de flasheo (.bat estilo Xiaomi o .xml estilo Motorola):");
    pickers::open_file_field(
        ui,
        &mut app.adb_state.fastboot_script_path,
        pickers::SCRIPT_FILTERS,
        None,
    );
    if row_button_enabled(ui, !busy, "Cargar script").clicked() {
        app.adb_state.fastboot_script_error.clear();
        let path = app.adb_state.fastboot_script_path.trim().to_string();
        if path.is_empty() {
            app.adb_state.fastboot_script_error = "Script path is empty.".to_string();
            app.adb_state.fastboot_script = None;
        } else {
            match FastbootScript::parse_file(Path::new(&path)) {
                Ok(script) => app.adb_state.fastboot_script = Some(script),
                Err(error) => {
                    app.adb_state.fastboot_script = None;
                    app.adb_state.fastboot_script_error = error;
                }
            }
        }
    }
    if !app.adb_state.fastboot_script_error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.adb_state.fastboot_script_error.clone(),
        );
    }
    let script_preview = app.adb_state.fastboot_script.clone();
    if let Some(script) = script_preview {
        ui.label(format!(
            "{}: {} pasos (se ejecutan en orden y se aborta en el primero que falle)",
            script.source_name,
            script.steps.len()
        ));
        egui::ScrollArea::vertical()
            .max_height(150.0)
            .show(ui, |ui| {
                for line in script.describe() {
                    ui.label(line);
                }
            });
        if panel_button_enabled(ui, !busy, "Ejecutar script").clicked() {
            app.pin_confirm_device(Some(&device));
            app.adb_state.fastboot_confirm_script = true;
        }
    }
    show_fastboot_flash_confirm_window(app, ui);
    show_fastboot_erase_confirm_window(app, ui);
    show_fastboot_script_confirm_window(app, ui);
    if app.is_busy() {
        ui.label("Trabajando…");
    }
    show_output(ui, &app.adb_state.fastboot_reboot_output, app.is_busy());
}

fn fastboot_reboot_job(tx: &Sender<JobEvent>, display: &str, serial: &str, mode: FastbootRebootMode) {
    send_line(
        tx,
        &format!(
            "Reiniciando {display} en modo {} por Fastboot...",
            mode.label()
        ),
    );
    match FastbootCli::connect(serial).and_then(|mut connection| connection.reboot(mode)) {
        Ok(()) => send_line(
            tx,
            &format!(
                "Reboot {} enviado; el equipo puede desconectarse temporalmente.",
                mode.label()
            ),
        ),
        Err(error) => send_line(tx, &format!("Fastboot reboot falló: {error}")),
    }
}

/// Trabajo del job de flasheo por Fastboot (hilo de trabajo,
/// nunca UI): conecta y flashea la partición. Sin respaldo
/// previo posible por fastboot: la confirmación ya se pidió
/// en la ventana modal. Con `diagnose`, tras el flash corre
/// el diagnóstico post-flash (reinicia a sistema y lee por
/// ADB); el diagnóstico nunca convierte un flash bueno en
/// un fallo: si no puede correr, solo deja un aviso.
fn fastboot_flash_job(
    tx: &Sender<JobEvent>,
    display: &str,
    serial: &str,
    partition: &str,
    file: &str,
    diagnose: bool,
) {
    send_line(
        tx,
        &format!("Flasheando {partition} con {file} en {display} por Fastboot..."),
    );
    match FastbootCli::connect(serial) {
        Ok(mut connection) => match connection.flash(partition, Path::new(file), false) {
            Ok(output) => {
                send_block(tx, &output);
                send_line(tx, "Flash OK.");
                if diagnose {
                    let mut log = |line: &str| send_line(tx, line);
                    diagnose_after_flash(&mut connection, serial, &mut log);
                }
            }
            Err(error) => send_line(tx, &format!("Flash falló: {error}")),
        },
        Err(error) => send_line(tx, &format!("No se pudo conectar por Fastboot: {error}")),
    }
}

/// Trabajo del job de borrado por Fastboot (erase).
fn fastboot_erase_job(tx: &Sender<JobEvent>, display: &str, serial: &str, partition: &str) {
    send_line(
        tx,
        &format!("Borrando {partition} en {display} por Fastboot..."),
    );
    match FastbootCli::connect(serial) {
        Ok(mut connection) => match connection.erase(partition) {
            Ok(output) => {
                send_block(tx, &output);
                send_line(tx, "Erase OK.");
            }
            Err(error) => send_line(tx, &format!("Erase falló: {error}")),
        },
        Err(error) => send_line(tx, &format!("No se pudo conectar por Fastboot: {error}")),
    }
}

/// Trabajo del job de script de flasheo: corre los pasos en
/// orden y aborta en el primero que falle (lo dice el
/// ejecutor del script).
fn fastboot_script_job(
    tx: &Sender<JobEvent>,
    display: &str,
    serial: &str,
    script: FastbootScript,
) {
    send_line(
        tx,
        &format!(
            "Ejecutando script {} en {display} por Fastboot ({} pasos)...",
            script.source_name,
            script.steps.len()
        ),
    );
    match FastbootCli::connect(serial) {
        Ok(mut connection) => {
            let mut log = |line: &str| send_line(tx, line);
            if let Err(error) = script.run(&mut connection, &mut log) {
                send_line(tx, &format!("Script abortado: {error}"));
            }
        }
        Err(error) => send_line(tx, &format!("No se pudo conectar por Fastboot: {error}")),
    }
}

fn launch_fastboot_flash_job(
    app: &mut GuiApp,
    device: UsbDevice,
    request: FastbootFlashRequest,
) {
    let serial = device.serial_number.clone().unwrap_or_default();
    let display = device.display();
    app.spawn_job(
        "Fastboot flash",
        JobOutput::FastbootReboot,
        move |tx| {
            fastboot_flash_job(
                &tx,
                &display,
                &serial,
                &request.partition,
                &request.file,
                request.diagnose,
            )
        },
    );
}

fn launch_fastboot_erase_job(app: &mut GuiApp, device: UsbDevice, partition: String) {
    let serial = device.serial_number.clone().unwrap_or_default();
    let display = device.display();
    app.spawn_job(
        "Fastboot erase",
        JobOutput::FastbootReboot,
        move |tx| fastboot_erase_job(&tx, &display, &serial, &partition),
    );
}

fn launch_fastboot_script_job(app: &mut GuiApp, device: UsbDevice, script: FastbootScript) {
    let serial = device.serial_number.clone().unwrap_or_default();
    let display = device.display();
    app.spawn_job(
        "Fastboot script",
        JobOutput::FastbootReboot,
        move |tx| fastboot_script_job(&tx, &display, &serial, script),
    );
}

/// Ventana de confirmación del flasheo por Fastboot. Mismo
/// patrón que el resto de acciones destructivas: equipo
/// fijado al abrir la ventana, fondo bloqueado mientras está
/// abierta, Esc o clic fuera la cierran sin ejecutar nada.
fn show_fastboot_flash_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.adb_state.fastboot_confirm_flash {
        return;
    }
    let Some(request) = app.adb_state.fastboot_flash_pending.clone() else {
        app.adb_state.fastboot_confirm_flash = false;
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-fastboot-flash")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Fastboot flash");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes to the device for real. Fastboot cannot back up the partition first.",
            );
            ui.label(format!("Partition: {}", request.partition));
            ui.label(format!("File: {}", request.file));
            ui.label(format!(
                "Diagnóstico post-flash: {}",
                if request.diagnose {
                    "sí (reinicia a sistema y lee build, slot y kernel por ADB)"
                } else {
                    "no"
                }
            ));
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
        app.adb_state.fastboot_confirm_flash = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::Fastboot) {
            Ok(device) => launch_fastboot_flash_job(app, device, request),
            Err(message) => {
                app.adb_state.fastboot_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Ventana de confirmación del borrado por Fastboot (erase).
fn show_fastboot_erase_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.adb_state.fastboot_confirm_erase {
        return;
    }
    let Some(partition) = app.adb_state.fastboot_erase_pending.clone() else {
        app.adb_state.fastboot_confirm_erase = false;
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-fastboot-erase")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Fastboot erase");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This erases the partition for real. There is no backup and no undo.",
            );
            ui.label(format!("Partition: {partition}"));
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
        app.adb_state.fastboot_confirm_erase = false;
    }
    if confirmed {
        match app.resolve_pinned_device_in_mode(DeviceMode::Fastboot) {
            Ok(device) => launch_fastboot_erase_job(app, device, partition),
            Err(message) => {
                app.adb_state.fastboot_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Ventana de confirmación de la ejecución de un script de
/// flasheo: muestra la lista de pasos antes de correrlos.
fn show_fastboot_script_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.adb_state.fastboot_confirm_script {
        return;
    }
    let Some(script) = app.adb_state.fastboot_script.clone() else {
        app.adb_state.fastboot_confirm_script = false;
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-fastboot-script")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Fastboot script");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This runs every step for real, in order, and aborts at the first failure. Fastboot cannot back up partitions first.",
            );
            ui.label(format!(
                "{}: {} pasos",
                script.source_name,
                script.steps.len()
            ));
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for line in script.describe() {
                        ui.label(line);
                    }
                });
            ui.horizontal(|ui| {
                if row_button(ui, "Run script for real").clicked() {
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
        app.adb_state.fastboot_confirm_script = false;
    }
    if confirmed {
        match app.resolve_pinned_device_in_mode(DeviceMode::Fastboot) {
            Ok(device) => launch_fastboot_script_job(app, device, script),
            Err(message) => {
                app.adb_state.fastboot_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}
