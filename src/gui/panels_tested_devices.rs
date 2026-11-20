use std::path::PathBuf;

use eframe::egui;

use crate::core::file_log::redact_sensitive_log;
use crate::core::tested_devices::{self, TestOutcome, TestedDevice, MAX_LOG_BYTES};
use crate::gui::app::GuiApp;

#[derive(Default)]
struct TestedDeviceForm {
    manufacturer: String,
    model: String,
    model_code: String,
    variant: String,
    chipset: String,
    android_version: String,
    build: String,
    security_patch: String,
    method: String,
    outcome: Option<TestOutcome>,
    notes: String,
    session_log: String,
}

pub struct TestedDevicesState {
    devices: Vec<TestedDevice>,
    form: TestedDeviceForm,
    search_model: String,
    store_path: Option<PathBuf>,
    storage_error: Option<String>,
    feedback: Option<String>,
}

impl Default for TestedDevicesState {
    fn default() -> Self {
        let mut state = Self {
            devices: Vec::new(),
            form: TestedDeviceForm::default(),
            search_model: String::new(),
            store_path: None,
            storage_error: None,
            feedback: None,
        };
        match tested_devices::default_store_path() {
            Ok(path) => {
                state.store_path = Some(path.clone());
                match tested_devices::load(&path) {
                    Ok(devices) => state.devices = devices,
                    Err(error) => state.storage_error = Some(error),
                }
            }
            Err(error) => state.storage_error = Some(error),
        }
        state
    }
}

impl TestedDevicesState {
    fn add_record(&mut self) -> Result<(), String> {
        if let Some(error) = &self.storage_error {
            return Err(format!("Storage is unavailable: {error}"));
        }
        let path = self
            .store_path
            .as_ref()
            .ok_or_else(|| "tested devices storage path is unavailable".to_string())?;
        let manufacturer = self.form.manufacturer.trim();
        let model = self.form.model.trim();
        let model_code = self.form.model_code.trim();
        let method = self.form.method.trim();
        let outcome = self
            .form
            .outcome
            .ok_or_else(|| "choose a test result".to_string())?;
        if self.form.session_log.len() > MAX_LOG_BYTES {
            return Err(format!(
                "session log exceeds the {}-byte limit",
                MAX_LOG_BYTES
            ));
        }
        if manufacturer.is_empty() || model.is_empty() || model_code.is_empty() || method.is_empty()
        {
            return Err("manufacturer, model, model code, and method are required".to_string());
        }

        let record = TestedDevice {
            manufacturer: manufacturer.to_string(),
            model: model.to_string(),
            model_code: model_code.to_string(),
            variant: self.form.variant.trim().to_string(),
            chipset: self.form.chipset.trim().to_string(),
            android_version: self.form.android_version.trim().to_string(),
            build: self.form.build.trim().to_string(),
            security_patch: self.form.security_patch.trim().to_string(),
            method: method.to_string(),
            outcome,
            tested_at: format!("{} UTC", crate::core::file_log::format_timestamp_now()),
            notes: self.form.notes.trim().to_string(),
            session_log: redact_sensitive_log(&self.form.session_log),
        };
        let mut devices = self.devices.clone();
        devices.push(record);
        tested_devices::save(path, &devices)?;
        self.devices = devices;
        self.form = TestedDeviceForm::default();
        Ok(())
    }
}

pub fn show_tested_devices(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Tested Devices");
    ui.label("Local lab records for device models and the methods tested on them.");
    ui.label("Logs are stored locally with IMEIs and serial numbers redacted.");
    if let Some(path) = &app.tested_devices_state.store_path {
        ui.small(format!("Stored locally at: {}", path.display()));
    }
    if let Some(error) = &app.tested_devices_state.storage_error {
        ui.colored_label(
            egui::Color32::LIGHT_RED,
            format!("Storage unavailable; adding records is disabled: {error}"),
        );
    }

    ui.separator();
    ui.heading("Add a lab record");
    let form = &mut app.tested_devices_state.form;
    egui::Grid::new("tested_device_form")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Manufacturer *");
            ui.add(egui::TextEdit::singleline(&mut form.manufacturer).desired_width(280.0));
            ui.end_row();

            ui.label("Model *");
            ui.add(egui::TextEdit::singleline(&mut form.model).desired_width(280.0));
            ui.end_row();

            ui.label("Model code *");
            ui.add(egui::TextEdit::singleline(&mut form.model_code).desired_width(280.0));
            ui.end_row();

            ui.label("Variant / codename");
            ui.add(egui::TextEdit::singleline(&mut form.variant).desired_width(280.0));
            ui.end_row();

            ui.label("Chipset");
            ui.add(egui::TextEdit::singleline(&mut form.chipset).desired_width(280.0));
            ui.end_row();

            ui.label("Android version");
            ui.add(egui::TextEdit::singleline(&mut form.android_version).desired_width(280.0));
            ui.end_row();

            ui.label("Build / fingerprint");
            ui.add(egui::TextEdit::singleline(&mut form.build).desired_width(280.0));
            ui.end_row();

            ui.label("Security patch");
            ui.add(egui::TextEdit::singleline(&mut form.security_patch).desired_width(280.0));
            ui.end_row();

            ui.label("Method used *");
            ui.add(egui::TextEdit::singleline(&mut form.method).desired_width(280.0));
            ui.end_row();

            ui.label("Result *");
            egui::ComboBox::from_id_salt("tested_device_outcome")
                .selected_text(
                    form.outcome
                        .map(TestOutcome::label)
                        .unwrap_or("Select result"),
                )
                .show_ui(ui, |ui| {
                    for outcome in [
                        TestOutcome::Passed,
                        TestOutcome::Partial,
                        TestOutcome::Failed,
                        TestOutcome::Inconclusive,
                    ] {
                        ui.selectable_value(&mut form.outcome, Some(outcome), outcome.label());
                    }
                });
            ui.end_row();
        });
    ui.label("Notes");
    ui.add(
        egui::TextEdit::multiline(&mut app.tested_devices_state.form.notes)
            .desired_width(f32::INFINITY)
            .desired_rows(3),
    );
    ui.label("Session log (optional; recognized IMEI and serial fields are redacted when saved)");
    ui.add(
        egui::TextEdit::multiline(&mut app.tested_devices_state.form.session_log)
            .desired_width(f32::INFINITY)
            .desired_rows(8)
            .code_editor(),
    );

    let can_add = app.tested_devices_state.storage_error.is_none();
    if ui
        .add_enabled(can_add, egui::Button::new("Save tested device"))
        .clicked()
    {
        match app.tested_devices_state.add_record() {
            Ok(()) => app.tested_devices_state.feedback = Some("Record saved locally.".to_string()),
            Err(error) => app.tested_devices_state.feedback = Some(error),
        }
    }
    if let Some(feedback) = &app.tested_devices_state.feedback {
        ui.label(feedback);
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
                            detail_row(ui, "Method", &device.method);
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
            method: String::new(),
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
