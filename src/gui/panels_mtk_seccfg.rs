// Panel de seccfg MTK de la GUI (egui): lectura y escritura
// con sus guardas.
//
// Espejo de mtk/da/seccfg.rs y seccfg_v3.rs: la lectura
// verifica el hash (con el motor SEJ si es HW) y la escritura
// pasa por write_seccfg / write_seccfg_v3 (verificar antes,
// no-op, dry-run, readback + restauración). Cada job repite
// la cadena BROM -> DA1 -> DA2 de panels_mtk.rs
// (run_da_chain) y luego hace su operación antes del
// finish(). Todo el trabajo USB que bloquea va por
// GuiApp::spawn_job, nunca en el hilo de UI. JOB_DONE lo manda
// solo spawn_job al salir del hilo (DoneGuard en app.rs): los
// jobs no lo mandan.

use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::gpt::GptTable;
use crate::core::pmt::PmtTable;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobOutput};
use crate::mtk::da::{
    detect_seccfg_format, read_seccfg, read_seccfg_v3, write_seccfg, write_seccfg_v3, DaSession,
    SecCfgFormat, SeccfgLockState, SECCFG_PARTITION_NAME,
};

use super::panels_adb::{send_block, send_line};
use super::panels_devices::{
    parse_u64, selected_device_in_modes, selected_device_line, show_output,
};
use super::panels_mtk::{run_da_chain, MtkSeccfgRequest};

/// Lee los primeros bytes de la partición seccfg para detectar
/// su formato (V3 o V4) antes de leerla o escribirla: por GPT
/// o PMT si hay tabla, o por la dirección explícita si no.
/// Devuelve None (tras mandar el motivo al log) si no se pudo
/// leer o el formato no se reconoce.
fn detect_seccfg(
    tx: &Sender<String>,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    explicit_address: Option<u64>,
) -> Option<SecCfgFormat> {
    // 16 bytes bastan: el prefijo V3 mide 12 y la magia V4 son
    // los 4 primeros bytes.
    let bytes = if gpt.is_some() || pmt.is_some() {
        match session.read_partition_any(SECCFG_PARTITION_NAME, gpt, pmt, 16) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                send_line(tx, &format!("Could not read the seccfg partition: {error}"));
                match explicit_address {
                    Some(address) => match u32::try_from(address) {
                        Ok(address) => match session.read_flash(address, 16) {
                            Ok(bytes) => Some(bytes),
                            Err(error) => {
                                send_line(
                                    tx,
                                    &format!("Could not read seccfg at 0x{address:08x}: {error}"),
                                );
                                None
                            }
                        },
                        Err(_) => {
                            send_line(
                                tx,
                                &format!("Seccfg address 0x{address:x} does not fit in u32."),
                            );
                            None
                        }
                    },
                    None => None,
                }
            }
        }
    } else {
        match explicit_address {
            Some(address) => match u32::try_from(address) {
                Ok(address) => match session.read_flash(address, 16) {
                    Ok(bytes) => Some(bytes),
                    Err(error) => {
                        send_line(
                            tx,
                            &format!("Could not read seccfg at 0x{address:08x}: {error}"),
                        );
                        None
                    }
                },
                Err(_) => {
                    send_line(
                        tx,
                        &format!("Seccfg address 0x{address:x} does not fit in u32."),
                    );
                    None
                }
            },
            None => {
                send_line(
                    tx,
                    "No GPT/PMT table and no explicit seccfg address: cannot locate seccfg.",
                );
                None
            }
        }
    };
    let Some(bytes) = bytes else {
        return None;
    };
    let format = detect_seccfg_format(&bytes);
    match format {
        SecCfgFormat::V3 | SecCfgFormat::V4 => {
            send_line(tx, &format!("Seccfg format: {}", format.display()));
            Some(format)
        }
        SecCfgFormat::Unknown => {
            send_line(tx, "Unknown seccfg format: neither V3 nor V4.");
            None
        }
    }
}

