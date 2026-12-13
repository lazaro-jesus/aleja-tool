// panels_iphone.rs — Paneles iPhone de la GUI (egui):
// información, diagnóstico y batería, apps, log en vivo y
// crash reports, copia de seguridad local, Recovery,
// restore con IPSW y DFU.
//
// Espejo de menu.rs (iphone_info_action,
// iphone_battery_action, iphone_storage_action,
// iphone_power_action, iphone_screenshot_action,
// iphone_list_apps_action, iphone_install_app_action,
// iphone_upgrade_app_action, iphone_uninstall_app_action,
// iphone_syslog_action, iphone_crash_reports_action,
// iphone_create_backup_action, iphone_list_backups_action,
// iphone_backup_info_action, iphone_restore_backup_action,
// iphone_afc_list_dir_action, iphone_afc_download_action,
// iphone_afc_upload_action, iphone_afc_make_dir_action,
// iphone_afc_remove_action,
// iphone_afc_list_app_documents_action,
// iphone_report_action,
// iphone_enter_recovery_action, iphone_exit_recovery_action,
// iphone_restore_action, iphone_dfu_query_action,
// iphone_dfu_entry_action): llaman a las MISMAS APIs de
// iphone/ (device_info, battery_info, storage_info,
// power_device, take_screenshot, list_apps, install_app,
// upgrade_app, uninstall_app, stream_syslog,
// download_crash_reports, create_backup,
// list_local_backups, backup_info, restore_backup,
// afc_list_dir, afc_download_file, afc_upload_file,
// afc_make_dir, afc_remove_entry, list_app_documents,
// download_app_file, enter_recovery, exit_recovery,
// restore, dfu_query). Todo
// el trabajo que bloquea va por GuiApp::spawn_job, nunca en
// el hilo de UI.
//
// Sin logo de marca (no hay Brand::Apple: el logo no está
// en logos_data.rs): la cabecera es un título en texto.
// El requisito previo de Apple (driver + servicio) se
// comprueba solo al pulsar el botón, no en cada frame
// (llama a `sc query` en Windows).
//
// Solo lectura, salvo entrar/salir de Recovery, el
// restore (que escribe en el equipo con un IPSW firmado
// por Apple) y la restauración de una copia (que
// sobrescribe los datos del equipo). El borrado (`-e`) y
// el restore de una copia piden confirmación modal, como
// el borrado de userdata de Odin. Sin bypass de
// passcode, Activation Lock, MDM ni desbloqueo de
// operadora (ver iphone/mod.rs).

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::usb_monitor::DeviceMode;
use crate::gui::app::{
    panel_button_enabled, row_button, row_button_enabled, GuiApp, JobEvent, JobOutput,
};
use crate::iphone::assets::tool_path;
use crate::iphone::backup::backup_progress_percent;
use crate::iphone::diagnostics::format_bytes;
use crate::iphone::syslog::line_matches_text;
use crate::iphone::{
    afc_list_dir, afc_make_dir, afc_remove_entry, afc_upload_file, apple_mobile_device_status,
    apps_ready, battery_info, create_backup, device_info, dfu_entry_steps, dfu_query,
    download_crash_reports, download_file as afc_download_file, enter_recovery, exit_recovery,
    extended_ready, generate_report, install_app, is_iphone_device, list_apps, list_local_backups,
    missing_apps_files, missing_extended_files, power_device, restore as iphone_restore,
    restore_backup, storage_info, stream_syslog, suggest_cryptex_size_mib, take_screenshot,
    uninstall_app, upgrade_app, validate_cryptex_size_mib, AfcEntry, AppListScope,
    AppleMobileDeviceStatus, BackupOptions, BackupRestoreOptions, CrashOptions, LocalBackup,
    PowerAction, RestoreOptions, SyslogFilter, AFC_ROOT, APPLE_MOBILE_DEVICE_HINT, PHOTOS_DIR,
};

use super::panels_adb::{send_event, send_line};
use super::panels_devices::{selected_device_in_mode, selected_device_line};
use super::pickers;
use super::theme::{error_text_color, warning_text_color};

/// Estado propio de los paneles iPhone. Vive en
/// GuiApp::iphone_state.
pub struct IphoneState {
    /// Salida propia del último job de información.
    pub info_output: Vec<String>,
    /// Salida propia del último job de Recovery.
    pub recovery_output: Vec<String>,
    /// Salida propia del último job de restore.
    pub restore_output: Vec<String>,
    /// Salida propia del último job de DFU.
    pub dfu_output: Vec<String>,
    /// Salida propia del último job de diagnóstico.
    pub diagnostics_output: Vec<String>,
    /// Salida propia del último job de apps.
    pub apps_output: Vec<String>,
    /// Salida propia del último job de log en vivo.
    pub syslog_output: Vec<String>,
    /// Salida propia del último job de crash reports.
    pub crash_output: Vec<String>,
    /// Salida propia del último job de copia de seguridad
    /// (crear o restaurar).
    pub backup_output: Vec<String>,
    /// Carpeta raíz de las copias de seguridad locales.
    pub backup_dir: String,
    /// Copia completa (--full) en vez de incremental.
    pub backup_full: bool,
    /// UDID de la copia local seleccionada en la lista
    /// (None = ninguna seleccionada).
    pub backup_selected: Option<String>,
    /// Opciones del restore de la copia seleccionada.
    pub backup_restore_options: BackupRestoreOptions,
    /// Contraseña del backup cifrado (solo se pide si la
    /// copia seleccionada está cifrada; se borra al lanzar
    /// el restore, no se queda en el estado).
    pub backup_password: String,
    /// Ventana de confirmación del restore de la copia
    /// abierta.
    pub confirm_restore_backup: bool,
    /// Proceso del filtro del log en vivo (-p; vacío =
    /// todos los procesos).
    pub syslog_process: String,
    /// Texto del filtro del log en vivo (solo líneas que
    /// lo contengan; vacío = sin filtro).
    pub syslog_text: String,
    /// Excluir procesos ruidosos habituales (-q).
    pub syslog_quiet: bool,
    /// Ruta donde guardar el log en vivo (.log).
    pub syslog_save_path: String,
    /// Carpeta donde bajar los crash reports.
    pub crash_dir: String,
    /// Filtro por nombre de los crash reports (vacío =
    /// todos).
    pub crash_filter: String,
    /// Ruta del .ipa del panel de apps.
    pub ipa_path: String,
    /// Bundle id a desinstalar en el panel de apps.
    pub uninstall_bundle_id: String,
    /// Bundle id pendiente de confirmar para desinstalar
    /// (None = sin ventana abierta).
    pub confirm_uninstall: Option<String>,
    /// Ruta donde guardar la captura de pantalla (.png).
    pub screenshot_path: String,
    /// Acción de energía pendiente de confirmar (reiniciar
    /// o apagar): None = sin ventana abierta.
    pub confirm_power: Option<PowerAction>,
    /// Ruta del .ipsw del panel de restore.
    pub ipsw_path: String,
    /// SHA-1 esperado del IPSW (40 hex, opcional; vacío =
    /// solo se calcula y se muestra).
    pub expected_sha1: String,
    /// Borrar todo (`-e`) en el restore.
    pub erase: bool,
    /// Ventana de confirmación del restore abierta.
    pub confirm_restore: bool,
    /// Opciones del restore fijadas antes de pedir confirmación.
    pub pending_restore: Option<RestoreOptions>,
    /// Usar el override del tamaño declarado del cryptex.
    pub use_cryptex_override: bool,
    /// Tamaño real del cryptex en MiB (para sugerir).
    pub cryptex_real_mib: String,
    /// Tamaño declarado del cryptex en MiB.
    pub cryptex_declared_mib: String,
    /// Pasos de entrada a DFU para iPhone con botón Home.
    pub dfu_home_button: bool,
    /// Salida propia del último job de archivos por AFC
    /// (listar, bajar, subir, crear carpeta, borrar).
    pub afc_output: Vec<String>,
    /// Ruta actual del panel de archivos por AFC (raíz =
    /// `/var/mobile/Media`).
    pub afc_path: String,
    /// Entradas del último listado AFC de `afc_path`
    /// (directorios primero, ya ordenadas).
    pub afc_entries: Vec<AfcEntry>,
    /// Ruta remota de la entrada seleccionada en el listado
    /// AFC (None = ninguna seleccionada).
    pub afc_selected: Option<String>,
    /// Carpeta local donde bajar los ficheros del panel de
    /// archivos.
    pub afc_download_dir: String,
    /// Ruta del fichero local a subir al panel de archivos.
    pub afc_upload_path: String,
    /// Nombre de la carpeta nueva del panel de archivos.
    pub afc_new_dir: String,
    /// Fichero y carpeta pendientes de confirmar antes de
    /// subirlos (la subida puede truncar un fichero existente).
    pub confirm_upload_afc: Option<(PathBuf, String)>,
    /// Ruta remota pendiente de confirmar para borrar (None
    /// = sin ventana abierta).
    pub confirm_remove_afc: Option<String>,
    /// Salida propia del último informe de verificación
    /// (el Markdown, por líneas).
    pub report_output: Vec<String>,
    /// Ruta donde guardar el informe de verificación (.md).
    pub report_path: String,
    /// Carpeta de copias de seguridad locales que comprueba
    /// el informe.
    pub report_backup_dir: String,
    /// Último estado comprobado del requisito de Apple
    /// (None = aún no comprobado en esta sesión).
    pub amds_status: Option<AppleMobileDeviceStatus>,
}

