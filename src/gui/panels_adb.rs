// panels_adb.rs — Paneles ADB (shell, listar /sdcard) y Fastboot
// (getvar) para la GUI egui.
//
// Espejo de menu.rs (adb_shell, adb_list_sdcard,
// fastboot_getvar): llaman a las MISMAS APIs (AdbConnection,
// SyncClient, FastbootConnection), pero todo el trabajo USB que
// bloquea va por GuiApp::spawn_job, nunca en el hilo de UI. Los
// resultados del job llegan al log de GuiApp por el canal y a la
// salida propia del panel (ver show_output en
// panels_devices.rs): el truncado del registro global no puede
// desplazarla.
//
// La clave RSA del host nunca vive en GuiApp: cada job la carga
// dentro del hilo con AdbKey::load_or_generate, desde una copia
// del PathBuf (app.key_path o la ruta por defecto).

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use eframe::egui;
use nusb::DeviceId;

use crate::adb::sync::SyncClient;
use crate::adb::{AdbAuthOptions, AdbConnection};
use crate::adb::auth::AdbKey;
use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::DeviceMode;
use crate::fastboot::FastbootConnection;

use super::app::{GuiApp, JobOutput};
use super::panels_devices::{
    selected_device_in_mode, selected_device_line, show_output,
};

/// Estado propio de los paneles ADB/Fastboot (lo guarda GuiApp
/// en `adb_state`).
pub struct AdbState {
    /// Comando shell a ejecutar.
    pub shell_cmd: String,
    /// Salida propia de la última shell (vacía = aún no se ha
    /// corrido nada).
    pub shell_output: Vec<String>,
    /// Ruta a listar por sync (por defecto /sdcard).
    pub list_path: String,
    /// Salida propia del último listado.
    pub list_output: Vec<String>,
    /// Variable Fastboot a leer (vacío = las habituales).
    pub fastboot_var: String,
    /// Salida propia del último getvar.
    pub fastboot_output: Vec<String>,
}

