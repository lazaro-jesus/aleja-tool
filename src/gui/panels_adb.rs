// panels_adb.rs — Paneles ADB / Fastboot para la GUI egui.
//
// Espejo de menu.rs (adb_reboot, adb_read_info,
// fastboot_reboot, fastboot_getvar): llaman a las MISMAS APIs, pero todo el
// trabajo USB que bloquea va por GuiApp::spawn_job, nunca en
// el hilo de UI. Los resultados del job llegan al log de
// GuiApp por el canal y a la salida propia del panel (ver
// show_output en panels_devices.rs): el truncado del registro
// global no puede desplazarla.
//
// ADB y Fastboot se ejecutan mediante los binarios de
// platform-tools (embebidos primero, instalación existente después).
//
use std::sync::mpsc::Sender;

use eframe::egui;

use crate::adb::cli::{self, AdbRebootMode};
use crate::adb::transport::{open_adb_shell, OpenedAdbShell};
use crate::core::bulk_channel::ChannelError;
use crate::core::device_info::{read_adb_info, read_fastboot_info};
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::fastboot::{FastbootCli, FastbootRebootMode};

use super::app::{GuiApp, JobOutput};
use super::panels_devices::{selected_device_in_mode, selected_device_line, show_output};

/// Estado propio de los paneles ADB/Fastboot (lo guarda GuiApp
/// en `adb_state`).
pub struct AdbState {
    /// Variable Fastboot a leer (vacío = las habituales).
    pub fastboot_var: String,
    /// Salida propia del último getvar.
    pub fastboot_output: Vec<String>,
    /// Salida propia del último reboot o lectura de info por Fastboot.
    pub fastboot_reboot_output: Vec<String>,
    /// Salida propia del último reboot o lectura de info por
    /// ADB (panel ADB: reboot e info).
    pub reboot_output: Vec<String>,
}

impl Default for AdbState {
    fn default() -> Self {
        Self {
            fastboot_var: String::new(),
            fastboot_output: Vec::new(),
            fastboot_reboot_output: Vec::new(),
            reboot_output: Vec::new(),
        }
    }
}

/// Manda una línea al log (por el canal del job). Si el receptor
/// ya no está, se ignora: el job sigue su curso.
pub(crate) fn send_line(tx: &Sender<String>, line: &str) {
    let _ = tx.send(line.to_string());
}

/// Manda un bloque de texto línea a línea, para que cada línea
/// sea una entrada propia del log.
pub(crate) fn send_block(tx: &Sender<String>, block: &str) {
    for line in block.lines() {
        send_line(tx, line);
    }
}

/// Abre una shell ADB para el equipo elegido con `adb.exe`
/// (embebido primero, instalación existente como respaldo).
/// La usan también panels_devices, panels_frp y panels_xiaomi.
pub(crate) fn open_adb_shell_for(
    device: &UsbDevice,
    tx: &Sender<String>,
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
/// (embebido primero, instalado después: cli::find_adb),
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
        "Reboot (por adb.exe, embebido o instalado): el equipo entra al modo elegido o se apaga.",
    );
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        for mode in AdbRebootMode::ALL {
            let label = format!("Reboot: {}", mode.label());
            if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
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
    if ui
        .add_enabled(!busy, egui::Button::new("Leer información"))
        .clicked()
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
/// localiza adb.exe (embebido primero) y manda
/// `adb reboot <modo>` para la serie del equipo. No abre
/// shell ni toca el USB propio.
fn adb_reboot_job(tx: &Sender<String>, display: &str, serial: &str, mode: AdbRebootMode) {
    let Some(location) = cli::find_adb() else {
        send_line(tx, "No hay adb.exe (ni embebido ni instalado).");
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
            if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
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
    if ui
        .add_enabled(!busy, egui::Button::new("Leer información"))
        .clicked()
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
    if app.is_busy() {
        ui.label("Trabajando…");
    }
    show_output(ui, &app.adb_state.fastboot_reboot_output, app.is_busy());
}

fn fastboot_reboot_job(tx: &Sender<String>, display: &str, serial: &str, mode: FastbootRebootMode) {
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

/// Variables habituales de Fastboot, las mismas que pide
/// menu.rs::fastboot_getvar cuando se deja la línea vacía.
const COMMON_VARS: &[&str] = &[
    "product",
    "version",
    "version-bootloader",
    "version-baseband",
    "serialno",
    "secure",
    "unlocked",
    "battery-voltage",
    "current-slot",
];

/// Panel de Fastboot getvar: entrada de nombre de variable +
/// botón Getvar. Ejecuta `fastboot.exe getvar` en un job; con el
/// nombre vacío lee las habituales.
pub fn show_fastboot(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Fastboot getvar");
    ui.label(selected_device_line(app));
    let device = match selected_device_in_mode(app, DeviceMode::Fastboot) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            show_output(ui, &app.adb_state.fastboot_output, app.is_busy());
            return;
        }
    };
    ui.horizontal(|ui| {
        ui.label("Variable:");
        ui.add(
            egui::TextEdit::singleline(&mut app.adb_state.fastboot_var)
                .hint_text("vacío = variables habituales")
                .desired_width(f32::INFINITY),
        );
    });
    let name = app.adb_state.fastboot_var.trim().to_string();
    let busy = app.is_busy();
    if ui.add_enabled(!busy, egui::Button::new("Getvar")).clicked() {
        let serial = device.serial_number.clone().unwrap_or_default();
        app.spawn_job("Fastboot getvar", JobOutput::Fastboot, move |tx| {
            match FastbootCli::connect(&serial) {
                Ok(mut connection) => {
                    if name.is_empty() {
                        for var in COMMON_VARS {
                            match connection.get_var(var) {
                                Ok(value) => send_line(&tx, &format!("  {var} = {value}")),
                                Err(error) => send_line(&tx, &format!("  {var}: {error}")),
                            }
                        }
                    } else {
                        match connection.get_var(&name) {
                            Ok(value) => send_line(&tx, &format!("  {name} = {value}")),
                            Err(error) => send_line(&tx, &format!("  {name}: {error}")),
                        }
                    }
                }
                Err(error) => send_line(&tx, &format!("No se pudo conectar por Fastboot: {error}")),
            }
            // JOB_DONE lo manda el guarda de spawn_job al salir
            // del hilo (también si el trabajo entra en pánico).
        });
    }
    if app.is_busy() {
        ui.label("Leyendo…");
    }
    show_output(ui, &app.adb_state.fastboot_output, app.is_busy());
}