impl Default for IphoneState {
    fn default() -> Self {
        Self {
            info_output: Vec::new(),
            recovery_output: Vec::new(),
            restore_output: Vec::new(),
            dfu_output: Vec::new(),
            diagnostics_output: Vec::new(),
            apps_output: Vec::new(),
            syslog_output: Vec::new(),
            crash_output: Vec::new(),
            backup_output: Vec::new(),
            backup_dir: "iphone-backups".to_string(),
            backup_full: false,
            backup_selected: None,
            backup_restore_options: BackupRestoreOptions::default(),
            backup_password: String::new(),
            confirm_restore_backup: false,
            syslog_process: String::new(),
            syslog_text: String::new(),
            syslog_quiet: false,
            syslog_save_path: "iphone-syslog.log".to_string(),
            crash_dir: "crash-reports".to_string(),
            crash_filter: String::new(),
            ipa_path: String::new(),
            uninstall_bundle_id: String::new(),
            confirm_uninstall: None,
            screenshot_path: "screenshot.png".to_string(),
            confirm_power: None,
            ipsw_path: String::new(),
            expected_sha1: String::new(),
            erase: false,
            confirm_restore: false,
            pending_restore: None,
            use_cryptex_override: false,
            cryptex_real_mib: String::new(),
            cryptex_declared_mib: String::new(),
            dfu_home_button: false,
            afc_output: Vec::new(),
            afc_path: AFC_ROOT.to_string(),
            afc_entries: Vec::new(),
            afc_selected: None,
            afc_download_dir: "iphone-files".to_string(),
            afc_upload_path: String::new(),
            afc_new_dir: String::new(),
            confirm_upload_afc: None,
            confirm_remove_afc: None,
            report_output: Vec::new(),
            report_path: "informe-iphone.md".to_string(),
            report_backup_dir: "iphone-backups".to_string(),
            amds_status: None,
        }
    }
}

/// Cabecera del panel (sin logo: no hay Brand::Apple).
fn iphone_header(ui: &mut egui::Ui, title: &str) {
    ui.heading(title);
}

/// Aviso si el equipo seleccionado no es un iPhone (VID
/// 0x05ac): las operaciones de iphone/ solo tienen sentido
/// en un iPhone/iPad, pero se deja intentar (el CLI dirá
/// si no hay equipo).
fn iphone_warning(app: &GuiApp, ui: &mut egui::Ui) {
    if let Some(device) = app.selected.and_then(|index| app.devices.get(index)) {
        if !is_iphone_device(device.vendor_id) {
            ui.label(format!(
                "Aviso: el equipo seleccionado ({}) no es un iPhone (VID 0x05ac).",
                device.display()
            ));
        }
    }
}

/// Aviso del requisito previo de Apple según el último
/// estado comprobado (None = aún no comprobado).
fn amds_warning(app: &GuiApp, ui: &mut egui::Ui) {
    match app.iphone_state.amds_status {
        None => {}
        Some(AppleMobileDeviceStatus::Available) => {}
        Some(AppleMobileDeviceStatus::MissingDriver) => {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                APPLE_MOBILE_DEVICE_HINT,
            );
        }
        Some(AppleMobileDeviceStatus::ServiceNotRunning) => {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "El driver de Apple está instalado pero el servicio «Apple Mobile Device Service» no está en marcha (servicios de Windows).",
            );
        }
    }
}

/// Aviso si falta el motor extendido (restore y DFU por
/// irecovery): lista lo que falta.
fn extended_warning(ui: &mut egui::Ui) {
    if !extended_ready() {
        let missing = missing_extended_files();
        if missing.is_empty() {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "Falta el motor libimobiledevice (carpeta libimobiledevice/ junto al .exe).",
            );
        } else {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                format!(
                    "Falta el motor extendido (restore y DFU): {}. Ver docs/iphone-engine.md.",
                    missing.join(", ")
                ),
            );
        }
    }
}

/// Aviso si falta el motor de apps (ideviceinstaller y
/// libzip.dll): lista lo que falta.
fn apps_warning(ui: &mut egui::Ui) {
    if !apps_ready() {
        let missing = missing_apps_files();
        if missing.is_empty() {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "Falta el motor libimobiledevice (carpeta libimobiledevice/ junto al .exe).",
            );
        } else {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                format!(
                    "Falta el motor de apps (ideviceinstaller): {}. Ver docs/iphone-engine.md.",
                    missing.join(", ")
                ),
            );
        }
    }
}

/// Aviso si falta `idevicebackup2.exe` (motor base): sin
/// él no hay ni crear backup ni restaurar.
fn backup_warning(ui: &mut egui::Ui) {
    if !backup_ready() {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Falta idevicebackup2.exe (motor libimobiledevice): no hay copia de seguridad ni restore. Ver docs/iphone-engine.md.",
        );
    }
}

/// True si está `idevicebackup2.exe` (motor base, en la
/// tabla de CORE_TOOLS): sin él no hay backup ni restore.
fn backup_ready() -> bool {
    tool_path("idevicebackup2.exe").is_ok()
}

/// Último porcentaje de progreso de la salida del job
/// (`Receiving ... N%` al crear, `Sending ... N%` al
/// restaurar): la última línea con porcentaje manda.
fn last_backup_progress(output: &[String]) -> Option<f64> {
    output
        .iter()
        .rev()
        .find_map(|line| backup_progress_percent(line))
}

/// Panel de información: `ideviceinfo` (solo lectura). El
/// equipo tiene que estar en modo normal y confiado.
pub fn show_iphone_info(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: información del equipo");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    amds_warning(app, ui);
    if ui
        .button("Comprobar requisito de Apple (driver + servicio)")
        .clicked()
    {
        app.iphone_state.amds_status = Some(apple_mobile_device_status());
    }
    let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            return;
        }
    };
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "Leer información").clicked() {
        let udid = device.serial_number.clone();
        app.spawn_job(
            "iPhone info",
            JobOutput::IphoneInfo,
            move |tx| match device_info(udid.as_deref()) {
                Ok(info) => {
                    for line in info.display_lines() {
                        send_line(&tx, &line);
                    }
                }
                Err(error) => send_line(
                    &tx,
                    &format!("No se pudo leer la información del iPhone: {error}"),
                ),
            },
        );
    }
    if app.is_busy() {
        ui.label("Leyendo…");
    }
}

