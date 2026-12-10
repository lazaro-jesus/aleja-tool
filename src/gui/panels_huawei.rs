// Panel Huawei de la GUI (egui): unlock bootloader
// temporal y permanente, FRP, flash y backup.
//
// Espejo de menu.rs (huawei_*): llama a las MISMAS APIs
// de huawei/ (procedures.rs), pero todo el trabajo USB
// que bloquea va por GuiApp::spawn_job, nunca en el hilo
// de UI. Los resultados del job llegan al log de GuiApp
// por el canal y a la salida propia del panel. Las
// operaciones destructivas (unlock permanente, FRP, flash
// de particiones críticas, restaurar oeminfo, permitir
// downgrade) piden confirmación en un modal antes de
// lanzar el job. Los jobs esperan a que aparezca el
// puerto COM 1.0 o el fastboot (hasta 120 s): no hay
// equipo que fijar al confirmar, así que no se usa
// pin_confirm_device (el equipo se resuelve dentro del
// job, como en la consola).

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use eframe::egui;

use super::app::{row_button, row_button_enabled, GuiApp, JobEvent, JobOutput};
use super::panels_adb::send_line;
use super::pickers;
use super::theme::{error_text_color, warning_text_color};

/// Estado propio del panel Huawei. Vive en
/// GuiApp::huawei_state.
pub struct HuaweiState {
    /// Conjuntos de bootloader en huawei-bootloaders/
    /// (nombres de carpeta), cargados al abrir el panel.
    pub sets: Vec<String>,
    /// True si `sets` ya se cargó (para no re-leer el
    /// disco en cada frame).
    pub sets_loaded: bool,
    /// Conjunto elegido (nombre de carpeta).
    pub bootloader_set: String,
    /// Código de desbloqueo (16 caracteres A-Z0-9).
    pub unlock_code: String,
    /// Desbloquear FBLOCK por NVME además del código.
    pub disable_fblock: bool,
    /// Partición a flashear o respaldar.
    pub partition: String,
    /// Fichero de imagen a flashear.
    pub flash_file: String,
    /// Fichero de salida del volcado de partición.
    pub dump_out: String,
    /// Fichero de salida del backup de oeminfo.
    pub oeminfo_out: String,
    /// Fichero de backup de oeminfo a restaurar.
    pub oeminfo_restore_file: String,
    /// Salida propia del último job de este panel.
    pub output: Vec<String>,
    /// Error de validación del formulario.
    pub error: String,
    /// Ventana de confirmación de unlock permanente abierta.
    pub confirm_permanent: bool,
    /// Ventana de confirmación de borrar FRP abierta.
    pub confirm_frp: bool,
    /// Ventana de confirmación de flash abierta.
    pub confirm_flash: bool,
    /// Petición de flash ya validada, esperando confirmación.
    pub flash_pending: Option<HuaweiFlashRequest>,
    /// Ventana de confirmación de restaurar oeminfo abierta.
    pub confirm_oeminfo_restore: bool,
    /// Ventana de confirmación de permitir downgrade abierta.
    pub confirm_downgrade: bool,
}

/// Petición de flash validada en el hilo de UI.
#[derive(Clone, Debug)]
pub struct HuaweiFlashRequest {
    pub partition: String,
    pub file: PathBuf,
    pub critical: bool,
}

impl Default for HuaweiState {
    fn default() -> Self {
        Self {
            sets: Vec::new(),
            sets_loaded: false,
            bootloader_set: String::new(),
            unlock_code: String::new(),
            disable_fblock: true,
            partition: String::new(),
            flash_file: String::new(),
            dump_out: String::new(),
            oeminfo_out: String::new(),
            oeminfo_restore_file: String::new(),
            output: Vec::new(),
            error: String::new(),
            confirm_permanent: false,
            confirm_frp: false,
            confirm_flash: false,
            flash_pending: None,
            confirm_oeminfo_restore: false,
            confirm_downgrade: false,
        }
    }
}

