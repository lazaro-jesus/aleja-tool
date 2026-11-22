use std::path::PathBuf;

use eframe::egui;

use crate::core::tested_devices::{self, TestedDevice};
use crate::gui::app::GuiApp;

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
    ui.heading("Tested Devices");
    ui.label("Read-only lab catalog of tests that passed. Search and inspect verified device records.");
    ui.label("Method is a stable procedure id: its visible name may change, the procedure stays the same.");
    ui.label("To add or update entries, edit the JSON file manually and restart ALEJA Tool.");
    ui.small("Bundled catalog: assets/tested-devices.json");
    if let Some(path) = &app.tested_devices_state.store_path {
        ui.small(format!("Additional local catalog: {}", path.display()));
    }
    if let Some(error) = &app.tested_devices_state.storage_error {
        ui.colored_label(
            egui::Color32::LIGHT_RED,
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
    let matches: Vec<_> = app
        .tested_devices_state
        .devices
        .iter()
        .enumerate()
        .filter(|(_, device)| model_matches(device, query))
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
                            detail_row(ui, "Method", device.method.label());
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
}