/// Panel de Recovery: entrar (`ideviceenterrecovery`, desde
/// modo normal y confiado) y salir (`irecovery -n`).
/// Panel de log en vivo y crash reports: inicia el log
/// (idevicesyslog, streaming línea a línea hasta que el
/// usuario lo para con Stop o guarda lo acumulado) y baja
/// los crash reports del equipo (idevicecrashreport,
/// copia sin borrar del equipo, con el `.crash` legible
/// extraído). El log corre sin límite de tiempo: el job
/// termina al pararlo (Stop llama a request_cancel y
/// mata al hijo) o al desconectarse el equipo. Las líneas
/// van al registro (columna de salida) y se ven también
/// aquí abajo (las últimas 200).
pub fn show_iphone_syslog(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: log en vivo");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    amds_warning(app, ui);
    ui.label("Muestra lo que registra el equipo en tiempo real (syslog). Parar con el botón Stop de la barra superior.");
    let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            return;
        }
    };
    let busy = app.is_busy();
    ui.label("Filtro por proceso (vacío = todos):");
    ui.text_edit_singleline(&mut app.iphone_state.syslog_process);
    ui.label("Filtro por texto (solo líneas que lo contengan; vacío = sin filtro):");
    ui.text_edit_singleline(&mut app.iphone_state.syslog_text);
    ui.checkbox(
        &mut app.iphone_state.syslog_quiet,
        "Excluir procesos ruidosos habituales (SpringBoard, CommCenter, kernel…)",
    );
    ui.horizontal(|ui| {
        if panel_button_enabled(ui, !busy, "Iniciar log en vivo").clicked() {
            let udid = device.serial_number.clone();
            let process = app.iphone_state.syslog_process.trim().to_string();
            let text = app.iphone_state.syslog_text.trim().to_string();
            let quiet = app.iphone_state.syslog_quiet;
            let filter = SyslogFilter {
                process: if process.is_empty() {
                    None
                } else {
                    Some(process)
                },
                exclude: None,
                quiet,
                text: if text.is_empty() {
                    None
                } else {
                    Some(text.clone())
                },
            };
            let text_filter = if text.is_empty() { None } else { Some(text) };
            app.spawn_job("iPhone: log en vivo", JobOutput::IphoneSyslog, move |tx| {
                let mut lines = 0usize;
                let mut on_line = |line: &str| {
                    if line_matches_text(line, text_filter.as_deref()) {
                        send_line(&tx, line);
                        lines += 1;
                    }
                };
                match stream_syslog(udid.as_deref(), &filter, None, &mut on_line) {
                    Ok(_) => send_line(&tx, &format!("Log en vivo parado ({lines} líneas).")),
                    Err(error) => send_line(&tx, &format!("Error del log en vivo: {error}")),
                }
            });
        }
        if panel_button_enabled(
            ui,
            !busy && !app.iphone_state.syslog_output.is_empty(),
            "Guardar log en fichero",
        )
        .clicked()
        {
            let path = PathBuf::from(app.iphone_state.syslog_save_path.trim());
            let content = app.iphone_state.syslog_output.join("\n");
            let count = app.iphone_state.syslog_output.len();
            match std::fs::write(&path, content) {
                Ok(()) => app.log_line(format!(
                    "Log guardado en {} ({count} líneas).",
                    path.display()
                )),
                Err(error) => app.log_line(format!(
                    "No se pudo guardar el log en {}: {error}",
                    path.display()
                )),
            }
        }
    });
    ui.label("Guardar el log en (.log):");
    pickers::save_file_field(
        ui,
        &mut app.iphone_state.syslog_save_path,
        pickers::LOG_FILTERS,
        None,
    );
    if !app.iphone_state.syslog_output.is_empty() {
        let count = app.iphone_state.syslog_output.len();
        ui.label(format!("{count} líneas (se muestran las últimas 200):"));
        let start = count.saturating_sub(200);
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &app.iphone_state.syslog_output[start..] {
                    ui.label(line);
                }
            });
    }

    ui.separator();
    ui.heading("Crash reports");
    ui.label("Baja los informes de cierre del equipo a una carpeta. No borra nada del equipo (copia) y extrae el informe legible (.crash) de cada uno.");
    ui.label("Carpeta destino:");
    pickers::open_folder_field(ui, &mut app.iphone_state.crash_dir);
    ui.label("Filtro por nombre (vacío = todos):");
    ui.text_edit_singleline(&mut app.iphone_state.crash_filter);
    if panel_button_enabled(ui, !busy, "Bajar crash reports").clicked() {
        let udid = device.serial_number.clone();
        let dir = PathBuf::from(app.iphone_state.crash_dir.trim());
        let filter = app.iphone_state.crash_filter.trim().to_string();
        let options = CrashOptions {
            keep: true,
            extract: true,
            filter: if filter.is_empty() {
                None
            } else {
                Some(filter)
            },
        };
        app.spawn_job(
            "iPhone: bajar crash reports",
            JobOutput::IphoneCrash,
            move |tx| match download_crash_reports(udid.as_deref(), &dir, &options, &mut |line| {
                send_line(&tx, line);
            }) {
                Ok(reports) => {
                    if reports.is_empty() {
                        send_line(&tx, "Sin crash reports en el equipo.");
                    } else {
                        send_line(
                            &tx,
                            &format!("{} crash reports en {}.", reports.len(), dir.display()),
                        );
                        for report in &reports {
                            send_line(&tx, &report.display_line());
                        }
                    }
                }
                Err(error) => {
                    send_line(&tx, &format!("Error al bajar crash reports: {error}"));
                }
            },
        );
    }
    if !app.iphone_state.crash_output.is_empty() {
        let count = app.iphone_state.crash_output.len();
        ui.label(format!("{count} líneas:"));
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                for line in &app.iphone_state.crash_output {
                    ui.label(line);
                }
            });
    }
    if app.is_busy() {
        ui.label("Trabajando… (el log en vivo corre hasta pararlo con Stop)");
    }
}

pub fn show_iphone_recovery(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: entrar/salir de Recovery");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    extended_warning(ui);
    ui.label("Entrar a Recovery reinicia el equipo desde modo normal (tiene que estar confiado). Salir de Recovery lo reinicia a modo normal.");
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        let normal = selected_device_in_mode(app, DeviceMode::IphoneNormal);
        let normal_ok = normal.is_ok();
        if panel_button_enabled(ui, !busy && normal_ok, "Entrar a Recovery").clicked() {
            let Ok(device) = normal else {
                return;
            };
            let Some(udid) = device.serial_number.clone() else {
                app.log_line(
                    "El equipo no expone serie (UDID): no se puede entrar a Recovery por ideviceenterrecovery.".to_string(),
                );
                return;
            };
            app.spawn_job(
                "iPhone entrar a Recovery",
                JobOutput::IphoneRecovery,
                move |tx| match enter_recovery(&udid) {
                    Ok(()) => send_line(
                        &tx,
                        "Orden de entrada a Recovery enviada. El equipo debe aparecer como iPhone Recovery (0x05ac:0x1281).",
                    ),
                    Err(error) => send_line(
                        &tx,
                        &format!("No se pudo entrar a Recovery: {error}"),
                    ),
                },
            );
        }
        if panel_button_enabled(ui, !busy && extended_ready(), "Salir de Recovery").clicked() {
            app.spawn_job(
                "iPhone salir de Recovery",
                JobOutput::IphoneRecovery,
                move |tx| match exit_recovery(None) {
                    Ok(()) => send_line(&tx, "Orden de reinicio a modo normal enviada."),
                    Err(error) => {
                        send_line(&tx, &format!("No se pudo salir de Recovery: {error}"))
                    }
                },
            );
        }
    });
    if app.is_busy() {
        ui.label("Enviando…");
    }
}

/// Panel de restore: actualizar (preserva datos) o borrar
/// todo (`-e`) con un IPSW firmado por Apple. El equipo
/// tiene que estar en Recovery. El override del cryptex es
/// opt-in y solo surte efecto con el idevicerestore con el
/// parche de 3SENN (ver iphone/restore.rs).
pub fn show_iphone_restore(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: actualizar/restaurar con IPSW");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    extended_warning(ui);
    ui.colored_label(
        warning_text_color(ui.visuals().dark_mode),
        "Solo IPSW firmado por Apple para el modelo exacto. Toda actualización/restauración pide confirmación; el borrado (-e) DESTRUYE los datos.",
    );
    ui.label("IPSW:");
    pickers::open_file_field(
        ui,
        &mut app.iphone_state.ipsw_path,
        pickers::IPSW_FILTERS,
        None,
    );
    ui.label("SHA-1 esperado (opcional, 40 caracteres hex; vacío = solo se calcula y se muestra):");
    ui.text_edit_singleline(&mut app.iphone_state.expected_sha1);
    ui.checkbox(
        &mut app.iphone_state.erase,
        "Borrar todo (-e): DESTRUYE los datos del iPhone",
    );
    ui.checkbox(
        &mut app.iphone_state.use_cryptex_override,
        "Usar override del tamaño declarado del cryptex (solo si el log de un intento anterior mostró «Failed preallocation due to space»)",
    );
    if app.iphone_state.use_cryptex_override {
        ui.label("Tamaño real del cryptex (MiB, del registro o del IPSW):");
        ui.text_edit_singleline(&mut app.iphone_state.cryptex_real_mib);
        ui.horizontal(|ui| {
            ui.label("Tamaño declarado (MiB):");
            ui.text_edit_singleline(&mut app.iphone_state.cryptex_declared_mib);
            if ui.button("Sugerir (real + 748)").clicked() {
                if let Ok(real) = app.iphone_state.cryptex_real_mib.trim().parse::<u64>() {
                    app.iphone_state.cryptex_declared_mib =
                        suggest_cryptex_size_mib(real).to_string();
                }
            }
        });
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "El override solo surte efecto con el idevicerestore con el parche de 3SENN; con el binario sin parchear se ignora. El registro lo confirma con la línea «Declaring Cryptex1,SystemOSSize as …».",
        );
    }
    let busy = app.is_busy();
    let can_restore = extended_ready() && !app.iphone_state.ipsw_path.trim().is_empty();
    if panel_button_enabled(ui, !busy && can_restore, "Restaurar con este IPSW").clicked() {
        match selected_device_in_mode(app, DeviceMode::IphoneRecovery) {
            Ok(device) => match restore_options_from_state(&app.iphone_state) {
                Ok(options) => {
                    app.pin_confirm_device(Some(&device));
                    app.iphone_state.pending_restore = Some(options);
                    app.iphone_state.confirm_restore = true;
                }
                Err(message) => app.log_line(message),
            },
            Err(message) => app.log_line(message),
        }
    }
    show_restore_confirm_window(app, ui);
    if app.is_busy() {
        ui.label("Restaurando… (dura minutos; Stop lo para)");
    }
}

/// Construye una instantánea del restore antes de mostrar la
/// confirmación. La validación del IPSW — existe, ZIP con
/// BuildManifest.plist, SHA-1 — la hace cli::restore
/// antes de lanzar idevicerestore, así que un IPSW malo
/// no toca el equipo.
fn restore_options_from_state(state: &IphoneState) -> Result<RestoreOptions, String> {
    let ipsw = state.ipsw_path.trim().to_string();
    let expected_sha1 = {
        let sha = state.expected_sha1.trim().to_string();
        if sha.is_empty() {
            None
        } else {
            Some(sha)
        }
    };
    let cryptex_size_mib = if state.use_cryptex_override {
        let size = state
            .cryptex_declared_mib
            .trim()
            .parse::<u64>()
            .map_err(|_| {
                format!(
                    "Tamaño declarado no válido: «{}» no es un número entero.",
                    state.cryptex_declared_mib.trim()
                )
            })?;
        validate_cryptex_size_mib(size, None)
            .map_err(|error| format!("Tamaño declarado no válido: {error}"))?;
        Some(size)
    } else {
        None
    };
    Ok(RestoreOptions {
        ipsw: PathBuf::from(ipsw),
        ecid: None,
        erase: state.erase,
        cryptex_size_mib,
        expected_sha1,
    })
}