/// Progreso de un job: emite una línea cada 10% (el
/// volcado llama a on_progress por cada trozo de 64 KiB).
fn progress_sender(tx: &Sender<JobEvent>) -> impl FnMut(u8) + '_ {
    let mut last = 0u8;
    move |progress| {
        if progress >= last + 10 || progress == 100 {
            last = progress;
            send_line(tx, &format!("  progreso: {progress}%"));
        }
    }
}

pub fn show_huawei(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Huawei: HiSilicon");
    ui.colored_label(
        warning_text_color(ui.visuals().dark_mode),
        "El equipo entra en modo descarga por testpoint (HUAWEI USB COM 1.0); por serie se sube el factory fastboot a RAM y el resto se hace por fastboot. El unlock temporal dura hasta el reboot. El unlock permanente borra los datos. EMUI 10+ no tiene 'fastboot oem unlock'; Kirin 9000+ no tiene vía free. Los bootloaders los aporta el usuario en huawei-bootloaders/.",
    );
    if !app.huawei_state.sets_loaded {
        app.huawei_state.sets = crate::huawei::list_bootloader_sets()
            .iter()
            .map(|set| set.name.clone())
            .collect();
        app.huawei_state.sets_loaded = true;
        if let Some(first) = app.huawei_state.sets.first() {
            app.huawei_state.bootloader_set = first.clone();
        }
    }
    if !app.huawei_state.error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.huawei_state.error.clone(),
        );
    }
    ui.label("Bootloader (board software):");
    let sets = app.huawei_state.sets.clone();
    let selected = app.huawei_state.bootloader_set.clone();
    egui::ComboBox::from_label("Conjunto")
        .selected_text(if selected.is_empty() {
            "(sin bootloaders en huawei-bootloaders/)".to_string()
        } else {
            selected.clone()
        })
        .show_ui(ui, |ui| {
            for set in &sets {
                ui.selectable_value(&mut app.huawei_state.bootloader_set, set.clone(), set);
            }
        });
    if ui.button("Actualizar lista de bootloaders").clicked() {
        app.huawei_state.sets_loaded = false;
    }
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if row_button_enabled(ui, !busy, "Leer información").clicked() {
            app.spawn_job("Huawei info", JobOutput::Huawei, move |tx| {
                let mut send = |line: &str| send_line(&tx, line);
                match crate::huawei::read_info(&mut send) {
                    Ok(_) => send_line(&tx, "Información leída."),
                    Err(error) => {
                        send_line(&tx, &format!("No se pudo leer la información: {error}"))
                    }
                }
            });
        }
        if row_button_enabled(ui, !busy, "Unlock temporal").clicked() {
            let set = app.huawei_state.bootloader_set.clone();
            if set.is_empty() {
                app.huawei_state.error =
                    "Elige un bootloader en huawei-bootloaders/ (o añade uno).".to_string();
            } else {
                app.spawn_job("Huawei unlock temporal", JobOutput::Huawei, move |tx| {
                    let mut send = |line: &str| send_line(&tx, line);
                    match crate::huawei::temp_unlock(&set, &mut send) {
                        Ok(report) => send_line(
                            &tx,
                            &format!(
                                "Unlock temporal OK: {} por {} (fastboot listo).",
                                report.bootloader_set, report.port
                            ),
                        ),
                        Err(error) => {
                            send_line(&tx, &format!("Unlock temporal falló: {error}"));
                        }
                    }
                });
            }
        }
        if row_button_enabled(ui, !busy, "Listar particiones").clicked() {
            app.spawn_job("Huawei listar particiones", JobOutput::Huawei, move |tx| {
                let mut send = |line: &str| send_line(&tx, line);
                if let Err(error) = crate::huawei::list_partitions(&mut send) {
                    send_line(&tx, &format!("No se pudo listar particiones: {error}"));
                }
            });
        }
        if row_button_enabled(ui, !busy, "Verificar bootloaders").clicked() {
            app.spawn_job(
                "Huawei verificar bootloaders",
                JobOutput::Huawei,
                move |tx| {
                    let mut send = |line: &str| send_line(&tx, line);
                    let results = crate::huawei::verify_assets(&mut send);
                    let failed = results.iter().filter(|(_, result)| result.is_err()).count();
                    send_line(
                        &tx,
                        &format!("{} conjunto(s), {failed} con fallos.", results.len()),
                    );
                },
            );
        }
    });
    ui.separator();
    ui.label("Unlock permanente (código de 16 caracteres A-Z0-9):");
    ui.text_edit_singleline(&mut app.huawei_state.unlock_code);
    ui.checkbox(
        &mut app.huawei_state.disable_fblock,
        "Desbloquear FBLOCK por NVME además del código",
    );
    if row_button_enabled(ui, !busy, "Unlock permanente").clicked() {
        match crate::huawei::validate_unlock_code(app.huawei_state.unlock_code.trim()) {
            Ok(()) => app.huawei_state.confirm_permanent = true,
            Err(error) => app.huawei_state.error = error,
        }
    }
    ui.separator();
    ui.label("FRP (factory fastboot):");
    if row_button_enabled(ui, !busy, "Borrar FRP").clicked() {
        app.huawei_state.confirm_frp = true;
    }
    ui.separator();
    ui.label("Partición:");
    ui.text_edit_singleline(&mut app.huawei_state.partition);
    ui.label("Fichero de imagen a flashear:");
    pickers::open_file_field(
        ui,
        &mut app.huawei_state.flash_file,
        pickers::FASTBOOT_IMAGE_FILTERS,
        None,
    );
    if row_button_enabled(ui, !busy, "Flashear partición (con backup)").clicked() {
        let partition = app.huawei_state.partition.trim().to_string();
        let file = app.huawei_state.flash_file.trim().to_string();
        if partition.is_empty() {
            app.huawei_state.error = "Escribe la partición a flashear.".to_string();
        } else if file.is_empty() || !Path::new(&file).is_file() {
            app.huawei_state.error = format!("No existe el fichero: {file}");
        } else {
            app.huawei_state.flash_pending = Some(HuaweiFlashRequest {
                critical: crate::huawei::is_critical_partition(&partition),
                partition,
                file: PathBuf::from(file),
            });
            app.huawei_state.confirm_flash = true;
        }
    }
    ui.label("Fichero de salida del volcado:");
    pickers::save_file_field(
        ui,
        &mut app.huawei_state.dump_out,
        pickers::BIN_FILTERS,
        None,
    );
    if row_button_enabled(ui, !busy, "Backup de partición (volcado)").clicked() {
        let partition = app.huawei_state.partition.trim().to_string();
        let out = app.huawei_state.dump_out.trim().to_string();
        if partition.is_empty() {
            app.huawei_state.error = "Escribe la partición a respaldar.".to_string();
        } else if out.is_empty() {
            app.huawei_state.error = "Escribe el fichero de salida del volcado.".to_string();
        } else {
            let out_path = PathBuf::from(out);
            app.spawn_job("Huawei backup partición", JobOutput::Huawei, move |tx| {
                let mut send = |line: &str| send_line(&tx, line);
                let mut progress = progress_sender(&tx);
                match crate::huawei::dump_partition(&partition, &out_path, &mut send, &mut progress)
                {
                    Ok(report) => send_line(
                        &tx,
                        &format!(
                            "Backup de {} OK: {} bytes en {} ({}).",
                            report.partition,
                            report.bytes,
                            report.path.display(),
                            report.method
                        ),
                    ),
                    Err(error) => send_line(&tx, &format!("Backup falló: {error}")),
                }
            });
        }
    }
    ui.separator();
    ui.label("oeminfo (versiones y certificados):");
    ui.label("Fichero de salida del backup:");
    pickers::save_file_field(
        ui,
        &mut app.huawei_state.oeminfo_out,
        pickers::BIN_FILTERS,
        None,
    );
    ui.horizontal(|ui| {
        if row_button_enabled(ui, !busy, "Backup de oeminfo").clicked() {
            let out = app.huawei_state.oeminfo_out.trim().to_string();
            if out.is_empty() {
                app.huawei_state.error =
                    "Escribe el fichero de salida del backup de oeminfo.".to_string();
            } else {
                let out_path = PathBuf::from(out);
                app.spawn_job("Huawei backup oeminfo", JobOutput::Huawei, move |tx| {
                    let mut send = |line: &str| send_line(&tx, line);
                    let mut progress = progress_sender(&tx);
                    match crate::huawei::backup_oeminfo(&out_path, &mut send, &mut progress) {
                        Ok(report) => send_line(
                            &tx,
                            &format!(
                                "Backup de oeminfo OK: {} bytes en {}.",
                                report.bytes,
                                report.path.display()
                            ),
                        ),
                        Err(error) => {
                            send_line(&tx, &format!("Backup de oeminfo falló: {error}"));
                        }
                    }
                });
            }
        }
        if row_button_enabled(ui, !busy, "Restaurar oeminfo").clicked() {
            let file = app.huawei_state.oeminfo_restore_file.trim().to_string();
            if file.is_empty() || !Path::new(&file).is_file() {
                app.huawei_state.error = format!("No existe el fichero: {file}");
            } else {
                app.huawei_state.confirm_oeminfo_restore = true;
            }
        }
    });
    ui.label("Fichero de backup de oeminfo a restaurar:");
    pickers::open_file_field(
        ui,
        &mut app.huawei_state.oeminfo_restore_file,
        pickers::BIN_FILTERS,
        None,
    );
    ui.horizontal(|ui| {
        if row_button_enabled(ui, !busy, "Permitir downgrade").clicked() {
            app.huawei_state.confirm_downgrade = true;
        }
    });
    show_permanent_confirm_window(app, ui);
    show_frp_confirm_window(app, ui);
    show_flash_confirm_window(app, ui);
    show_oeminfo_restore_confirm_window(app, ui);
    show_downgrade_confirm_window(app, ui);
}

