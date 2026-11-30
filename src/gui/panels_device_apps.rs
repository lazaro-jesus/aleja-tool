// panels_device_apps.rs — Panel de apps del equipo por
// ADB para la GUI egui.
//
// Lista las apps instaladas (`pm list packages -f`), con
// buscador y filtro sistema/terceros; por app, Backup (baja
// los APK con `adb pull`, nunca los datos) y Desinstalar
// (con confirmación modal, como exige la revisión
// profunda, ítem 4: el equipo queda fijado mientras la
// ventana está abierta).
//
// Todo el trabajo corre por GuiApp::spawn_job, nunca en el
// hilo de UI; el listado vuelve como JobEvent::DeviceApps
// y queda en el estado del panel.

use std::path::PathBuf;

use eframe::egui;

use crate::adb::cli::{self, CliShell};
use crate::adb::device_apps::{self, DeviceApp};
use crate::core::usb_monitor::{DeviceMode, UsbDevice};

use super::app::{GuiApp, JobEvent, JobOutput};
use super::panels_adb::{send_event, send_line};
use super::panels_devices::{selected_device_in_mode, selected_device_line, show_output};
use super::pickers::pick_folder;
use super::theme::{error_text_color, ok_text_color};

/// Filtro del listado de apps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppFilter {
    /// Todas las apps.
    #[default]
    All,
    /// Solo apps del sistema.
    System,
    /// Solo apps de terceros.
    ThirdParty,
}

impl AppFilter {
    /// Todos los filtros, en el orden del desplegable.
    pub const ALL: [AppFilter; 3] = [AppFilter::All, AppFilter::System, AppFilter::ThirdParty];

    /// Etiqueta del desplegable.
    pub fn label(self) -> &'static str {
        match self {
            AppFilter::All => "Todas",
            AppFilter::System => "Solo sistema",
            AppFilter::ThirdParty => "Solo terceros",
        }
    }

    /// ¿Pasa la app por este filtro?
    pub fn matches(self, app: &DeviceApp) -> bool {
        match self {
            AppFilter::All => true,
            AppFilter::System => app.system,
            AppFilter::ThirdParty => !app.system,
        }
    }
}

/// Estado del panel.
pub struct DeviceAppsState {
    /// Apps listadas (las del último listado).
    pub apps: Vec<DeviceApp>,
    /// ¿Ya se pidió el listado al abrir el panel?
    pub loaded: bool,
    /// Texto del buscador (filtra por paquete, sin
    /// distinguir mayúsculas).
    pub search: String,
    /// Filtro sistema/terceros.
    pub filter: AppFilter,
    /// Carpeta de backup elegida (vacía = por defecto:
    /// app-backups/<serial>/<paquete>/ junto al .exe).
    pub backup_dir: String,
    /// Conservar los datos de la app al desinstalar (-k).
    pub keep_data: bool,
    /// Mensaje de estado (errores de validación, aviso de
    /// equipo cambiado...).
    pub status: String,
    /// Salida del trabajo en curso.
    pub output: Vec<String>,
    /// ¿Está abierta la ventana de confirmación de
    /// desinstalación?
    pub confirm_uninstall: bool,
    /// App cuya desinstalación se está confirmando.
    pub pending_uninstall: Option<DeviceApp>,
}

impl Default for DeviceAppsState {
    fn default() -> Self {
        Self {
            apps: Vec::new(),
            loaded: false,
            search: String::new(),
            filter: AppFilter::default(),
            backup_dir: String::new(),
            keep_data: false,
            status: String::new(),
            output: Vec::new(),
            confirm_uninstall: false,
            pending_uninstall: None,
        }
    }
}