/// Lanza el job con las opciones exactas que se mostraron en
/// el diálogo de confirmación.
fn start_restore_job(app: &mut GuiApp, options: RestoreOptions) {
    let cryptex_size_mib = options.cryptex_size_mib;
    app.spawn_job("iPhone restore", JobOutput::IphoneRestore, move |tx| {
        let mut send = |line: &str| send_line(&tx, line);
        match iphone_restore(&options, &mut send) {
            Ok(report) => {
                if report.finished {
                    send_line(&tx, "Status: Restore Finished. El iPhone debe arrancar.");
                } else {
                    send_line(
                        &tx,
                        "El restore terminó sin «Status: Restore Finished»: revisa el registro de arriba.",
                    );
                }
                if let Some((declared, real)) = report.cryptex_override {
                    send_line(
                        &tx,
                        &format!("Override del cryptex confirmado: declarado {declared} MiB (real {real} MiB)."),
                    );
                } else if cryptex_size_mib.is_some() {
                    send_line(
                        &tx,
                        "El registro NO confirma el override: el idevicerestore no tiene el parche de 3SENN.",
                    );
                }
            }
            Err(error) => send_line(&tx, &format!("Restore fallido: {error}")),
        }
    });
}

/// Ventana de confirmación del restore; `-e` borra los
/// datos, mientras que la actualización preserva datos.
fn show_restore_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.iphone_state.confirm_restore {
        return;
    }
    let Some(options) = app.iphone_state.pending_restore.clone() else {
        app.iphone_state.confirm_restore = false;
        app.log_line("No hay una solicitud de restore pendiente.".to_string());
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    let response =
        egui::Modal::new(egui::Id::unique("confirm-iphone-restore")).show(ui.ctx(), |ui| {
            let erase = options.erase;
            ui.heading(if erase {
                "Confirmar borrado del iPhone"
            } else {
                "Confirmar actualización/restauración del iPhone"
            });
            ui.label(device_line.as_str());
            ui.label(format!("IPSW: {}", options.ipsw.display()));
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                if erase {
                    "El borrado (-e) DESTRUYE todos los datos del iPhone. No hay vuelta atrás."
                } else {
                    "Se escribirá el sistema iOS desde el IPSW firmado. La actualización preserva los datos, pero interrumpirla puede dejar el equipo inutilizable."
                },
            );
            ui.label("Haz una copia de seguridad antes de continuar.");
            ui.horizontal(|ui| {
                if row_button(
                    ui,
                    if erase {
                        "Borrar y restaurar"
                    } else {
                        "Actualizar/restaurar"
                    },
                )
                .clicked()
                {
                    confirmed = true;
                }
                if row_button(ui, "Cancelar").clicked() {
                    cancelled = true;
                }
            });
        });
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.iphone_state.confirm_restore = false;
        app.iphone_state.pending_restore = None;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana.
        match app.resolve_pinned_device_in_mode(DeviceMode::IphoneRecovery) {
            Ok(_) => start_restore_job(app, options),
            Err(message) => {
                app.iphone_state.restore_output.push(message.clone());
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Panel DFU: consulta por `irecovery -q`, salida de
/// Recovery y pasos manuales de entrada a DFU (no hay
/// comando por software que meta un iPhone en DFU).
pub fn show_iphone_dfu(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: DFU");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    extended_warning(ui);
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if panel_button_enabled(ui, !busy && extended_ready(), "Consultar DFU (irecovery -q)")
            .clicked()
        {
            app.spawn_job("iPhone DFU query", JobOutput::IphoneDfu, move |tx| {
                match dfu_query(None) {
                    Ok(query) => {
                        let lines = query.display_lines();
                        if lines.is_empty() {
                            send_line(
                                &tx,
                                "irecovery no devolvió datos (¿hay un iPhone en Recovery o DFU conectado?).",
                            );
                        } else {
                            for line in lines {
                                send_line(&tx, &line);
                            }
                        }
                    }
                    Err(error) => {
                        send_line(&tx, &format!("No se pudo consultar el equipo: {error}"))
                    }
                }
            });
        }
        if panel_button_enabled(ui, !busy && extended_ready(), "Reiniciar a modo normal").clicked()
        {
            app.spawn_job(
                "iPhone DFU salir de Recovery",
                JobOutput::IphoneDfu,
                move |tx| match exit_recovery(None) {
                    Ok(()) => send_line(&tx, "Orden de reinicio a modo normal enviada."),
                    Err(error) => {
                        send_line(&tx, &format!("No se pudo salir de Recovery: {error}"))
                    }
                },
            );
        }
    });
    ui.separator();
    ui.label("Entrar a DFU es MANUAL (botones del equipo): no hay comando por software.");
    ui.checkbox(
        &mut app.iphone_state.dfu_home_button,
        "iPhone 7 o anterior (con botón Home)",
    );
    for step in dfu_entry_steps(app.iphone_state.dfu_home_button) {
        ui.label(*step);
    }
    if app.is_busy() {
        ui.label("Trabajando…");
    }
}

/// Panel de diagnóstico: batería (`idevicediagnostics`
/// ioregentry AppleSmartBattery), almacenamiento
/// (`ideviceinfo -q com.apple.disk_usage`), reinicio y
/// apagado (`idevicediagnostics restart|shutdown`, con
/// confirmación) y captura de pantalla
/// (`idevicescreenshot`, PNG). El equipo tiene que estar
/// en modo normal y confiado.
pub fn show_iphone_diagnostics(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: diagnóstico y batería");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    amds_warning(app, ui);
    ui.label("Batería por idevicediagnostics (IORegistry AppleSmartBattery; en iPhone 7 y anteriores, AppleARMPMUCharger; respaldo GasGauge). Almacenamiento por ideviceinfo -q com.apple.disk_usage.");
    let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            return;
        }
    };
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if panel_button_enabled(ui, !busy, "Leer batería").clicked() {
            let udid = device.serial_number.clone();
            app.spawn_job(
                "iPhone batería",
                JobOutput::IphoneDiagnostics,
                move |tx| match battery_info(udid.as_deref()) {
                    Ok(battery) => {
                        for line in battery.display_lines() {
                            send_line(&tx, &line);
                        }
                    }
                    Err(error) => send_line(
                        &tx,
                        &format!("No se pudo leer la batería del iPhone: {error}"),
                    ),
                },
            );
        }
        if panel_button_enabled(ui, !busy, "Leer almacenamiento").clicked() {
            let udid = device.serial_number.clone();
            app.spawn_job(
                "iPhone almacenamiento",
                JobOutput::IphoneDiagnostics,
                move |tx| match storage_info(udid.as_deref()) {
                    Ok(storage) => {
                        for line in storage.display_lines() {
                            send_line(&tx, &line);
                        }
                        send_line(
                            &tx,
                            "Nota: en iOS 17 los valores de libre que reporta el equipo no coinciden con los que muestra Ajustes; se muestran los dos sin elegir uno.",
                        );
                    }
                    Err(error) => send_line(
                        &tx,
                        &format!("No se pudo leer el almacenamiento del iPhone: {error}"),
                    ),
                },
            );
        }
    });
    ui.horizontal(|ui| {
        if panel_button_enabled(ui, !busy, "Reiniciar").clicked() {
            app.iphone_state.confirm_power = Some(PowerAction::Restart);
        }
        if panel_button_enabled(ui, !busy, "Apagar").clicked() {
            app.iphone_state.confirm_power = Some(PowerAction::Shutdown);
        }
    });
    ui.separator();
    ui.label("Captura de pantalla (.png):");
    pickers::save_file_field(
        ui,
        &mut app.iphone_state.screenshot_path,
        pickers::PNG_FILTERS,
        None,
    );
    ui.label("La captura requiere la Developer Disk Image montada en el equipo (servicio screenshotr); sin ella falla y lo dice.");
    if panel_button_enabled(
        ui,
        !busy && !app.iphone_state.screenshot_path.trim().is_empty(),
        "Hacer captura",
    )
    .clicked()
    {
        let udid = device.serial_number.clone();
        let path = PathBuf::from(app.iphone_state.screenshot_path.trim());
        app.spawn_job("iPhone captura", JobOutput::IphoneDiagnostics, move |tx| {
            match take_screenshot(udid.as_deref(), &path) {
                Ok((saved, format)) => send_line(
                    &tx,
                    &format!("Captura guardada en {} ({format}).", saved.display()),
                ),
                Err(error) => send_line(&tx, &format!("No se pudo hacer la captura: {error}")),
            }
        });
    }
    show_power_confirm_window(app, ui);
    if app.is_busy() {
        ui.label("Trabajando…");
    }
}

