use std::path::PathBuf;

use eframe::egui;

use crate::core::tested_devices::{self, TestMethod, TestedDevice};
use crate::gui::app::{GuiApp, Panel};
use super::theme::error_text_color;

pub struct TestedDevicesState {
    devices: Vec<TestedDevice>,
    search_model: String,
    store_path: Option<PathBuf>,
    storage_error: Option<String>,
}

impl Default for TestedDevicesState {
    fn default() -> Self {
        let mut devices = Vec::new();
        let mut storage_error = None;
        match tested_devices::load_embedded() {
            Ok(catalog) => devices = catalog,
            Err(error) => storage_error = Some(error),
        }
        let mut state = Self {
            devices,
            search_model: String::new(),
            store_path: None,
            storage_error,
        };
        match tested_devices::default_store_path() {
            Ok(path) => {
                state.store_path = Some(path.clone());
                match tested_devices::load_catalog(&path) {
                    Ok(devices) => state.devices = devices,
                    Err(error) => state.storage_error = Some(error),
                }
            }
            Err(error) if state.storage_error.is_none() => state.storage_error = Some(error),
            Err(_) => {}
        }
        state
    }
}

pub fn show_tested_devices(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Dispositivos probados");
    ui.label("Read-only lab catalog of tests that passed. Search and inspect verified device records.");
    ui.label("Same device and method: only the newest record is shown (highest security patch, then highest build). Same device, different method: both are listed.");
    ui.label("Method is a stable procedure id: its visible name may change, the procedure stays the same.");
    ui.label("To add or update entries, edit the JSON file manually and restart ALEJA Tool.");
    ui.small("Bundled catalog: assets/tested-devices.json");
    if let Some(path) = &app.tested_devices_state.store_path {
        ui.small(format!("Additional local catalog: {}", path.display()));
    }
    if let Some(error) = &app.tested_devices_state.storage_error {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            format!("Catalog warning: {error}"),
        );
    }

    ui.separator();
    ui.heading("Lab records");
    ui.add(
        egui::TextEdit::singleline(&mut app.tested_devices_state.search_model)
            .hint_text("Search by model or model code")
            .desired_width(f32::INFINITY),
    );
    let query = app.tested_devices_state.search_model.trim();
    // Se clonan los registros: la lista tiene que ser dueña de
    // sus datos, porque el ScrollArea de abajo usa `app` (para
    // navegar al panel del método) y no puede pedirlo prestado
    // mientras `matches` siga prestando sus dispositivos.
    let matches: Vec<(usize, TestedDevice)> = app
        .tested_devices_state
        .devices
        .iter()
        .enumerate()
        .filter(|(_, device)| model_matches(device, query))
        .map(|(index, device)| (index, device.clone()))
        .collect();
    ui.label(format!(
        "Showing {} of {} records",
        matches.len(),
        app.tested_devices_state.devices.len()
    ));
    if app.tested_devices_state.devices.is_empty() {
        ui.label("No tested devices recorded yet.");
    } else if matches.is_empty() {
        ui.label("No records match that model.");
    }
    egui::ScrollArea::vertical()
        .max_height(360.0)
        .show(ui, |ui| {
            for (index, device) in matches {
                egui::CollapsingHeader::new(format!(
                    "{} {} ({}) — {}",
                    device.manufacturer,
                    device.model,
                    device.model_code,
                    device.outcome.label()
                ))
                .id_salt(("tested_device", index))
                .show(ui, |ui| {
                    egui::Grid::new(("tested_device_details", index))
                        .num_columns(2)
                        .show(ui, |ui| {
                            detail_row(ui, "Tested at", &device.tested_at);
                            detail_row(ui, "Variant / codename", &device.variant);
                            detail_row(ui, "Chipset", &device.chipset);
                            detail_row(ui, "Android version", &device.android_version);
                            detail_row(ui, "Build / fingerprint", &device.build);
                            detail_row(ui, "Security patch", &device.security_patch);
                            method_row(app, ui, &device.method);
                            detail_row(ui, "Result", device.outcome.label());
                            if !device.notes.is_empty() {
                                detail_row(ui, "Notes", &device.notes);
                            }
                        });
                    if !device.session_log.is_empty() {
                        egui::CollapsingHeader::new("Session log (identifiers redacted)")
                            .id_salt(("tested_device_log", index))
                            .show(ui, |ui| {
                                let mut log = device.session_log.clone();
                                ui.add(
                                    egui::TextEdit::multiline(&mut log)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(8)
                                        .code_editor()
                                        .interactive(false),
                                );
                            });
                    }
                });
            }
        });
}