pub fn show_device_apps(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Apps del equipo (ADB)");
    ui.label(selected_device_line(app));
    ui.separator();

    let device = selected_device_in_mode(app, DeviceMode::Adb);
    let dry_run = app.dry_run;
    let busy = app.is_busy();
    if dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN activado: el backup solo mostrará el plan y la desinstalación solo el comando, sin tocar el equipo.",
        );
    }
    if let Err(message) = &device {
        ui.label(message);
        ui.label("El listado de apps necesita un equipo en modo ADB.");
    }

    // Peticiones que se lanzan fuera del préstamo del
    // estado (como en el APK manager).
    let mut list_request = false;
    let mut backup_request: Option<DeviceApp> = None;
    let mut uninstall_request: Option<DeviceApp> = None;

    {
        let state = &mut app.device_apps_state;

        // Al abrir el panel con equipo, listar una vez.
        if !state.loaded && device.is_ok() {
            state.loaded = true;
            list_request = true;
        }

        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy && device.is_ok(), egui::Button::new("Actualizar"))
                .clicked()
            {
                list_request = true;
            }
            ui.label("Buscar:");
            ui.add(
                egui::TextEdit::singleline(&mut state.search)
                    .hint_text("paquete…")
                    .desired_width(200.0),
            );
            if !state.search.is_empty() && ui.small_button("Limpiar").clicked() {
                state.search.clear();
            }
        });

        ui.horizontal(|ui| {
            ui.label("Mostrar:");
            egui::ComboBox::from_id_salt("device_apps_filter")
                .selected_text(state.filter.label())
                .show_ui(ui, |ui| {
                    for filter in AppFilter::ALL {
                        ui.selectable_value(&mut state.filter, filter, filter.label());
                    }
                });
            let counts = (
                state.apps.len(),
                state.apps.iter().filter(|app| app.system).count(),
            );
            ui.label(format!(
                "Apps: {} ({} del sistema, {} de terceros)",
                counts.0,
                counts.1,
                counts.0 - counts.1
            ));
        });

        ui.horizontal(|ui| {
            ui.label("Carpeta de backup:");
            ui.add(
                egui::TextEdit::singleline(&mut state.backup_dir)
                    .hint_text("vacía = app-backups/<serie>/<paquete>/ junto al .exe")
                    .desired_width(280.0),
            );
            if ui.button("Elegir carpeta…").clicked() {
                if let Some(folder) = pick_folder(None) {
                    state.backup_dir = folder.to_string_lossy().into_owned();
                }
            }
            ui.checkbox(&mut state.keep_data, "Conservar datos (-k)");
        });

        if !state.status.is_empty() {
            ui.label(state.status.clone());
        }

        let query = state.search.trim().to_lowercase();
        let filter = state.filter;
        let visible: Vec<DeviceApp> = state
            .apps
            .iter()
            .filter(|entry| filter.matches(entry))
            .filter(|entry| {
                query.is_empty() || entry.package.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        if state.apps.is_empty() {
            ui.label("Sin apps listadas todavía: pulsa Actualizar con el equipo conectado.");
        } else if visible.is_empty() {
            ui.label("Ninguna app coincide con el buscador o el filtro.");
        } else {
            ui.label(format!(
                "Mostrando {} de {} apps:",
                visible.len(),
                state.apps.len()
            ));
            for entry in visible {
                ui.horizontal(|ui| {
                    ui.label(format!("{} [{}]", entry.package, entry.kind_label()));
                    ui.label(entry.apk_path());
                    let can_work = !busy && device.is_ok();
                    if ui
                        .add_enabled(can_work, egui::Button::new("Backup").small())
                        .clicked()
                    {
                        backup_request = Some(entry.clone());
                    }
                    if ui
                        .add_enabled(can_work, egui::Button::new("Desinstalar").small())
                        .clicked()
                    {
                        uninstall_request = Some(entry.clone());
                    }
                });
            }
        }
    }

    // La desinstalación se abre como confirmación modal, no
    // se lanza directa: el equipo queda fijado al abrirla.
    if let Some(entry) = uninstall_request {
        app.pin_confirm_device(device.as_ref().ok());
        app.device_apps_state.pending_uninstall = Some(entry);
        app.device_apps_state.confirm_uninstall = true;
    }

    if list_request {
        if let Ok(device) = &device {
            launch_list_job(app, device.clone());
        }
    }
    if let Some(entry) = backup_request {
        if let Ok(device) = &device {
            launch_backup_job(app, device.clone(), entry);
        }
    }

    show_uninstall_confirm_window(app, ui);

    if busy {
        ui.label("Trabajando…");
    }
    show_output(ui, &app.device_apps_state.output, busy);
}