/// Ventana de confirmación de reiniciar/apagar: el equipo
/// se reinicia o se apaga y se pierde el trabajo sin
/// guardar.
fn show_power_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    let Some(action) = app.iphone_state.confirm_power else {
        return;
    };
    let mut confirmed = false;
    let mut cancelled = false;
    let response =
        egui::Modal::new(egui::Id::unique("confirm-iphone-power")).show(ui.ctx(), |ui| {
            ui.heading(format!("Confirmar: {}", action.label()));
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                format!(
                    "Se va a {} el iPhone. Se pierde el trabajo sin guardar.",
                    action.label()
                ),
            );
            ui.horizontal(|ui| {
                if row_button(ui, "Sí").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancelar").clicked() {
                    cancelled = true;
                }
            });
        });
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.iphone_state.confirm_power = None;
    }
    if confirmed {
        let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
            Ok(device) => device,
            Err(message) => {
                app.log_line(message);
                return;
            }
        };
        let udid = device.serial_number.clone();
        app.spawn_job(
            "iPhone energía",
            JobOutput::IphoneDiagnostics,
            move |tx| match power_device(udid.as_deref(), action) {
                Ok(()) => send_line(&tx, &format!("Orden de {} enviada.", action.label())),
                Err(error) => send_line(
                    &tx,
                    &format!("No se pudo {} el iPhone: {error}", action.label()),
                ),
            },
        );
    }
}

/// Panel de apps: listar instaladas (`ideviceinstaller
/// -l`), instalar/actualizar con un .ipa firmado
/// (`-i`/`-g`) y desinstalar por bundle id (`-U`, con
/// confirmación: la app y sus datos se borran del
/// equipo). El equipo tiene que estar en modo normal y
/// confiado. Solo .ipa firmado para el equipo: iOS
/// rechaza el paquete sin firma válida.
pub fn show_iphone_apps(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: aplicaciones");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    amds_warning(app, ui);
    apps_warning(ui);
    ui.label("Listar apps instaladas (por defecto, solo las de usuario):");
    let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            return;
        }
    };
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        for scope in [AppListScope::User, AppListScope::System, AppListScope::All] {
            if panel_button_enabled(ui, !busy && apps_ready(), scope.label()).clicked() {
                let udid = device.serial_number.clone();
                app.spawn_job(
                    "iPhone listar apps",
                    JobOutput::IphoneApps,
                    move |tx| match list_apps(udid.as_deref(), scope) {
                        Ok(apps) => {
                            if apps.is_empty() {
                                send_line(&tx, "No hay apps instaladas en este ámbito.");
                            } else {
                                for app in apps {
                                    send_line(&tx, &app.display_line());
                                }
                            }
                        }
                        Err(error) => send_line(
                            &tx,
                            &format!("No se pudieron listar las apps del iPhone: {error}"),
                        ),
                    },
                );
            }
        }
    });
    ui.separator();
    ui.label("Paquete .ipa firmado para instalar o actualizar:");
    pickers::open_file_field(
        ui,
        &mut app.iphone_state.ipa_path,
        pickers::IPA_FILTERS,
        None,
    );
    ui.label("Instalar sube el .ipa al equipo y lo instala; actualizar reinstala encima de la versión que ya hay. La subida dura minutos en paquetes grandes.");
    ui.horizontal(|ui| {
        let can_install = apps_ready() && !app.iphone_state.ipa_path.trim().is_empty();
        if panel_button_enabled(ui, !busy && can_install, "Instalar .ipa").clicked() {
            let udid = device.serial_number.clone();
            let ipa = PathBuf::from(app.iphone_state.ipa_path.trim());
            app.spawn_job("iPhone instalar app", JobOutput::IphoneApps, move |tx| {
                let mut send = |line: &str| send_line(&tx, line);
                match install_app(udid.as_deref(), &ipa, &mut send) {
                    Ok(bundle_id) => send_line(&tx, &format!("App instalada: {bundle_id}.")),
                    Err(error) => send_line(&tx, &format!("No se pudo instalar el .ipa: {error}")),
                }
            });
        }
        if panel_button_enabled(ui, !busy && can_install, "Actualizar con este .ipa").clicked() {
            let udid = device.serial_number.clone();
            let ipa = PathBuf::from(app.iphone_state.ipa_path.trim());
            app.spawn_job("iPhone actualizar app", JobOutput::IphoneApps, move |tx| {
                let mut send = |line: &str| send_line(&tx, line);
                match upgrade_app(udid.as_deref(), &ipa, &mut send) {
                    Ok(bundle_id) => send_line(&tx, &format!("App actualizada: {bundle_id}.")),
                    Err(error) => {
                        send_line(&tx, &format!("No se pudo actualizar con el .ipa: {error}"))
                    }
                }
            });
        }
    });
    ui.separator();
    ui.label("Desinstalar app por bundle id (p. ej. com.example.app):");
    ui.horizontal(|ui| {
        ui.text_edit_singleline(&mut app.iphone_state.uninstall_bundle_id);
        if panel_button_enabled(
            ui,
            !busy && apps_ready() && !app.iphone_state.uninstall_bundle_id.trim().is_empty(),
            "Desinstalar",
        )
        .clicked()
        {
            app.iphone_state.confirm_uninstall =
                Some(app.iphone_state.uninstall_bundle_id.trim().to_string());
        }
    });
    show_uninstall_confirm_window(app, ui);
    if app.is_busy() {
        ui.label("Trabajando… (instalar un .ipa grande dura minutos; Stop lo para)");
    }
}

/// Ventana de confirmación de la desinstalación: la app y
/// sus datos se borran del equipo.
fn show_uninstall_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    let Some(bundle_id) = app.iphone_state.confirm_uninstall.clone() else {
        return;
    };
    let mut confirmed = false;
    let mut cancelled = false;
    let response =
        egui::Modal::new(egui::Id::unique("confirm-iphone-uninstall")).show(ui.ctx(), |ui| {
            ui.heading("Confirmar desinstalación");
            ui.label(format!("Se va a desinstalar {bundle_id} del iPhone."));
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "La app y sus datos se borran del equipo.",
            );
            ui.horizontal(|ui| {
                if row_button(ui, "Desinstalar").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancelar").clicked() {
                    cancelled = true;
                }
            });
        });
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.iphone_state.confirm_uninstall = None;
    }
    if confirmed {
        let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
            Ok(device) => device,
            Err(message) => {
                app.log_line(message);
                return;
            }
        };
        let udid = device.serial_number.clone();
        app.spawn_job(
            "iPhone desinstalar app",
            JobOutput::IphoneApps,
            move |tx| match uninstall_app(udid.as_deref(), &bundle_id) {
                Ok(()) => send_line(&tx, &format!("App desinstalada: {bundle_id}.")),
                Err(error) => {
                    send_line(&tx, &format!("No se pudo desinstalar {bundle_id}: {error}"))
                }
            },
        );
    }
}

