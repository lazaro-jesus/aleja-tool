// panels_portada.rs — Portada: vista inicial de la GUI egui
// (tanda 5, lote 1).
//
// Resumen y accesos rápidos: tarjeta del equipo activo
// (producto USB por enumeración, modo, VID:PID y serie si
// la hay), acciones rápidas (leer información con el job
// REAL del panel Info, refrescar USB, abrir el flujo
// Samsung), accesos directos a los flujos principales y la
// salida del último trabajo. Sin estado propio: usa el de
// dispositivos y el resumen del último trabajo de GuiApp.
// La navegación es solo vía GuiApp::go_to_panel.

use std::time::Instant;

use eframe::egui;

use super::app::{job_outcome_color, GuiApp, Panel, row_button, row_button_enabled};
use super::logos::{BRAND_BUTTON_SIZE, Brand};
use super::panels_devices::{
    card, launch_read_info, refresh_devices, selected_device, show_output,
};

/// Portada: resumen y accesos rápidos.
pub fn show_portada(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Portada");
    ui.label("Resumen y accesos rápidos.");
    let device = selected_device(app);
    let busy = app.is_busy();
    card(ui, "Equipo activo", |ui| {
        match &device {
            Some(device) => {
                // La enumeración USB no trae el modelo del
                // equipo (eso sale de "Leer información"):
                // display_name es el producto USB.
                ui.label(format!("Equipo: {}", device.display_name()));
                ui.label(
                    "Nombre descriptivo USB: el modelo exacto sale con «Leer información».",
                );
                ui.label(format!("Modo: {}", device.mode.label()));
                ui.label(format!(
                    "USB: {:04x}:{:04x}",
                    device.vendor_id, device.product_id
                ));
                if let Some(serial) = &device.serial_number {
                    ui.label(format!("Serie: {serial}"));
                }
            }
            None => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    egui::RichText::new(
                        "Sin equipo seleccionado: conecta un equipo y elígelo en la columna 1.",
                    )
                    .strong(),
                );
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if row_button_enabled(ui, !busy && device.is_some(), "Leer información").clicked()
            {
                // El botón solo se activa con selección: el
                // job REAL del panel Info, no un stub.
                if let Some(device) = device.clone() {
                    launch_read_info(app, device);
                }
            }
            if row_button(ui, "Refrescar USB").clicked() {
                refresh_devices(app);
                app.devices_state.last_refresh = Some(Instant::now());
            }
            if row_button(ui, "Abrir flujo Samsung").clicked() {
                app.go_to_panel(Panel::OdinTar);
            }
        });
    });
    ui.add_space(8.0);
    card(ui, "Accesos rápidos", |ui| {
        ui.horizontal_wrapped(|ui| {
            if row_button(ui, "Flashear firmware .tar").clicked() {
                app.go_to_panel(Panel::OdinTar);
            }
            if row_button(ui, "MTK BROM → DA").clicked() {
                app.go_to_panel(Panel::MtkDa);
            }
            if row_button(ui, "FRP Samsung").clicked() {
                app.go_to_panel(Panel::Mtp);
            }
            if row_button(ui, "Vigilar USB").clicked() {
                app.go_to_panel(Panel::Watch);
            }
        });
    });
    ui.add_space(8.0);
    card(ui, "Marcas", |ui| {
        ui.horizontal_wrapped(|ui| {
            for brand in Brand::ALL {
                let destination = brand.destination();
                let active = app.panel.destination() == destination;
                let response = app
                    .brand_button(ui, brand, active, BRAND_BUTTON_SIZE)
                    .on_hover_text(format!("Ir a {}", brand.name()));
                if response.clicked() {
                    app.go_to_destination(destination);
                }
            }
        });
    });
    ui.add_space(8.0);
    card(ui, "Salida del último trabajo", |ui| {
        if let Some(label) = app.busy.clone() {
            // Trabajo en curso: la salida del panel que lo
            // lanzó, con el indicador de ejecución.
            ui.label(format!("Trabajando: {label}…"));
            match app.job_output_for_label(&label) {
                Some((_, lines)) => show_output(ui, lines, true),
                None => {
                    ui.label("En ejecución…");
                }
            }
        } else if let Some(summary) = app.last_job_summary.clone() {
            let text = format!(
                "{} — {}{}",
                summary.label,
                summary.outcome.word(),
                if summary.detail.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", summary.detail)
                }
            );
            match job_outcome_color(summary.outcome, ui.visuals().dark_mode) {
                Some(color) => {
                    ui.colored_label(color, egui::RichText::new(text).strong());
                }
                None => {
                    ui.label(egui::RichText::new(text).strong());
                }
            }
            show_output(ui, app.last_job_output(), false);
        } else {
            ui.label("Aún no se ha ejecutado ningún trabajo.");
        }
    });
}