/// MTK: seccfg en solo lectura primero, y escritura con sus
/// guardas. La lectura verifica el hash (con el motor SEJ si
/// es HW). La escritura pasa por write_seccfg / write_seccfg_v3:
/// verificar antes, no-op, dry-run, readback + restauración.
/// Con dry-run solo se valida y se anota el plan. Sin dry-run,
/// pide confirmación en una ventana antes de escribir de verdad.
pub fn show_mtk_seccfg(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTK: seccfg (read / write)");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            egui::Color32::LIGHT_GREEN,
            "DRY-RUN enabled: the seccfg write is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Dry-run is OFF: writing seccfg changes the lock state of the device for real. Confirmation is required.",
        );
    }
    ui.label("DA file:");
    ui.text_edit_singleline(&mut app.mtk_state.da_path);
    ui.label("Preloader file (optional, for the EMI blob if the DA needs DRAM config):");
    ui.text_edit_singleline(&mut app.mtk_state.preloader_path);
    ui.label("Explicit seccfg address (hex 0x... or decimal; empty = resolve by GPT):");
    ui.text_edit_singleline(&mut app.mtk_state.seccfg_address);
    ui.horizontal(|ui| {
        ui.label("Write target:");
        ui.radio_value(
            &mut app.mtk_state.seccfg_desired,
            SeccfgLockState::Locked,
            "Locked",
        );
        ui.radio_value(
            &mut app.mtk_state.seccfg_desired,
            SeccfgLockState::Unlocked,
            "Unlocked",
        );
    });
    ui.checkbox(
        &mut app.mtk_state.seccfg_critical,
        "Critical: also change dm-verity (V4 only; unlock + critical -> 1, lock + critical -> 0)",
    );
    if !app.mtk_state.seccfg_error.is_empty() {
        ui.colored_label(egui::Color32::LIGHT_RED, app.mtk_state.seccfg_error.clone());
    }
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Read seccfg"))
            .clicked()
        {
            seccfg_read_clicked(app);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Write seccfg"))
            .clicked()
        {
            seccfg_write_clicked(app);
        }
    });
    show_seccfg_write_confirm_window(app, ui);
    show_output(ui, &app.mtk_state.seccfg_read_output, app.is_busy());
    show_output(ui, &app.mtk_state.seccfg_write_output, app.is_busy());
}

/// Valida en el hilo de UI la petición de seccfg y lanza el
/// job de lectura (solo lectura, sin confirmación).
fn seccfg_read_clicked(app: &mut GuiApp) {
    app.mtk_state.seccfg_error.clear();
    let (device, request) = match seccfg_request(app) {
        Ok(found) => found,
        Err(message) => {
            app.mtk_state.seccfg_error = message;
            return;
        }
    };
    app.spawn_job("MTK read seccfg", JobOutput::MtkSeccfgRead, move |tx| {
        seccfg_read_job(&tx, device, request);
    });
}

/// Valida en el hilo de UI la petición de seccfg y lanza el
/// job de escritura (directo en dry-run, con confirmación si
/// escribe de verdad).
fn seccfg_write_clicked(app: &mut GuiApp) {
    app.mtk_state.seccfg_error.clear();
    let (device, request) = match seccfg_request(app) {
        Ok(found) => found,
        Err(message) => {
            app.mtk_state.seccfg_error = message;
            return;
        }
    };
    if app.dry_run {
        launch_seccfg_write_job(app, device, request);
    } else {
        app.mtk_state.seccfg_write_pending = Some(request);
        app.mtk_state.confirm_seccfg_write = true;
    }
}

/// Valida en el hilo de UI los campos comunes de seccfg
/// (equipo en BROM/Preloader, fichero DA, dirección explícita)
/// y devuelve el equipo y la petición.
fn seccfg_request(app: &mut GuiApp) -> Result<(UsbDevice, MtkSeccfgRequest), String> {
    let device = selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom])?;
    let da_path = app.mtk_state.da_path.trim().to_string();
    if da_path.is_empty() {
        return Err("DA file path is empty.".to_string());
    }
    let preloader_path = app.mtk_state.preloader_path.trim().to_string();
    let explicit_address = {
        let text = app.mtk_state.seccfg_address.trim();
        if text.is_empty() {
            None
        } else {
            match parse_u64(text) {
                Some(address) => Some(address),
                None => return Err(format!("Seccfg address is not a number: {text}")),
            }
        }
    };
    Ok((
        device,
        MtkSeccfgRequest {
            da_path,
            preloader_path,
            explicit_address,
            desired: app.mtk_state.seccfg_desired,
            critical: app.mtk_state.seccfg_critical,
        },
    ))
}