/// Panel de copia de seguridad local: crear un backup por
/// `idevicebackup2 backup` (incremental, o completo con
/// --full), listar las copias locales de la carpeta
/// (`<carpeta>/<UDID>/` con Info.plist y Manifest.plist,
/// solo lectura del disco) y restaurar la seleccionada por
/// `idevicebackup2 restore`, con confirmación explícita
/// (el restore sobrescribe los datos del equipo y lo
/// reinicia). La contraseña solo se pide si la copia está
/// cifrada y va por BACKUP_PASSWORD, nunca por argv. El
/// equipo tiene que estar en modo normal y confiado para
/// crear y para restaurar; la lista de copias no necesita
/// equipo. El progreso (`Receiving`/`Sending ... N%`) se
/// muestra en streaming (líneas + barra).
pub fn show_iphone_backup(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: copia de seguridad");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    amds_warning(app, ui);
    backup_warning(ui);
    ui.label("Crea una copia de seguridad local del iPhone en la carpeta (<carpeta>/<UDID>/) o restaura una copia que ya haya. Crear es incremental salvo que se marque completa; restaurar sobrescribe los datos del equipo y pide confirmación.");
    ui.label("Carpeta de backups:");
    pickers::open_folder_field(ui, &mut app.iphone_state.backup_dir);
    ui.checkbox(
        &mut app.iphone_state.backup_full,
        "Copia completa (--full): fuerza una copia completa en vez de incremental",
    );
    let busy = app.is_busy();
    let root = PathBuf::from(app.iphone_state.backup_dir.trim());
    match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
        Ok(device) => {
            if panel_button_enabled(
                ui,
                !busy && backup_ready() && !app.iphone_state.backup_dir.trim().is_empty(),
                "Crear backup",
            )
            .clicked()
            {
                let udid = device.serial_number.clone();
                let full = app.iphone_state.backup_full;
                let root = root.clone();
                app.spawn_job("iPhone crear backup", JobOutput::IphoneBackup, move |tx| {
                    let mut send = |line: &str| send_line(&tx, line);
                    match create_backup(udid.as_deref(), &root, BackupOptions { full }, &mut send) {
                        Ok(()) => send_line(&tx, "Backup creado."),
                        Err(error) => {
                            send_line(&tx, &format!("No se pudo crear el backup: {error}"))
                        }
                    }
                });
            }
        }
        Err(message) => {
            ui.label(message);
        }
    }
    if let Some(percent) = last_backup_progress(&app.iphone_state.backup_output) {
        ui.add(
            egui::ProgressBar::new(((percent / 100.0).clamp(0.0, 1.0)) as f32)
                .text(format!("Progreso: {percent:.0}%")),
        );
    }
    ui.separator();
    ui.heading("Copias locales");
    let backups = list_local_backups(&root);
    if app.iphone_state.backup_dir.trim().is_empty() {
        ui.label("Escribe la carpeta de backups para ver las copias locales.");
    } else if backups.is_empty() {
        ui.label(format!("Sin copias de seguridad en {}.", root.display()));
    } else {
        let selected = app.iphone_state.backup_selected.clone();
        ui.label(format!("{} copias:", backups.len()));
        for backup in &backups {
            let is_selected = selected.as_deref() == Some(backup.udid.as_str());
            if ui
                .selectable_label(is_selected, backup.display_line())
                .clicked()
            {
                app.iphone_state.backup_selected = Some(backup.udid.clone());
            }
        }
    }
    let selected_backup = app
        .iphone_state
        .backup_selected
        .as_ref()
        .and_then(|udid| backups.iter().find(|backup| &backup.udid == udid));
    if let Some(backup) = selected_backup {
        ui.separator();
        for line in backup.info.display_lines() {
            ui.label(line);
        }
        ui.label(format!("Carpeta: {}", backup.dir.display()));
        ui.label(format!("Tamaño: {}", format_bytes(backup.size_bytes)));
        let encrypted = backup.info.is_encrypted;
        let options = &mut app.iphone_state.backup_restore_options;
        ui.checkbox(
            &mut options.system,
            "Restaurar también los ficheros del sistema (--system)",
        );
        ui.checkbox(
            &mut options.settings,
            "Restaurar los ajustes del equipo (--settings)",
        );
        ui.checkbox(
            &mut options.copy,
            "Copiar la carpeta del backup antes de restaurar (--copy)",
        );
        ui.checkbox(
            &mut options.remove,
            "Borrar del equipo lo que no se restaura (--remove)",
        );
        ui.checkbox(
            &mut options.skip_apps,
            "No reinstalar las apps tras el restore (--skip-apps)",
        );
        if encrypted {
            ui.label("Contraseña del backup cifrado:");
            ui.add(
                egui::TextEdit::singleline(&mut app.iphone_state.backup_password).password(true),
            );
        }
        if panel_button_enabled(ui, !busy && backup_ready(), "Restaurar esta copia").clicked() {
            match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
                Ok(device) => {
                    app.pin_confirm_device(Some(&device));
                    app.iphone_state.confirm_restore_backup = true;
                }
                Err(message) => app.log_line(message),
            }
        }
    }
    show_restore_backup_confirm_window(app, ui);
    if !app.iphone_state.backup_output.is_empty() {
        let count = app.iphone_state.backup_output.len();
        ui.label(format!("{count} líneas:"));
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &app.iphone_state.backup_output {
                    ui.label(line);
                }
            });
    }
    if app.is_busy() {
        ui.label("Trabajando… (crear un backup o restaurar dura minutos; Stop lo para)");
    }
}

/// Lanza el job de restore de la copia seleccionada (la
/// confirmación ya se pidió antes; la contraseña va por
/// BACKUP_PASSWORD, nunca por argv, y se borra del estado
/// del panel al lanzar).
fn start_restore_backup_job(app: &mut GuiApp, backup: LocalBackup) {
    let root = PathBuf::from(app.iphone_state.backup_dir.trim());
    let udid = backup.udid.clone();
    let options = app.iphone_state.backup_restore_options;
    let password = if backup.info.is_encrypted {
        let password = app.iphone_state.backup_password.trim().to_string();
        if password.is_empty() {
            None
        } else {
            Some(password)
        }
    } else {
        None
    };
    app.iphone_state.backup_password.clear();
    app.spawn_job(
        "iPhone restaurar backup",
        JobOutput::IphoneBackup,
        move |tx| {
            let mut send = |line: &str| send_line(&tx, line);
            match restore_backup(Some(&udid), &root, options, password.as_deref(), &mut send) {
                Ok(()) => send_line(&tx, "Restore completado: el iPhone se reinicia."),
                Err(error) => send_line(&tx, &format!("No se pudo restaurar el backup: {error}")),
            }
        },
    );
}