/// Ventana de confirmación de la desinstalación (revisión
/// profunda, ítem 4): modal, así que mientras está abierta
/// el fondo no recibe entrada y no se puede cambiar de
/// equipo ni de panel detrás de la ventana. Esc o clic en
/// el fondo la cierran sin ejecutar nada. La decisión se
/// recoge en variables locales y el job se lanza fuera de
/// la ventana.
fn show_uninstall_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.device_apps_state.confirm_uninstall {
        return;
    }
    let Some(request) = app.device_apps_state.pending_uninstall.clone() else {
        app.device_apps_state.confirm_uninstall = false;
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let keep_data = app.device_apps_state.keep_data;
    let dry_run = app.dry_run;
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-device-app-uninstall")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirmar desinstalación");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "Esto desinstala la app del equipo.",
            );
            ui.label(format!("Paquete: {}", request.package));
            ui.label(format!("Tipo: {}", request.kind_label()));
            ui.label(format!("Método: {}", request.uninstall_method_label()));
            if keep_data {
                ui.label("Se conservan los datos de la app (-k).");
            }
            if dry_run {
                ui.label("DRY-RUN activado: solo se registrará el comando, sin desinstalar.");
            }
            ui.horizontal(|ui| {
                if ui.button("Desinstalar").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancelar").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.device_apps_state.confirm_uninstall = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::Adb) {
            Ok(device) => launch_uninstall_job(app, device, request),
            Err(message) => {
                app.device_apps_state.status = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de listado (hilo de trabajo, nunca UI).
fn launch_list_job(app: &mut GuiApp, device: UsbDevice) {
    let serial = device.serial_number.clone().unwrap_or_default();
    let Some(location) = cli::find_adb() else {
        app.device_apps_state
            .output
            .push("No hay adb.exe (ni incluido ni instalado).".to_string());
        return;
    };
    let adb = location.adb;
    app.spawn_job("Apps: listar", JobOutput::DeviceApps, move |tx| {
        let mut shell = CliShell::new(adb, serial);
        match device_apps::list_apps(&mut shell, &mut |line| send_line(&tx, line)) {
            Ok(apps) => {
                let count = apps.len();
                send_event(&tx, JobEvent::DeviceApps(apps));
                send_line(&tx, &format!("Listado actualizado: {count} apps."));
            }
            Err(error) => send_line(&tx, &format!("No se pudo listar las apps: {error}")),
        }
    });
}

/// Lanza el job de backup de una app (hilo de trabajo,
/// nunca UI). La carpeta es la elegida en el panel o la
/// de por defecto para esa serie y ese paquete.
fn launch_backup_job(app: &mut GuiApp, device: UsbDevice, entry: DeviceApp) {
    let serial = device.serial_number.clone().unwrap_or_default();
    let dry_run = app.dry_run;
    let dest_dir = if app.device_apps_state.backup_dir.trim().is_empty() {
        device_apps::default_backup_dir(&serial, &entry.package)
    } else {
        PathBuf::from(app.device_apps_state.backup_dir.trim())
            .join(&entry.package)
    };
    // La shell necesita adb.exe en ambos modos: el plan se
    // construye con `pm path` (solo lectura, base + splits).
    // El pull, en cambio, solo corre sin dry-run: en dry-run
    // `backup_app` recibe None, como en la consola. (Quitar
    // el find_adb en dry-run rompería el plan: la shell de
    // la GUI se construye con esa ruta, y sin adb no hay
    // `pm path`; la consola se lo puede permitir porque su
    // shell ya está abierta al elegir la app.)
    let adb_path = match cli::find_adb() {
        Some(location) => location.adb,
        None => {
            app.device_apps_state
                .output
                .push("No hay adb.exe (ni incluido ni instalado).".to_string());
            return;
        }
    };
    let label = format!("Apps: backup {}", entry.package);
    app.spawn_job(&label, JobOutput::DeviceApps, move |tx| {
        let mut shell = CliShell::new(adb_path.clone(), serial.clone());
        match device_apps::backup_app(
            if dry_run { None } else { Some(&adb_path) },
            &mut shell,
            &serial,
            &entry,
            &dest_dir,
            dry_run,
            &mut |line| send_line(&tx, line),
        ) {
            Ok(count) => send_line(&tx, &format!("Backup terminado: {count} APK.")),
            Err(error) => send_line(&tx, &format!("Backup falló: {error}")),
        }
    });
}

/// Lanza el job de desinstalación (hilo de trabajo, nunca
/// UI). Se llama solo tras confirmar en la ventana modal.
fn launch_uninstall_job(app: &mut GuiApp, device: UsbDevice, entry: DeviceApp) {
    app.device_apps_state.pending_uninstall = None;
    let serial = device.serial_number.clone().unwrap_or_default();
    let dry_run = app.dry_run;
    let keep_data = app.device_apps_state.keep_data;
    // En dry-run no hace falta adb.exe; sin dry-run, si no
    // hay adb no se lanza el trabajo.
    let adb_path = if dry_run {
        None
    } else {
        match cli::find_adb() {
            Some(location) => Some(location.adb),
            None => {
                app.device_apps_state
                    .output
                    .push("No hay adb.exe (ni incluido ni instalado).".to_string());
                return;
            }
        }
    };
    let label = format!("Apps: desinstalar {}", entry.package);
    app.spawn_job(&label, JobOutput::DeviceApps, move |tx| {
        // En dry-run la shell no se usa (uninstall_app solo
        // registra el comando); sin dry-run siempre hay adb.
        let mut shell = CliShell::new(
            adb_path.clone().unwrap_or_default(),
            serial.clone(),
        );
        match device_apps::uninstall_app(
            adb_path.as_deref(),
            &mut shell,
            &serial,
            &entry,
            keep_data,
            dry_run,
            &mut |line| send_line(&tx, line),
        ) {
            Ok(()) => send_line(&tx, "Desinstalación terminada."),
            Err(error) => send_line(&tx, &format!("Desinstalación falló: {error}")),
        }
    });
}