/// Ventana de confirmación de la escritura real de seccfg.
/// La decisión se recoge en variables locales y el job se
/// lanza fuera de la ventana, para no prestar `app` dentro de
/// su propio cierre.
fn show_seccfg_write_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.mtk_state.confirm_seccfg_write {
        return;
    }
    let Some(request) = app.mtk_state.seccfg_write_pending.clone() else {
        app.mtk_state.confirm_seccfg_write = false;
        return;
    };
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm seccfg write")
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                "This changes the lock state of the device for real.",
            );
            ui.label(format!("Target state: {}", request.desired.display()));
            if request.critical {
                ui.label("Critical: dm-verity is also changed (V4 only).");
            }
            ui.horizontal(|ui| {
                if ui.button("Write for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        });
    if confirmed || cancelled || !window_open {
        app.mtk_state.confirm_seccfg_write = false;
    }
    if confirmed {
        match selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]) {
            Ok(device) => launch_seccfg_write_job(app, device, request),
            Err(message) => app.log_line(message),
        }
    }
}

/// Lanza el job de escritura de seccfg (hilo de trabajo,
/// nunca UI).
fn launch_seccfg_write_job(app: &mut GuiApp, device: UsbDevice, request: MtkSeccfgRequest) {
    app.mtk_state.seccfg_write_pending = None;
    let dry_run = app.dry_run;
    app.spawn_job("MTK write seccfg", JobOutput::MtkSeccfgWrite, move |tx| {
        seccfg_write_job(&tx, device, request, dry_run);
    });
}

/// Trabajo del job de lectura de seccfg (hilo de trabajo,
/// nunca UI): cadena DA, detección de formato y lectura con
/// verificación. Solo lectura: no escribe nada en el equipo.
fn seccfg_read_job(tx: &Sender<String>, device: UsbDevice, request: MtkSeccfgRequest) {
    let Some(mut chain) = run_da_chain(tx, &device, &request.da_path, &request.preloader_path)
    else {
        return;
    };
    let format = detect_seccfg(
        tx,
        &mut chain.session,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        request.explicit_address,
    );
    match format {
        Some(SecCfgFormat::V3) => {
            match read_seccfg_v3(
                &mut chain.session,
                chain.gpt.as_ref(),
                request.explicit_address,
            ) {
                Ok(seccfg) => send_block(tx, &seccfg.display()),
                Err(error) => send_line(tx, &format!("Could not read seccfg V3: {error}")),
            }
        }
        Some(SecCfgFormat::V4) => {
            match read_seccfg(
                &mut chain.session,
                chain.gpt.as_ref(),
                request.explicit_address,
            ) {
                Ok(seccfg) => send_block(tx, &seccfg.display()),
                Err(error) => send_line(tx, &format!("Could not read seccfg: {error}")),
            }
        }
        _ => {}
    }
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
}

/// Trabajo del job de escritura de seccfg (hilo de trabajo,
/// nunca UI): cadena DA, detección de formato y escritura por
/// write_seccfg / write_seccfg_v3, con sus guardas (verificar
/// antes, no-op, dry-run, readback + restauración).
fn seccfg_write_job(
    tx: &Sender<String>,
    device: UsbDevice,
    request: MtkSeccfgRequest,
    dry_run: bool,
) {
    let Some(mut chain) = run_da_chain(tx, &device, &request.da_path, &request.preloader_path)
    else {
        return;
    };
    // La guarda de dry-run de la sesión es lo que hace que
    // write_seccfg solo valide y anote el plan.
    chain.session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is written to the device.");
    }
    let format = detect_seccfg(
        tx,
        &mut chain.session,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        request.explicit_address,
    );
    match format {
        Some(SecCfgFormat::V3) => {
            match write_seccfg_v3(
                &mut chain.session,
                request.desired,
                chain.gpt.as_ref(),
                request.explicit_address,
            ) {
                Ok(report) => {
                    send_line(tx, &report.display());
                    if dry_run {
                        send_line(tx, "Dry-run plan:");
                        send_block(tx, &chain.session.dry_run_plan());
                    }
                }
                Err(error) => send_line(tx, &format!("Could not write seccfg V3: {error}")),
            }
        }
        Some(SecCfgFormat::V4) => {
            match write_seccfg(
                &mut chain.session,
                request.desired,
                request.critical,
                chain.gpt.as_ref(),
                request.explicit_address,
            ) {
                Ok(report) => {
                    send_line(tx, &report.display());
                    if dry_run {
                        send_line(tx, "Dry-run plan:");
                        send_block(tx, &chain.session.dry_run_plan());
                    }
                }
                Err(error) => send_line(tx, &format!("Could not write seccfg: {error}")),
            }
        }
        _ => {}
    }
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
}
