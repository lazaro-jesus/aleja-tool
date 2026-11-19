// panels_adb.rs — Paneles ADB (shell, listar /sdcard) y Fastboot
// (getvar) para la GUI egui.
//
// Espejo de menu.rs (adb_shell, adb_list_sdcard,
// fastboot_getvar): llaman a las MISMAS APIs, pero todo el
// trabajo USB que bloquea va por GuiApp::spawn_job, nunca en
// el hilo de UI. Los resultados del job llegan al log de
// GuiApp por el canal y a la salida propia del panel (ver
// show_output en panels_devices.rs): el truncado del registro
// global no puede desplazarla.
//
// El ADB va por la cadena completa (transport::open_adb_shell):
// adb.exe primero (embebido o instalado), USB propio de
// respaldo, recuperación automática con kill-server/
// start-server. El listado /sdcard usa `ls` del CLI cuando la
// vía es CLI y el sync propio solo como respaldo USB (no se
// duplica la lógica que el CLI ya cubre).
//
// La clave RSA del host nunca vive en GuiApp: cada job la carga
// dentro de su hilo con AdbKey::load_or_generate, desde una copia
// del PathBuf (app.key_path o la ruta por defecto de adb).

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use eframe::egui;

use crate::adb::auth::AdbKey;
use crate::adb::cli::{self, AdbRebootMode};
use crate::adb::sync::SyncClient;
use crate::adb::transport::{AdbShell, AdbTransport, OpenedAdbShell, open_adb_shell};
use crate::core::bulk_channel::ChannelError;
use crate::core::device_info::read_adb_info;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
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
    /// Salida propia del último Test ADB.
    pub test_output: Vec<String>,
    /// Salida propia del último reboot o lectura de info por
    /// ADB (panel ADB: reboot e info).
    pub reboot_output: Vec<String>,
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
            test_output: Vec::new(),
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

/// Abre una shell ADB para el equipo elegido con la cadena
/// completa (transport::open_adb_shell): adb.exe primero
/// (embebido o instalado), USB propio de respaldo, recuperación
/// automática con kill-server/start-server + reintento. La clave
/// RSA solo la usa el USB propio: si no se puede cargar, se
/// avisa y se sigue (el CLI no la necesita). La usa también
/// panels_devices (info), panels_frp (bypass) y panels_xiaomi
/// (EDL por ADB): un solo sitio para la cadena, sin duplicarla.
pub(crate) fn open_adb_shell_for(
    device: &UsbDevice,
    key_path: Option<PathBuf>,
    tx: &Sender<String>,
) -> Result<OpenedAdbShell, ChannelError> {
    let key = match key_path.or_else(AdbKey::default_path) {
        Some(path) => match AdbKey::load_or_generate(&path) {
            Ok(key) => Some(key),
            Err(error) => {
                send_line(
                    tx,
                    &format!(
                        "ADB key unavailable ({error}); USB propio sin clave (el CLI no la necesita)"
                    ),
                );
                None
            }
        },
        None => None,
    };
    let serial = device.serial_number.clone().unwrap_or_default();
    let mut log = |line: &str| send_line(tx, line);
    let opened = open_adb_shell(device.id, &serial, key.as_ref(), &mut log)?;
    send_line(
        tx,
        &format!("ADB por {} (serie {})", opened.via.label(), opened.serial),
    );
    Ok(opened)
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
        let key_path = app.key_path.clone();
        app.spawn_job("ADB shell", JobOutput::AdbShell, move |tx| {
            match open_adb_shell_for(&device, key_path, &tx) {
                Ok(mut opened) => match opened.shell.shell(&command) {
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

/// Panel de listado ADB: botón Listar /sdcard. Por CLI lista con
/// `adb shell ls`; por USB (respaldo) abre SyncClient y lista la
/// ruta con list_dir, como menu.rs::adb_list_sdcard (sync v1).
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
        let key_path = app.key_path.clone();
        app.spawn_job("ADB list", JobOutput::AdbList, move |tx| {
            match open_adb_shell_for(&device, key_path, &tx) {
                Ok(opened) => match opened.shell {
                    // Vía CLI: el listado es `ls` por adb.exe.
                    AdbTransport::Cli(mut cli) => {
                        match cli.shell(&format!("ls -la {path}")) {
                            Ok(output) => {
                                send_line(&tx, &format!("{path} (por adb.exe, ls):"));
                                send_block(&tx, &output);
                            }
                            Err(error) => send_line(
                                &tx,
                                &format!("No se pudo listar {path}: {error}"),
                            ),
                        }
                    }
                    // Vía USB (respaldo): el sync propio, como
                    // antes. Es el único uso que queda del
                    // SyncClient en los paneles.
                    AdbTransport::Usb(mut connection) => {
                        match SyncClient::open(&mut connection) {
                            Ok(mut sync) => {
                                match sync.list_dir(&path) {
                                    Ok(entries) => {
                                        send_line(
                                            &tx,
                                            &format!(
                                                "{path} ({} entradas, por USB propio):",
                                                entries.len()
                                            ),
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
                                    Err(error) => send_line(
                                        &tx,
                                        &format!("No se pudo listar {path}: {error}"),
                                    ),
                                }
                                let _ = sync.quit();
                            }
                            Err(error) => {
                                send_line(&tx, &format!("No se pudo abrir sync: {error}"))
                            }
                        }
                    }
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

/// Panel de reboot por ADB + lectura de info: un botón por
/// modo de reinicio (system, bootloader, recovery, download,
/// sideload, fastboot) y un botón para leer la información del
/// equipo por ADB.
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
    ui.label("Reboot (por adb.exe, embebido o instalado): el reinicio corta la conexión ADB; el equipo vuelve en el modo elegido.");
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        for mode in AdbRebootMode::ALL {
            let label = format!("Reboot: {}", mode.label());
            if ui
                .add_enabled(!busy, egui::Button::new(label))
                .clicked()
            {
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
        let key_path = app.key_path.clone();
        app.spawn_job("ADB info", JobOutput::AdbReboot, move |tx| {
            match open_adb_shell_for(&device, key_path, &tx) {
                Ok(mut opened) => match read_adb_info(&mut opened.shell) {
                    Ok(info) => send_block(&tx, &info.display()),
                    Err(error) => {
                        send_line(&tx, &format!("No se pudo leer la información: {error}"))
                    }
                },
                Err(error) => {
                    send_line(&tx, &format!("No se pudo conectar por ADB: {error}"))
                }
            }
        });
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
fn adb_reboot_job(
    tx: &Sender<String>,
    display: &str,
    serial: &str,
    mode: AdbRebootMode,
) {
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