/// Ventana de confirmación del restore de una copia: el
/// restore sobrescribe los datos del iPhone con los de la
/// copia y lo reinicia al terminar. Si la copia está
/// cifrada, el botón no se activa hasta escribir la
/// contraseña en el panel.
fn show_restore_backup_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.iphone_state.confirm_restore_backup {
        return;
    }
    let root = PathBuf::from(app.iphone_state.backup_dir.trim());
    let selected = app.iphone_state.backup_selected.clone().and_then(|udid| {
        list_local_backups(&root)
            .into_iter()
            .find(|backup| backup.udid == udid)
    });
    let Some(backup) = selected else {
        // La copia seleccionada ya no está en la carpeta.
        app.iphone_state.confirm_restore_backup = false;
        app.log_line("La copia seleccionada ya no está en la carpeta de backups.".to_string());
        return;
    };
    let device_line = app.confirm_device_label();
    let encrypted = backup.info.is_encrypted;
    let password_missing = encrypted && app.iphone_state.backup_password.trim().is_empty();
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-iphone-restore-backup")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirmar restauración");
            ui.label(device_line.as_str());
            ui.label(backup.display_line());
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "El restore sobrescribe los datos del iPhone con los de la copia. El equipo se reinicia al terminar.",
            );
            if encrypted {
                ui.label("Copia cifrada: la contraseña se escribe en el panel (campo de contraseña).");
            }
            if password_missing {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "Falta la contraseña del backup cifrado.",
                );
            }
            ui.horizontal(|ui| {
                if row_button_enabled(ui, !password_missing, "Restaurar").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancelar").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.iphone_state.confirm_restore_backup = false;
    }
    if confirmed {
        match app.resolve_pinned_device_in_mode(DeviceMode::IphoneNormal) {
            Ok(_) => start_restore_backup_job(app, backup),
            Err(message) => {
                app.iphone_state.backup_output.push(message.clone());
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Filtros del diálogo de subida: cualquier fichero local
/// vale para subir por AFC.
const AFC_UPLOAD_FILTERS: pickers::FileFilters<'static> = &[("All files", &["*"])];

/// Une un nombre a su directorio padre remoto (`/` +
/// `DCIM` → `/DCIM`).
fn afc_join_path(parent: &str, name: &str) -> String {
    if parent == AFC_ROOT {
        format!("{AFC_ROOT}{name}")
    } else {
        format!("{parent}/{name}")
    }
}

/// Ruta padre de una ruta remota (`/DCIM/100APPLE` →
/// `/DCIM`; la raíz es su propio padre).
fn afc_parent_path(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => AFC_ROOT.to_string(),
        Some((parent, _)) => parent.to_string(),
    }
}

/// Línea que muestra una entrada AFC en el listado:
/// `[DIR] nombre` para directorios, `nombre — tamaño ·
/// fecha` para ficheros.
fn afc_entry_display(entry: &AfcEntry) -> String {
    if entry.is_dir {
        format!("[DIR] {}", entry.name)
    } else {
        match &entry.modified {
            Some(modified) => format!("{} — {} · {modified}", entry.name, format_bytes(entry.size)),
            None => format!("{} — {}", entry.name, format_bytes(entry.size)),
        }
    }
}

/// Manda el listado de una ruta AFC al panel: primero
/// `AfcEntriesBegin` (vacía la lista) y luego `AfcEntries`
/// con las entradas; el conteo va por línea de texto.
fn afc_send_list(tx: &Sender<JobEvent>, udid: Option<&str>, path: &str) {
    send_event(tx, JobEvent::AfcEntriesBegin);
    match afc_list_dir(udid, path) {
        Ok(entries) => {
            send_line(tx, &format!("{} entradas en {path}.", entries.len()));
            send_event(tx, JobEvent::AfcEntries(entries));
        }
        Err(error) => send_line(tx, &format!("No se pudo listar {path}: {error}")),
    }
}

/// Lanza el job que lista una ruta AFC en el panel.
fn spawn_afc_list_job(app: &mut GuiApp, udid: Option<&str>, path: &str) {
    let udid = udid.map(str::to_string);
    let path = path.to_string();
    app.spawn_job(
        "iPhone listar archivos",
        JobOutput::IphoneFiles,
        move |tx| afc_send_list(&tx, udid.as_deref(), &path),
    );
}

/// Lanza el job que baja un fichero del equipo a la
/// carpeta local. El progreso se registra cada 10% (o al
/// terminar), no por trozo, para no inundar la salida.
fn spawn_afc_download_job(
    app: &mut GuiApp,
    udid: Option<&str>,
    entry: &AfcEntry,
    dest_dir: &PathBuf,
) {
    let udid = udid.map(str::to_string);
    let remote = entry.path.clone();
    let name = entry.name.clone();
    let local = dest_dir.join(&name);
    app.spawn_job("iPhone bajar fichero", JobOutput::IphoneFiles, move |tx| {
        let mut last_pct = 0u64;
        let mut progress = |done: u64, total: u64| {
            let pct = if total == 0 {
                100
            } else {
                done.saturating_mul(100) / total
            };
            if pct >= last_pct + 10 || pct == 100 {
                last_pct = pct;
                send_line(
                    &tx,
                    &format!("Bajando {name}: {pct}% ({done} / {total} bytes)"),
                );
            }
        };
        match afc_download_file(udid.as_deref(), &remote, &local, &mut progress) {
            Ok(bytes) => send_line(
                &tx,
                &format!(
                    "Fichero bajado: {} ({}).",
                    local.display(),
                    format_bytes(bytes)
                ),
            ),
            Err(error) => send_line(&tx, &format!("No se pudo bajar {remote}: {error}")),
        }
    });
}

/// Lanza el job que sube un fichero local a la ruta
/// remota (si termina en `/`, se le añade el nombre
/// local). Al terminar, relista la carpeta.
fn spawn_afc_upload_job(app: &mut GuiApp, udid: Option<&str>, local: &PathBuf, remote_dir: &str) {
    let udid = udid.map(str::to_string);
    let local = local.to_path_buf();
    let remote_dir = remote_dir.to_string();
    app.spawn_job("iPhone subir fichero", JobOutput::IphoneFiles, move |tx| {
        let name = local
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let remote = if remote_dir == AFC_ROOT {
            AFC_ROOT.to_string()
        } else {
            format!("{remote_dir}/")
        };
        let mut last_pct = 0u64;
        let mut progress = |done: u64, total: u64| {
            let pct = if total == 0 {
                100
            } else {
                done.saturating_mul(100) / total
            };
            if pct >= last_pct + 10 || pct == 100 {
                last_pct = pct;
                send_line(
                    &tx,
                    &format!("Subiendo {name}: {pct}% ({done} / {total} bytes)"),
                );
            }
        };
        match afc_upload_file(udid.as_deref(), &local, &remote, &mut progress) {
            Ok(bytes) => {
                send_line(
                    &tx,
                    &format!(
                        "Fichero subido: {} ({}).",
                        afc_join_path(&remote_dir, &name),
                        format_bytes(bytes)
                    ),
                );
                afc_send_list(&tx, udid.as_deref(), &remote_dir);
            }
            Err(error) => send_line(
                &tx,
                &format!("No se pudo subir {}: {error}", local.display()),
            ),
        }
    });
}

/// Lanza el job que crea una carpeta remota. Al terminar,
/// relista la carpeta padre.
fn spawn_afc_make_dir_job(app: &mut GuiApp, udid: Option<&str>, path: &str) {
    let udid = udid.map(str::to_string);
    let path = path.to_string();
    app.spawn_job("iPhone crear carpeta", JobOutput::IphoneFiles, move |tx| {
        let parent = afc_parent_path(&path);
        match afc_make_dir(udid.as_deref(), &path) {
            Ok(()) => {
                send_line(&tx, &format!("Carpeta creada: {path}."));
                afc_send_list(&tx, udid.as_deref(), &parent);
            }
            Err(error) => send_line(&tx, &format!("No se pudo crear {path}: {error}")),
        }
    });
}

/// Lanza el job que borra una entrada remota (la
/// confirmación ya se pidió antes). Al terminar, relista
/// la carpeta padre.
fn spawn_afc_remove_job(app: &mut GuiApp, udid: Option<&str>, path: &str) {
    let udid = udid.map(str::to_string);
    let path = path.to_string();
    app.spawn_job("iPhone borrar entrada", JobOutput::IphoneFiles, move |tx| {
        let parent = afc_parent_path(&path);
        match afc_remove_entry(udid.as_deref(), &path) {
            Ok(()) => {
                send_line(&tx, &format!("Entrada borrada: {path}."));
                afc_send_list(&tx, udid.as_deref(), &parent);
            }
            Err(error) => send_line(&tx, &format!("No se pudo borrar {path}: {error}")),
        }
    });
}

/// Panel de archivos y fotos por AFC: lista el área de
/// medios (`/var/mobile/Media`, fotos en `/DCIM`), baja
/// ficheros a una carpeta local, sube ficheros a la ruta
/// actual, crea carpetas y borra entradas (ficheros o
/// carpetas vacías) con confirmación explícita. El listado
/// es estructurado (`JobEvent::AfcEntries`); la salida de
/// texto (errores, progreso) va a `afc_output`. Sin
/// miniaturas de fotos en este lote (ver
/// docs/iphone-engine.md).
pub fn show_iphone_files(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: archivos");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    amds_warning(app, ui);
    ui.label("Archivos del área de medios (/var/mobile/Media): fotos en /DCIM, música en /iTunes_Control/Music. Sin miniaturas en este lote: las fotos se bajan como ficheros. Borrar solo quita ficheros o carpetas vacías, y siempre pide confirmación.");
    let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            return;
        }
    };
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        ui.label("Ruta:");
        ui.text_edit_singleline(&mut app.iphone_state.afc_path);
        if panel_button_enabled(ui, !busy, "Listar").clicked() {
            let udid = device.serial_number.clone();
            let path = app.iphone_state.afc_path.trim().to_string();
            let path = if path.is_empty() {
                AFC_ROOT.to_string()
            } else {
                path
            };
            app.iphone_state.afc_path = path.clone();
            spawn_afc_list_job(app, udid.as_deref(), &path);
        }
        if panel_button_enabled(ui, !busy, "Ir a /DCIM").clicked() {
            let udid = device.serial_number.clone();
            app.iphone_state.afc_path = PHOTOS_DIR.to_string();
            spawn_afc_list_job(app, udid.as_deref(), PHOTOS_DIR);
        }
        if panel_button_enabled(ui, !busy, "Ir a raíz").clicked() {
            let udid = device.serial_number.clone();
            app.iphone_state.afc_path = AFC_ROOT.to_string();
            spawn_afc_list_job(app, udid.as_deref(), AFC_ROOT);
        }
        let at_root = app.iphone_state.afc_path.trim() == AFC_ROOT;
        if panel_button_enabled(ui, !busy && !at_root, "Subir un nivel").clicked() {
            let udid = device.serial_number.clone();
            let parent = afc_parent_path(&app.iphone_state.afc_path);
            app.iphone_state.afc_path = parent.clone();
            spawn_afc_list_job(app, udid.as_deref(), &parent);
        }
    });
    ui.separator();
    let entries = app.iphone_state.afc_entries.clone();
    if entries.is_empty() {
        ui.label("Sin entradas: pulsa «Listar» para ver el contenido de la ruta.");
    } else {
        ui.label(format!("{} entradas:", entries.len()));
        let selected = app.iphone_state.afc_selected.clone();
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                for entry in &entries {
                    ui.horizontal(|ui| {
                        let is_selected = selected.as_deref() == Some(entry.path.as_str());
                        if ui
                            .selectable_label(is_selected, afc_entry_display(entry))
                            .clicked()
                        {
                            app.iphone_state.afc_selected = Some(entry.path.clone());
                        }
                        if entry.is_dir && row_button(ui, "Entrar").clicked() {
                            let udid = device.serial_number.clone();
                            app.iphone_state.afc_path = entry.path.clone();
                            let path = entry.path.clone();
                            spawn_afc_list_job(app, udid.as_deref(), &path);
                        }
                    });
                }
            });
    }
    let selected_entry = app
        .iphone_state
        .afc_selected
        .clone()
        .and_then(|path| entries.iter().find(|entry| entry.path == path).cloned());
    ui.separator();
    ui.label("Carpeta local para bajar:");
    pickers::open_folder_field(ui, &mut app.iphone_state.afc_download_dir);
    ui.horizontal(|ui| {
        let can_download = matches!(&selected_entry, Some(entry) if !entry.is_dir);
        if panel_button_enabled(ui, !busy && can_download, "Bajar la seleccionada").clicked() {
            if let Some(entry) = &selected_entry {
                let udid = device.serial_number.clone();
                let download_dir = app.iphone_state.afc_download_dir.trim();
                let dest = if download_dir.is_empty() {
                    PathBuf::from("iphone-files")
                } else {
                    PathBuf::from(download_dir)
                };
                spawn_afc_download_job(app, udid.as_deref(), entry, &dest);
            }
        }
        if panel_button_enabled(
            ui,
            !busy && selected_entry.is_some(),
            "Borrar la seleccionada",
        )
        .clicked()
        {
            if let Some(entry) = &selected_entry {
                app.iphone_state.confirm_remove_afc = Some(entry.path.clone());
            }
        }
    });
    ui.separator();
    ui.label("Subir un fichero local a la ruta actual:");
    pickers::open_file_field(
        ui,
        &mut app.iphone_state.afc_upload_path,
        AFC_UPLOAD_FILTERS,
        None,
    );
    if panel_button_enabled(
        ui,
        !busy && !app.iphone_state.afc_upload_path.trim().is_empty(),
        "Subir fichero",
    )
    .clicked()
    {
        app.pin_confirm_device(Some(&device));
        let local = PathBuf::from(app.iphone_state.afc_upload_path.trim());
        let remote_dir = app.iphone_state.afc_path.trim().to_string();
        let remote_dir = if remote_dir.is_empty() {
            AFC_ROOT.to_string()
        } else {
            remote_dir
        };
        app.iphone_state.confirm_upload_afc = Some((local, remote_dir));
    }
    ui.label("Crear carpeta en la ruta actual:");
    ui.horizontal(|ui| {
        ui.text_edit_singleline(&mut app.iphone_state.afc_new_dir);
        if panel_button_enabled(
            ui,
            !busy && !app.iphone_state.afc_new_dir.trim().is_empty(),
            "Crear carpeta",
        )
        .clicked()
        {
            let udid = device.serial_number.clone();
            let name = app.iphone_state.afc_new_dir.trim().to_string();
            let path = afc_join_path(&app.iphone_state.afc_path, &name);
            app.iphone_state.afc_new_dir.clear();
            spawn_afc_make_dir_job(app, udid.as_deref(), &path);
        }
    });
    show_afc_upload_confirm_window(app, ui);
    show_afc_remove_confirm_window(app, ui);
    if !app.iphone_state.afc_output.is_empty() {
        let count = app.iphone_state.afc_output.len();
        ui.label(format!("{count} líneas:"));
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &app.iphone_state.afc_output {
                    ui.label(line);
                }
            });
    }
    if app.is_busy() {
        ui.label("Trabajando… (bajar o subir un fichero grande dura minutos; Stop lo para)");
    }
}