fn model_matches(device: &TestedDevice, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || device.model.to_lowercase().contains(&query)
        || device.model_code.to_lowercase().contains(&query)
}

fn detail_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.strong(label);
    ui.label(if value.is_empty() { "—" } else { value });
    ui.end_row();
}

/// Fila del método: el nombre es un enlace que lleva al panel
/// donde vive ese procedimiento (al tocarlo, la GUI cambia a
/// ese panel y abre su sección). Los métodos sin panel conocido
/// quedan como texto plano.
fn method_row(app: &mut GuiApp, ui: &mut egui::Ui, method: &TestMethod) {
    ui.strong("Method");
    match method_panel(method) {
        Some(panel) => {
            if ui.link(method.label()).clicked() {
                app.go_to_panel(panel);
            }
        }
        None => {
            ui.label(method.label());
        }
    }
    ui.end_row();
}

/// Panel donde vive el procedimiento del método. `None` para
/// los métodos que aún no tienen panel en la GUI.
fn method_panel(method: &TestMethod) -> Option<Panel> {
    Some(match method {
        TestMethod::SamsungFrpEnableAdbMtpTestMode | TestMethod::SamsungFrpAdbBypass => {
            Panel::Mtp
        }
        TestMethod::Frp14TalkbackChrome => Panel::Frp14,
        TestMethod::OdinDumpPit => Panel::OdinPit,
        TestMethod::OdinEraseUserdata => Panel::OdinErase,
        TestMethod::OdinZeroFillPartitions => Panel::OdinZeroPartitions,
        TestMethod::AdbReadInfo => Panel::Info,
        // "Test ADB" vivía en el panel de Dispositivos;
        // ahora el panel ADB es "ADB: reboot e info".
        TestMethod::AdbTest => Panel::AdbReboot,
        TestMethod::Other(_) => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tested_devices::{TestMethod, TestOutcome};

    fn device(model: &str, model_code: &str) -> TestedDevice {
        TestedDevice {
            manufacturer: String::new(),
            model: model.to_string(),
            model_code: model_code.to_string(),
            variant: String::new(),
            chipset: String::new(),
            android_version: String::new(),
            build: String::new(),
            security_patch: String::new(),
            method: TestMethod::Other(String::new()),
            outcome: TestOutcome::Passed,
            tested_at: String::new(),
            notes: String::new(),
            session_log: String::new(),
        }
    }

    #[test]
    fn model_search_is_case_insensitive_and_matches_model_code() {
        let record = device("Galaxy A50", "SM-A505G");
        assert!(model_matches(&record, "galaxy a50"));
        assert!(model_matches(&record, "sm-a505g"));
        assert!(!model_matches(&record, "Galaxy S21"));
        assert!(model_matches(&record, ""));
    }

    #[test]
    fn method_panel_maps_each_known_method_to_its_panel() {
        assert_eq!(
            method_panel(&TestMethod::SamsungFrpEnableAdbMtpTestMode),
            Some(Panel::Mtp)
        );
        assert_eq!(
            method_panel(&TestMethod::SamsungFrpAdbBypass),
            Some(Panel::Mtp)
        );
        assert_eq!(
            method_panel(&TestMethod::Frp14TalkbackChrome),
            Some(Panel::Frp14)
        );
        assert_eq!(method_panel(&TestMethod::OdinDumpPit), Some(Panel::OdinPit));
        assert_eq!(
            method_panel(&TestMethod::OdinEraseUserdata),
            Some(Panel::OdinErase)
        );
        assert_eq!(
            method_panel(&TestMethod::OdinZeroFillPartitions),
            Some(Panel::OdinZeroPartitions)
        );
        assert_eq!(method_panel(&TestMethod::AdbReadInfo), Some(Panel::Info));
        assert_eq!(method_panel(&TestMethod::AdbTest), Some(Panel::AdbReboot));
        assert_eq!(
            method_panel(&TestMethod::Other("algo nuevo".to_string())),
            None
        );
    }
}