/// Ventana de confirmación del unlock permanente.
fn show_permanent_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.huawei_state.confirm_permanent {
        return;
    }
    let code = app.huawei_state.unlock_code.trim().to_string();
    let set = app.huawei_state.bootloader_set.clone();
    let disable_fblock = app.huawei_state.disable_fblock;
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-huawei-permanent")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Huawei permanent unlock");
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes FBLOCK/WVLOCK/USRKEY to NVME and runs 'fastboot oem unlock'. The device will wipe its data. The unlock code is written to the device: a wrong code leaves the device locked.",
            );
            ui.label(format!("Bootloader: {set}"));
            ui.label(format!("Unlock code: {code}"));
            ui.label(format!(
                "FBLOCK: {}",
                if disable_fblock {
                    "unlock (NVME)"
                } else {
                    "keep as is"
                }
            ));
            ui.horizontal(|ui| {
                if row_button(ui, "Unlock permanently").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    if confirmed || cancelled || response.should_close() {
        app.huawei_state.confirm_permanent = false;
    }
    if confirmed {
        app.spawn_job("Huawei unlock permanente", JobOutput::Huawei, move |tx| {
            let mut send = |line: &str| send_line(&tx, line);
            match crate::huawei::permanent_unlock(&set, &code, disable_fblock, &mut send) {
                Ok(_) => send_line(
                    &tx,
                    "Unlock permanente: NVME escrito y 'oem unlock' enviado. Confirma en la pantalla del equipo.",
                ),
                Err(error) => send_line(&tx, &format!("Unlock permanente falló: {error}")),
            }
        });
    }
}

/// Ventana de confirmación del borrado de FRP.
fn show_frp_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.huawei_state.confirm_frp {
        return;
    }
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-huawei-frp")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Huawei FRP erase");
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This erases FRP on the device (erase frp, erase config, oem frp-erase) using the factory fastboot loaded in RAM.",
            );
            ui.horizontal(|ui| {
                if row_button(ui, "Erase FRP").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    if confirmed || cancelled || response.should_close() {
        app.huawei_state.confirm_frp = false;
    }
    if confirmed {
        app.spawn_job("Huawei borrar FRP", JobOutput::Huawei, move |tx| {
            let mut send = |line: &str| send_line(&tx, line);
            match crate::huawei::wipe_frp(&mut send) {
                Ok(_) => send_line(&tx, "FRP borrado."),
                Err(error) => send_line(&tx, &format!("Borrado de FRP incompleto: {error}")),
            }
        });
    }
}

/// Ventana de confirmación del flash de partición.
fn show_flash_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.huawei_state.confirm_flash {
        return;
    }
    let Some(request) = app.huawei_state.flash_pending.clone() else {
        app.huawei_state.confirm_flash = false;
        return;
    };
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-huawei-flash")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Huawei flash");
            if request.critical {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "This is a critical partition. A backup is taken first (except userdata); if the backup cannot be taken, the flash is refused.",
                );
            } else {
                ui.label("A backup of the partition is taken first; if the backup cannot be taken, the flash is refused.");
            }
            ui.label(format!("Partition: {}", request.partition));
            ui.label(format!("Image: {}", request.file.display()));
            ui.label(format!("Backup: {}/", crate::huawei::BACKUP_DIR));
            ui.horizontal(|ui| {
                if row_button(ui, "Flash").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    if confirmed || cancelled || response.should_close() {
        app.huawei_state.confirm_flash = false;
    }
    if confirmed {
        app.huawei_state.flash_pending = None;
        let backup_dir = PathBuf::from(crate::huawei::BACKUP_DIR);
        app.spawn_job("Huawei flashear partición", JobOutput::Huawei, move |tx| {
            let mut send = |line: &str| send_line(&tx, line);
            let mut progress = progress_sender(&tx);
            match crate::huawei::flash_partition(
                &request.partition,
                &request.file,
                &backup_dir,
                true,
                &mut send,
                &mut progress,
            ) {
                Ok(report) => {
                    send_line(&tx, &report.output);
                    send_line(&tx, &format!("Flash de {} OK.", report.partition));
                    if let Some(backup) = report.backup {
                        send_line(
                            &tx,
                            &format!(
                                "Backup previo: {} bytes en {}.",
                                backup.bytes,
                                backup.path.display()
                            ),
                        );
                    }
                }
                Err(error) => send_line(&tx, &format!("Flash falló: {error}")),
            }
        });
    }
}

/// Ventana de confirmación de restaurar oeminfo.
fn show_oeminfo_restore_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.huawei_state.confirm_oeminfo_restore {
        return;
    }
    let file = app.huawei_state.oeminfo_restore_file.trim().to_string();
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-huawei-oeminfo")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Huawei oeminfo restore");
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This overwrites oeminfo on the device with the backup file. oeminfo holds versions and certificates: a wrong file can leave the device unable to boot.",
            );
            ui.label(format!("Backup: {file}"));
            ui.horizontal(|ui| {
                if row_button(ui, "Restore oeminfo").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    if confirmed || cancelled || response.should_close() {
        app.huawei_state.confirm_oeminfo_restore = false;
    }
    if confirmed {
        let path = PathBuf::from(file);
        app.spawn_job("Huawei restaurar oeminfo", JobOutput::Huawei, move |tx| {
            let mut send = |line: &str| send_line(&tx, line);
            match crate::huawei::restore_oeminfo(&path, &mut send) {
                Ok(_) => send_line(&tx, "oeminfo restaurado."),
                Err(error) => send_line(&tx, &format!("Restaurar oeminfo falló: {error}")),
            }
        });
    }
}

/// Ventana de confirmación de permitir el downgrade.
fn show_downgrade_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.huawei_state.confirm_downgrade {
        return;
    }
    let mut confirmed = false;
    let mut cancelled = false;
    let response = egui::Modal::new(egui::Id::unique("confirm-huawei-downgrade")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Huawei enable downgrade");
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This erases the saved versions in oeminfo (amssver, basever, custver, preloadver) so an older firmware can be flashed. Downgrading can brick the device if the older firmware is not compatible.",
            );
            ui.horizontal(|ui| {
                if row_button(ui, "Enable downgrade").clicked() {
                    confirmed = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    if confirmed || cancelled || response.should_close() {
        app.huawei_state.confirm_downgrade = false;
    }
    if confirmed {
        app.spawn_job("Huawei permitir downgrade", JobOutput::Huawei, move |tx| {
            let mut send = |line: &str| send_line(&tx, line);
            match crate::huawei::enable_downgrade(&mut send) {
                Ok(_) => send_line(&tx, "Downgrade permitido."),
                Err(error) => send_line(&tx, &format!("Permitir downgrade incompleto: {error}")),
            }
        });
    }
}