impl Default for AdbState {
    fn default() -> Self {
        Self {
            shell_cmd: String::new(),
            shell_output: Vec::new(),
            list_path: "/sdcard".to_string(),
            list_output: Vec::new(),
            fastboot_var: String::new(),
            fastboot_output: Vec::new(),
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

/// Abre una conexión ADB al equipo, con autenticación RSA si hay
/// clave y sin ella si no hay clave o no se pudo cargar (como
/// menu.rs::connect_adb). La clave se carga dentro del job, desde
/// app.key_path o la ruta por defecto de adb.
pub(crate) fn connect_adb_by_id(
    device_id: DeviceId,
    key_path: Option<PathBuf>,
    tx: &Sender<String>,
) -> Result<AdbConnection, ChannelError> {
    let path = key_path.or_else(AdbKey::default_path);
    match path {
        Some(path) => match AdbKey::load_or_generate(&path) {
            Ok(key) => AdbConnection::connect_with_auth_by_id(
                device_id,
                &key,
                AdbAuthOptions::default(),
            ),
            Err(error) => {
                send_line(
                    tx,
                    &format!("ADB key unavailable ({error}); trying without auth"),
                );
                AdbConnection::connect_by_id(device_id)
            }
        },
        None => AdbConnection::connect_by_id(device_id),
    }
}

/// Panel de shell ADB: entrada de comando + botón Ejecutar.
/// Conecta con autenticación y corre connection.shell(cmd) en un
/// job; la salida va al log y al área de salida del panel.
pub fn show_adb_shell(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("ADB shell");
    ui.label(selected_device_line(app));
    let device = match selected_device_in_mode(app, DeviceMode::Adb) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            show_output(ui, &app.adb_state.shell_output, app.is_busy());
            return;
        }
    };
    ui.horizontal(|ui| {
        ui.label("Comando:");
        ui.add(
            egui::TextEdit::singleline(&mut app.adb_state.shell_cmd)
                .hint_text("getprop ro.product.model")
                .desired_width(f32::INFINITY),
        );
    });
    let command = app.adb_state.shell_cmd.trim().to_string();
    let busy = app.is_busy();
    if ui
        .add_enabled(
            !busy && !command.is_empty(),
            egui::Button::new("Ejecutar"),
        )
        .clicked()
    {
        let device_id = device.id;
        let key_path = app.key_path.clone();
        app.spawn_job("ADB shell", JobOutput::AdbShell, move |tx| {
            match connect_adb_by_id(device_id, key_path, &tx) {
                Ok(mut connection) => match connection.shell(&command) {
                    Ok(output) => {
                        send_line(&tx, &format!("$ {command}"));
                        send_block(&tx, &output);
                    }
                    Err(error) => send_line(&tx, &format!("shell falló: {error}")),
                },
                Err(error) => {
                    send_line(&tx, &format!("No se pudo conectar por ADB: {error}"))
                }
            }
            // JOB_DONE lo manda el guarda de spawn_job al salir
            // del hilo (también si el trabajo entra en pánico).
        });
    }
    if app.is_busy() {
        ui.label("Ejecutando…");
    }
    show_output(ui, &app.adb_state.shell_output, app.is_busy());
}

/// Panel de listado ADB por sync: botón Listar /sdcard. Abre
/// SyncClient y lista la ruta con list_dir, como
/// menu.rs::adb_list_sdcard (sync v1).
pub fn show_adb_list(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("ADB: listar /sdcard");
    ui.label(selected_device_line(app));
    let device = match selected_device_in_mode(app, DeviceMode::Adb) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            show_output(ui, &app.adb_state.list_output, app.is_busy());
            return;
        }
    };
    ui.horizontal(|ui| {
        ui.label("Ruta:");
        ui.add(
            egui::TextEdit::singleline(&mut app.adb_state.list_path)
                .hint_text("/sdcard")
                .desired_width(f32::INFINITY),
        );
    });
    let path = app.adb_state.list_path.trim().to_string();
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy && !path.is_empty(), egui::Button::new("Listar"))
        .clicked()
    {
        let device_id = device.id;
        let key_path = app.key_path.clone();
        app.spawn_job("ADB list", JobOutput::AdbList, move |tx| {
            match connect_adb_by_id(device_id, key_path, &tx) {
                Ok(mut connection) => match SyncClient::open(&mut connection) {
                    Ok(mut sync) => {
                        match sync.list_dir(&path) {
                            Ok(entries) => {
                                send_line(
                                    &tx,
                                    &format!("{path} ({} entradas):", entries.len()),
                                );
                                for entry in &entries {
                                    let kind = if entry.is_dir() {
                                        "dir"
                                    } else {
                                        "archivo"
                                    };
                                    send_line(
                                        &tx,
                                        &format!(
                                            "  {} ({} bytes, {})",
                                            entry.name, entry.size, kind
                                        ),
                                    );
                                }
                            }
                            Err(error) => {
                                send_line(&tx, &format!("No se pudo listar {path}: {error}"))
                            }
                        }
                        let _ = sync.quit();
                    }
                    Err(error) => send_line(&tx, &format!("No se pudo abrir sync: {error}")),
                },
                Err(error) => {
                    send_line(&tx, &format!("No se pudo conectar por ADB: {error}"))
                }
            }
            // JOB_DONE lo manda el guarda de spawn_job al salir
            // del hilo (también si el trabajo entra en pánico).
        });
    }
    if app.is_busy() {
        ui.label("Listando…");
    }
    show_output(ui, &app.adb_state.list_output, app.is_busy());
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
/// botón Getvar. Abre FastbootConnection::open_by_id y llama a
/// getvar en un job; con el nombre vacío lee las habituales.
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
    if ui
        .add_enabled(!busy, egui::Button::new("Getvar"))
        .clicked()
    {
        let device_id = device.id;
        app.spawn_job("Fastboot getvar", JobOutput::Fastboot, move |tx| {
            match FastbootConnection::open_by_id(device_id) {
                Ok(mut connection) => {
                    if name.is_empty() {
                        for var in COMMON_VARS {
                            match connection.get_var(var) {
                                Ok(value) => {
                                    send_line(&tx, &format!("  {var} = {value}"))
                                }
                                Err(error) => {
                                    send_line(&tx, &format!("  {var}: {error}"))
                                }
                            }
                        }
                    } else {
                        match connection.get_var(&name) {
                            Ok(value) => {
                                send_line(&tx, &format!("  {name} = {value}"))
                            }
                            Err(error) => {
                                send_line(&tx, &format!("  {name}: {error}"))
                            }
                        }
                    }
                }
                Err(error) => {
                    send_line(&tx, &format!("No se pudo conectar por Fastboot: {error}"))
                }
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