/// Confirma la subida porque AFC trunca el destino si ya existe.
fn show_afc_upload_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    let Some((local, remote_dir)) = app.iphone_state.confirm_upload_afc.clone() else {
        return;
    };
    let name = local
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let remote_path = afc_join_path(&remote_dir, &name);
    let mut confirmed = false;
    let mut cancelled = false;
    let response =
        egui::Modal::new(egui::Id::unique("confirm-iphone-upload-afc")).show(ui.ctx(), |ui| {
            ui.heading("Confirmar subida");
            ui.label(format!("Se subirá {} a {remote_path}.", local.display()));
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "Si el destino ya existe, su contenido se truncará y reemplazará.",
            );
            ui.horizontal(|ui| {
                if row_button(ui, "Subir fichero").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancelar").clicked() {
                    cancelled = true;
                }
            });
        });
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.iphone_state.confirm_upload_afc = None;
    }
    if confirmed {
        match app.resolve_pinned_device_in_mode(DeviceMode::IphoneNormal) {
            Ok(device) => {
                let udid = device.serial_number.clone();
                spawn_afc_upload_job(app, udid.as_deref(), &local, &remote_dir);
            }
            Err(message) => app.log_line(message),
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Ventana de confirmación del borrado de una entrada AFC:
/// solo se borran ficheros o carpetas vacías, y el borrado
/// no se puede deshacer.
fn show_afc_remove_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    let Some(path) = app.iphone_state.confirm_remove_afc.clone() else {
        return;
    };
    let mut confirmed = false;
    let mut cancelled = false;
    let response =
        egui::Modal::new(egui::Id::unique("confirm-iphone-remove-afc")).show(ui.ctx(), |ui| {
            ui.heading("Confirmar borrado");
            ui.label(format!("Se va a borrar {path} del iPhone."));
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "Solo se borran ficheros o carpetas vacías. El borrado no se puede deshacer.",
            );
            ui.horizontal(|ui| {
                if row_button(ui, "Borrar").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancelar").clicked() {
                    cancelled = true;
                }
            });
        });
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.iphone_state.confirm_remove_afc = None;
    }
    if confirmed {
        let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
            Ok(device) => device,
            Err(message) => {
                app.log_line(message);
                return;
            }
        };
        let udid = device.serial_number.clone();
        spawn_afc_remove_job(app, udid.as_deref(), &path);
    }
}

/// Panel del informe de verificación: reúne en un
/// documento Markdown lo que ALEJA ya comprueba del
/// equipo (modelo, iOS, batería, almacenamiento, apps,
/// copias locales y estado del motor). Lo que no se puede
/// leer se marca como aviso, no se inventa (ver
/// iphone/report.rs). El equipo tiene que estar en modo
/// normal y confiado.
pub fn show_iphone_report(app: &mut GuiApp, ui: &mut egui::Ui) {
    iphone_header(ui, "iPhone: informe de verificación");
    ui.label(selected_device_line(app));
    iphone_warning(app, ui);
    amds_warning(app, ui);
    ui.label("Genera el informe con las comprobaciones del equipo y el estado del motor; el resumen dice «todo correcto» solo si no hay ningún aviso.");
    let device = match selected_device_in_mode(app, DeviceMode::IphoneNormal) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            return;
        }
    };
    let busy = app.is_busy();
    ui.label("Carpeta de copias de seguridad locales que comprueba el informe:");
    pickers::open_folder_field(ui, &mut app.iphone_state.report_backup_dir);
    if panel_button_enabled(ui, !busy, "Generar informe").clicked() {
        let udid = device.serial_number.clone();
        let backup_dir = PathBuf::from(app.iphone_state.report_backup_dir.trim());
        app.spawn_job("iPhone informe", JobOutput::IphoneReport, move |tx| {
            let report = generate_report(udid.as_deref(), &backup_dir);
            for line in report.display_lines() {
                send_line(&tx, &line);
            }
        });
    }
    ui.label("Guardar el informe (.md):");
    pickers::save_file_field(
        ui,
        &mut app.iphone_state.report_path,
        pickers::MD_FILTERS,
        None,
    );
    if panel_button_enabled(
        ui,
        !busy
            && !app.iphone_state.report_output.is_empty()
            && !app.iphone_state.report_path.trim().is_empty(),
        "Guardar informe",
    )
    .clicked()
    {
        let path = PathBuf::from(app.iphone_state.report_path.trim());
        let content = app.iphone_state.report_output.join("\n");
        match std::fs::write(&path, content) {
            Ok(()) => app.log_line(format!("Informe guardado en {}.", path.display())),
            Err(error) => app.log_line(format!(
                "No se pudo guardar el informe en {}: {error}",
                path.display()
            )),
        }
    }
    if !app.iphone_state.report_output.is_empty() {
        let count = app.iphone_state.report_output.len();
        ui.label(format!("{count} líneas:"));
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                for line in &app.iphone_state.report_output {
                    ui.label(line);
                }
            });
    }
    if app.is_busy() {
        ui.label("Trabajando…");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_backup_progress_reads_last_percent_line() {
        let output = vec![
            ">>> iPhone crear backup".to_string(),
            "Receiving foo 42% (1.0 MB / 2.4 MB)".to_string(),
            "Receiving bar 99.5% (9.9 MB / 10.0 MB)".to_string(),
            "Backup Successful.".to_string(),
        ];
        assert_eq!(last_backup_progress(&output), Some(99.5));
        assert_eq!(last_backup_progress(&output[..2]), Some(42.0));
        assert!(last_backup_progress(&["Backup Successful.".to_string()]).is_none());
        assert!(last_backup_progress(&[]).is_none());
    }

    #[test]
    fn backup_state_defaults_to_incremental_without_selection() {
        let state = IphoneState::default();
        assert_eq!(state.backup_dir, "iphone-backups");
        assert!(!state.backup_full);
        assert!(state.backup_selected.is_none());
        assert!(!state.confirm_restore_backup);
        assert!(!state.confirm_restore);
        assert!(state.pending_restore.is_none());
        assert!(state.backup_output.is_empty());
        assert_eq!(
            state.backup_restore_options,
            BackupRestoreOptions::default()
        );
    }

    #[test]
    fn afc_state_defaults_to_root_without_entries() {
        let state = IphoneState::default();
        assert_eq!(state.afc_path, "/");
        assert!(state.afc_entries.is_empty());
        assert!(state.afc_selected.is_none());
        assert_eq!(state.afc_download_dir, "iphone-files");
        assert!(state.afc_upload_path.is_empty());
        assert!(state.afc_new_dir.is_empty());
        assert!(state.confirm_upload_afc.is_none());
        assert!(state.confirm_remove_afc.is_none());
        assert!(state.afc_output.is_empty());
    }

    #[test]
    fn report_state_defaults_to_markdown_path_and_backups_dir() {
        let state = IphoneState::default();
        assert!(state.report_output.is_empty());
        assert_eq!(state.report_path, "informe-iphone.md");
        assert_eq!(state.report_backup_dir, "iphone-backups");
    }

    #[test]
    fn afc_join_and_parent_paths() {
        assert_eq!(afc_join_path("/", "DCIM"), "/DCIM");
        assert_eq!(afc_join_path("/DCIM", "100APPLE"), "/DCIM/100APPLE");
        assert_eq!(afc_parent_path("/DCIM/100APPLE"), "/DCIM");
        assert_eq!(afc_parent_path("/DCIM"), "/");
        assert_eq!(afc_parent_path("/"), "/");
    }

    #[test]
    fn afc_entry_display_marks_dirs_and_sizes_files() {
        let dir = AfcEntry {
            name: "DCIM".to_string(),
            path: "/DCIM".to_string(),
            is_dir: true,
            size: 0,
            modified: None,
        };
        assert_eq!(afc_entry_display(&dir), "[DIR] DCIM");
        let file = AfcEntry {
            name: "IMG_0001.HEIC".to_string(),
            path: "/DCIM/IMG_0001.HEIC".to_string(),
            is_dir: false,
            size: 5_242_880,
            modified: Some("2026-12-10 10:00:00".to_string()),
        };
        assert_eq!(
            afc_entry_display(&file),
            "IMG_0001.HEIC — 5.0 MiB · 2026-12-10 10:00:00"
        );
    }
}
