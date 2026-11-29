// Panel de seccfg MTK de la GUI (egui): lectura y escritura
// con sus guardas.
//
// Los flujos (detectar, leer, copiar, escribir, restaurar)
// viven una sola vez en mtk::seccfg_chain, compartidos con
// la consola: la lectura verifica el hash (con el motor SEJ
// si es HW) y la escritura pasa por write_seccfg /
// write_seccfg_v3 (verificar antes, no-op, dry-run, readback
// + restauración). Cada job repite la cadena BROM -> DA1 ->
// DA2 de panels_mtk.rs (run_da_chain) y luego hace su
// operación antes del finish(). Todo el trabajo USB que
// bloquea va por GuiApp::spawn_job, nunca en el hilo de UI.
// JobEvent::Done lo manda solo spawn_job al salir del hilo
// (DoneGuard en app.rs): los jobs no lo mandan.

use std::path::Path;
use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobEvent, JobOutput};
use super::logos::Brand;
use super::theme::{error_text_color, ok_text_color, warning_text_color};
use crate::gui::pickers;
use crate::mtk::da::{load_seccfg_backup, SeccfgLockState};
use crate::mtk::da_chain::ChainLang;
use crate::mtk::seccfg_chain::{
    backup_current_seccfg, detect_seccfg, read_current_seccfg, restore_seccfg_op,
    seccfg_address, write_seccfg_op, SeccfgBackup, SeccfgDetect, SeccfgMsg, SeccfgOut,
    SeccfgReadContext,
};
use super::panels_adb::{send_block, send_event, send_line};
use super::panels_devices::{
    selected_device_in_modes, selected_device_line, show_output,
};
use crate::core::parse::parse_u64;
use super::panels_mtk::{
    resolve_mtk_brom_session, run_da_chain, DaChain, MtkSeccfgRequest,
    MtkSeccfgRestoreRequest, SeccfgBackupRecord, SeccfgCurrentInfo,
};

/// Prefijo de la línea de log de una copia de seccfg
/// guardada en disco (P1-4): el evento estructurado
/// `JobEvent::SeccfgBackup` la renderiza con este formato al
/// registrarse, y GuiApp guarda la copia en
/// MtkState::seccfg_backup: es lo que habilita el botón
/// Write sin anulación. Formato:
/// `SECCFG-BACKUP: <ruta> | sha256=<hex> | <formato> |
/// lock=<estado> | at=0x<dirección>`.
/// La ruta no puede contener '|'.
pub(crate) const SECCFG_BACKUP_SENTINEL: &str = "SECCFG-BACKUP:";
/// Prefijo de la línea de log del estado actual leído del
/// seccfg (P1-4): el evento estructurado
/// `JobEvent::SeccfgCurrent` la renderiza con este formato al
/// registrarse, y GuiApp lo guarda en
/// MtkState::seccfg_current: la ventana de confirmación
/// muestra el estado actual junto al objetivo, en vez de solo
/// el objetivo. Formato:
/// `SECCFG-CURRENT: <formato> | lock=<estado> |
/// algo=<algoritmo> | at=0x<dirección>`.
pub(crate) const SECCFG_CURRENT_SENTINEL: &str = "SECCFG-CURRENT:";

/// MTK: seccfg en solo lectura primero, y escritura con sus
/// guardas. La lectura verifica el hash (con el motor SEJ si
/// es HW). La escritura pasa por write_seccfg / write_seccfg_v3:
/// verificar antes, no-op, dry-run, readback + restauración.
/// Con dry-run solo se valida y se anota el plan. Sin dry-run,
/// pide confirmación en una ventana antes de escribir de verdad.
pub fn show_mtk_seccfg(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::MediaTek, "MTK: seccfg (read / write)");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the seccfg write is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: writing seccfg changes the lock state of the device for real. Confirmation is required.",
        );
    }
    ui.label("DA file:");
    pickers::da_file_field(ui, &mut app.mtk_state.da_path);
    ui.label("Preloader file (optional, for the EMI blob if the DA needs DRAM config):");
    pickers::open_file_field(
        ui,
        &mut app.mtk_state.preloader_path,
        pickers::BIN_FILTERS,
        None,
    );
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
        ui.colored_label(error_text_color(ui.visuals().dark_mode), app.mtk_state.seccfg_error.clone());
    }
    // Copia de seguridad: la escritura exige una copia tomada
    // en esta sesión, salvo anulación explícita. La copia se
    // toma con "Backup seccfg" o, si no, el propio job de
    // escritura toma una fresca antes de escribir (y cancela
    // si la copia falla).
    match &app.mtk_state.seccfg_backup {
        Some(record) => {
            ui.label(format!("Seccfg backup: {}", record.display()));
        }
        None => {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "No seccfg backup taken in this session: take a backup first, or tick the override to write without one.",
            );
        }
    }
    ui.checkbox(
        &mut app.mtk_state.seccfg_backup_override,
        "Write without a seccfg backup (I accept the risk)",
    );
    if let Some(current) = &app.mtk_state.seccfg_current {
        ui.label(format!("Current seccfg: {}", current.display()));
    }
    ui.label("Backup file to restore (.bin, with its .json sidecar next to it):");
    pickers::open_file_field(
        ui,
        &mut app.mtk_state.seccfg_restore_path,
        pickers::BIN_FILTERS,
        None,
    );
    let busy = app.is_busy();
    // En dry-run no se escribe nada, así que la puerta de la
    // copia no aplica: el plan se puede probar sin copia. En
    // vivo, Write exige copia o anulación explícita.
    let write_enabled = !busy
        && (app.dry_run
            || app.mtk_state.seccfg_backup.is_some()
            || app.mtk_state.seccfg_backup_override);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Read seccfg"))
            .clicked()
        {
            seccfg_read_clicked(app);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Backup seccfg"))
            .clicked()
        {
            seccfg_backup_clicked(app);
        }
        if ui
            .add_enabled(write_enabled, egui::Button::new("Write seccfg"))
            .clicked()
        {
            seccfg_write_clicked(app);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Restore seccfg from file"))
            .clicked()
        {
            seccfg_restore_clicked(app);
        }
    });
    show_seccfg_write_confirm_window(app, ui);
    show_seccfg_restore_confirm_window(app, ui);
    show_output(ui, &app.mtk_state.seccfg_output, app.is_busy());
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
/// escribe de verdad). La anulación de la copia se recoge de
/// la casilla del panel: con ella, el job escribe sin tomar
/// copia antes; sin ella, el job toma una copia fresca y
/// cancela si la copia falla.
fn seccfg_write_clicked(app: &mut GuiApp) {
    app.mtk_state.seccfg_error.clear();
    let (device, mut request) = match seccfg_request(app) {
        Ok(found) => found,
        Err(message) => {
            app.mtk_state.seccfg_error = message;
            return;
        }
    };
    request.skip_backup = app.mtk_state.seccfg_backup_override;
    if app.dry_run {
        launch_seccfg_write_job(app, device, request);
    } else {
        app.pin_confirm_device(device.as_ref());
        app.mtk_state.seccfg_write_pending = Some(request);
        app.mtk_state.confirm_seccfg_write = true;
    }
}

/// Valida en el hilo de UI la petición de seccfg y lanza el
/// job de copia (solo lectura del equipo + escritura en disco,
/// sin confirmación).
fn seccfg_backup_clicked(app: &mut GuiApp) {
    app.mtk_state.seccfg_error.clear();
    let (device, request) = match seccfg_request(app) {
        Ok(found) => found,
        Err(message) => {
            app.mtk_state.seccfg_error = message;
            return;
        }
    };
    app.spawn_job("MTK backup seccfg", JobOutput::MtkSeccfgBackup, move |tx| {
        seccfg_backup_job(&tx, device, request);
    });
}

/// Valida en el hilo de UI la petición de restauración: equipo
/// + DA como en seccfg_request, y el backup se carga y se
/// verifica en el host (fichero local pequeño) antes de abrir
/// la ventana de confirmación. Si la carga falla, el error va
/// al panel y no se abre nada.
fn seccfg_restore_clicked(app: &mut GuiApp) {
    app.mtk_state.seccfg_error.clear();
    let (device, request) = match seccfg_request(app) {
        Ok(found) => found,
        Err(message) => {
            app.mtk_state.seccfg_error = message;
            return;
        }
    };
    let backup_path = app.mtk_state.seccfg_restore_path.trim().to_string();
    if backup_path.is_empty() {
        app.mtk_state.seccfg_error = "Backup file path is empty.".to_string();
        return;
    }
    let loaded = match load_seccfg_backup(Path::new(&backup_path)) {
        Ok(loaded) => loaded,
        Err(error) => {
            app.mtk_state.seccfg_error = format!("Cannot load seccfg backup: {error}");
            return;
        }
    };
    // El trabajo de restauración vuelve a verificar con la
    // sesión (por si el hash es HW); aquí solo se comprueba
    // que el fichero es un backup válido. El equipo queda
    // fijado al abrir la ventana (revisión profunda,
    // ítem 4); al confirmar se comprueba que siga siendo ese.
    app.pin_confirm_device(device.as_ref());
    app.mtk_state.seccfg_restore_pending = Some(MtkSeccfgRestoreRequest {
        da_path: request.da_path,
        preloader_path: request.preloader_path,
        auth_path: request.auth_path,
        sla_key_path: request.sla_key_path,
        explicit_address: request.explicit_address,
        backup_path,
        backup_bytes: loaded.bytes,
        backup_sha256: loaded.sha256,
        format: loaded.format,
        target_lock: loaded.lock,
        target_algo: loaded.algo,
        target_address: loaded.address,
    });
    app.mtk_state.confirm_seccfg_restore = true;
}

/// Valida en el hilo de UI los campos comunes de seccfg
/// (equipo en BROM/Preloader, fichero DA, dirección explícita)
/// y devuelve el equipo y la petición. Sin equipo seleccionado
/// no falla: el job espera a que aparezca el puerto MTK (ver
/// resolve_mtk_brom_session); el equipo va como Option.
fn seccfg_request(app: &mut GuiApp) -> Result<(Option<UsbDevice>, MtkSeccfgRequest), String> {
    let device = selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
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
            auth_path: app.mtk_state.auth_path.trim().to_string(),
            sla_key_path: app.mtk_state.sla_key_path.trim().to_string(),
            explicit_address,
            desired: app.mtk_state.seccfg_desired,
            critical: app.mtk_state.seccfg_critical,
            skip_backup: false,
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
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-seccfg-write")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm seccfg write");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This changes the lock state of the device for real.",
            );
            // Estado actual junto al objetivo: lo último leído
            // del equipo (si no se ha leído nada, se avisa).
            match &app.mtk_state.seccfg_current {
                Some(current) => {
                    ui.label(format!("Current state: {}", current.display()));
                }
                None => {
                    ui.colored_label(
                        warning_text_color(ui.visuals().dark_mode),
                        "Current state unknown: read seccfg first (recommended).",
                    );
                }
            }
            ui.label(format!("Target state: {}", request.desired.display()));
            if request.critical {
                ui.label("Critical: dm-verity is also changed (V4 only).");
            }
            if request.skip_backup {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "Writing WITHOUT a seccfg backup (operator override).",
                );
            } else {
                ui.label("A fresh backup is taken before writing; the write aborts if the backup fails.");
            }
            ui.horizontal(|ui| {
                if ui.button("Write for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.mtk_state.confirm_seccfg_write = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana (si lo
        // había: sin equipo el job espera a que aparezca el
        // puerto); si la selección cambió, se rechaza sin
        // ejecutar nada.
        match app.resolve_pinned_device_in_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) {
            Ok(device) => launch_seccfg_write_job(app, device, request),
            Err(message) => {
                app.mtk_state.seccfg_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de escritura de seccfg (hilo de trabajo,
/// nunca UI).
fn launch_seccfg_write_job(app: &mut GuiApp, device: Option<UsbDevice>, request: MtkSeccfgRequest) {
    app.mtk_state.seccfg_write_pending = None;
    let dry_run = app.dry_run;
    app.spawn_job("MTK write seccfg", JobOutput::MtkSeccfgWrite, move |tx| {
        seccfg_write_job(&tx, device, request, dry_run);
    });
}

/// Ventana de confirmación de la restauración de seccfg desde
/// un backup: muestra el estado actual (si se ha leído) junto
/// al estado del backup, como la ventana de escritura. La
/// decisión se recoge en variables locales y el job se lanza
/// fuera de la ventana, para no prestar `app` dentro de su
/// propio cierre.
fn show_seccfg_restore_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.mtk_state.confirm_seccfg_restore {
        return;
    }
    let Some(request) = app.mtk_state.seccfg_restore_pending.clone() else {
        app.mtk_state.confirm_seccfg_restore = false;
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-seccfg-restore")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm seccfg restore");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This overwrites the seccfg of the device with the backup for real.",
            );
            ui.label(format!(
                "Backup file: {} (SHA-256 {})",
                request.backup_path, request.backup_sha256
            ));
            ui.label(format!(
                "Backup state: {} lock={} algo={}{}",
                request.format.display(),
                request.target_lock,
                request.target_algo,
                match request.target_address {
                    Some(address) => format!(" at 0x{address:x}"),
                    None => String::new(),
                }
            ));
            match &app.mtk_state.seccfg_current {
                Some(current) => {
                    ui.label(format!("Current state: {}", current.display()));
                }
                None => {
                    ui.colored_label(
                        warning_text_color(ui.visuals().dark_mode),
                        "Current state unknown: read seccfg first (recommended).",
                    );
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Restore for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.mtk_state.confirm_seccfg_restore = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana (si lo
        // había: sin equipo el job espera a que aparezca el
        // puerto); si la selección cambió, se rechaza sin
        // ejecutar nada.
        match app.resolve_pinned_device_in_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) {
            Ok(device) => launch_seccfg_restore_job(app, device, request),
            Err(message) => {
                app.mtk_state.seccfg_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de restauración de seccfg (hilo de trabajo,
/// nunca UI). En dry-run solo se valida y se anota el plan,
/// como en la escritura.
fn launch_seccfg_restore_job(
    app: &mut GuiApp,
    device: Option<UsbDevice>,
    request: MtkSeccfgRestoreRequest,
) {
    app.mtk_state.seccfg_restore_pending = None;
    let dry_run = app.dry_run;
    app.spawn_job(
        "MTK restore seccfg",
        JobOutput::MtkSeccfgWrite,
        move |tx| {
            seccfg_restore_job(&tx, device, request, dry_run);
        },
    );
}

/// Emite el evento de una copia guardada: primero el evento
/// estructurado (que actualiza el estado del panel y deja su
/// línea en el registro) y luego la confirmación. La usan el
/// job de copia y el job de escritura (que toma una copia
/// fresca antes de escribir).
fn emit_seccfg_backup_saved(tx: &Sender<JobEvent>, out: &mut SeccfgOut, backup: SeccfgBackup) {
    let record = SeccfgBackupRecord {
        path: backup.path,
        sha256: backup.sha256,
        format: backup.format.display().to_string(),
        lock: backup.lock,
        address: backup.address,
    };
    send_event(tx, JobEvent::SeccfgBackup(record.clone()));
    out.say(SeccfgMsg::BackupSaved {
        path: record.path,
        sha256: record.sha256,
    });
}

/// Termina la sesión DA2 (hilo de trabajo): lo que hacen
/// las guardas legacy-only al abortar con una sesión XFlash,
/// para no dejar el equipo en modo DA (antes la cadena
/// apagaba la DA XFlash por dentro al devolver None).
fn finish_chain(tx: &Sender<JobEvent>, mut chain: DaChain) {
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
}

/// Trabajo del job de lectura de seccfg (hilo de trabajo,
/// nunca UI): cadena DA, detección de formato y lectura con
/// verificación. Solo lectura: no escribe nada en el equipo.
fn seccfg_read_job(tx: &Sender<JobEvent>, selected: Option<UsbDevice>, request: MtkSeccfgRequest) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", &request.auth_path, &request.sla_key_path)
    else {
        return;
    };
    // El seccfg solo existe en legacy: con una sesión
    // XFlash se aborta con un mensaje claro, sin tocar nada
    // (y se termina la sesión, para no dejar el equipo en
    // modo DA).
    let Some(legacy) = chain.session.as_legacy_mut() else {
        send_line(tx, "seccfg is not supported on XFlash sessions (legacy DA only).");
        finish_chain(tx, chain);
        return;
    };
    let mut emit = |line: String| send_line(tx, &line);
    let mut out = SeccfgOut::new(&mut emit, ChainLang::English);
    if let SeccfgDetect::Found(format) = detect_seccfg(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        request.explicit_address,
        true,
    ) {
        if let Some(current) = read_current_seccfg(
            &mut out,
            legacy,
            chain.gpt.as_ref(),
            request.explicit_address,
            format,
            SeccfgReadContext::Read,
        ) {
            send_block(tx, &current.display);
            if let Some(address) = seccfg_address(
                chain.gpt.as_ref(),
                chain.pmt.as_ref(),
                request.explicit_address,
            ) {
                send_event(
                    tx,
                    JobEvent::SeccfgCurrent(SeccfgCurrentInfo {
                        format: format.display().to_string(),
                        lock: current.lock,
                        algo: current.algo,
                        address,
                    }),
                );
            }
        }
    }
    out.finish_session(legacy);
}

/// Trabajo del job de copia de seccfg (hilo de trabajo, nunca
/// UI): cadena DA, detección de formato y copia a disco. Solo
/// lectura del equipo + escritura en disco: no escribe nada
/// en el equipo.
fn seccfg_backup_job(tx: &Sender<JobEvent>, selected: Option<UsbDevice>, request: MtkSeccfgRequest) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", &request.auth_path, &request.sla_key_path)
    else {
        return;
    };
    // El seccfg solo existe en legacy: con una sesión
    // XFlash se aborta con un mensaje claro, sin tocar nada
    // (y se termina la sesión, para no dejar el equipo en
    // modo DA).
    let Some(legacy) = chain.session.as_legacy_mut() else {
        send_line(tx, "seccfg is not supported on XFlash sessions (legacy DA only).");
        finish_chain(tx, chain);
        return;
    };
    let mut emit = |line: String| send_line(tx, &line);
    let mut out = SeccfgOut::new(&mut emit, ChainLang::English);
    match detect_seccfg(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        request.explicit_address,
        true,
    ) {
        SeccfgDetect::Found(format) => {
            if let Some(backup) = backup_current_seccfg(
                &mut out,
                legacy,
                chain.gpt.as_ref(),
                chain.pmt.as_ref(),
                request.explicit_address,
                format,
            ) {
                emit_seccfg_backup_saved(tx, &mut out, backup);
            }
        }
        _ => out.say(SeccfgMsg::BackupAbortedFormatNotDetected),
    }
    out.finish_session(legacy);
}

/// Trabajo del job de restauración de seccfg (hilo de trabajo,
/// nunca UI): cadena DA y restauración del backup con
/// restore_seccfg / restore_seccfg_v3, que verifican el backup
/// con la sesión (hash HW incluido), no hacen nada si el
/// equipo ya está en ese estado, y en dry-run solo validan y
/// anotan el plan.
fn seccfg_restore_job(
    tx: &Sender<JobEvent>,
    selected: Option<UsbDevice>,
    request: MtkSeccfgRestoreRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", &request.auth_path, &request.sla_key_path)
    else {
        return;
    };
    // El seccfg solo existe en legacy: con una sesión
    // XFlash se aborta con un mensaje claro, sin tocar nada
    // (y se termina la sesión, para no dejar el equipo en
    // modo DA).
    let Some(legacy) = chain.session.as_legacy_mut() else {
        send_line(tx, "seccfg is not supported on XFlash sessions (legacy DA only).");
        finish_chain(tx, chain);
        return;
    };
    legacy.set_dry_run(dry_run);
    let mut emit = |line: String| send_line(tx, &line);
    let mut out = SeccfgOut::new(&mut emit, ChainLang::English);
    if dry_run {
        out.say(SeccfgMsg::DryRunEnabled);
    }
    restore_seccfg_op(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        request.explicit_address,
        request.format,
        &request.backup_bytes,
        dry_run,
    );
    out.finish_session(legacy);
}

/// Trabajo del job de escritura de seccfg (hilo de trabajo,
/// nunca UI): cadena DA, detección de formato, copia de
/// seguridad del seccfg actual y escritura por write_seccfg /
/// write_seccfg_v3, con sus guardas (verificar antes, no-op,
/// dry-run, readback + restauración). La copia se toma ANTES
/// de escribir y la escritura se cancela si la copia falla
/// (salvo anulación explícita del operador, o dry-run, donde
/// no se escribe nada y se sigue con el plan avisando).
fn seccfg_write_job(
    tx: &Sender<JobEvent>,
    selected: Option<UsbDevice>,
    request: MtkSeccfgRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", &request.auth_path, &request.sla_key_path)
    else {
        return;
    };
    // El seccfg solo existe en legacy: con una sesión
    // XFlash se aborta con un mensaje claro, sin tocar nada
    // (y se termina la sesión, para no dejar el equipo en
    // modo DA).
    let Some(legacy) = chain.session.as_legacy_mut() else {
        send_line(tx, "seccfg is not supported on XFlash sessions (legacy DA only).");
        finish_chain(tx, chain);
        return;
    };
    // La guarda de dry-run de la sesión es lo que hace que
    // write_seccfg solo valide y anote el plan.
    legacy.set_dry_run(dry_run);
    let mut emit = |line: String| send_line(tx, &line);
    let mut out = SeccfgOut::new(&mut emit, ChainLang::English);
    if dry_run {
        out.say(SeccfgMsg::DryRunEnabled);
    }
    let format = match detect_seccfg(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        request.explicit_address,
        true,
    ) {
        SeccfgDetect::Found(format) => format,
        _ => {
            out.finish_session(legacy);
            return;
        }
    };
    // Copia de seguridad ANTES de escribir (solo en vivo: en
    // dry-run no se escribe nada, ni en el equipo ni en disco;
    // el plan dice que la escritura en vivo tomaría la copia
    // primero). Si la copia falla en vivo, la escritura se
    // cancela: sin copia no se escribe nada.
    if dry_run {
        out.say(SeccfgMsg::DryRunNoBackup);
    } else if !request.skip_backup {
        match backup_current_seccfg(
            &mut out,
            legacy,
            chain.gpt.as_ref(),
            chain.pmt.as_ref(),
            request.explicit_address,
            format,
        ) {
            Some(backup) => emit_seccfg_backup_saved(tx, &mut out, backup),
            None => {
                out.say(SeccfgMsg::WriteAbortedBackupFailed);
                out.finish_session(legacy);
                return;
            }
        }
    } else {
        out.say(SeccfgMsg::WriteWithoutBackupWarning);
    }
    write_seccfg_op(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        request.explicit_address,
        format,
        request.desired,
        request.critical,
        dry_run,
    );
    out.finish_session(legacy);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mtk::da::seccfg_v3::SecCfgFormat;

    /// El evento SeccfgBackup tiene que salir ANTES que la
    /// línea de confirmación: GuiApp actualiza
    /// MtkState::seccfg_backup al verlo, y la GUI lo lee para
    /// la restauración. La línea de registro del evento es la
    /// del centinela de antes.
    #[test]
    fn backup_saved_emits_event_before_confirmation() {
        let (tx, rx) = std::sync::mpsc::channel::<JobEvent>();
        let mut emit = |line: String| {
            let _ = tx.send(JobEvent::Log(line));
        };
        let mut out = SeccfgOut::new(&mut emit, ChainLang::English);
        let backup = SeccfgBackup {
            path: "seccfg-20261125.bin".to_string(),
            sha256: "aa".to_string(),
            format: SecCfgFormat::V4,
            lock: "default (locked)".to_string(),
            address: 0x1000,
        };
        emit_seccfg_backup_saved(&tx, &mut out, backup);
        let first = rx.recv().expect("backup event");
        let second = rx.recv().expect("confirmation line");
        let JobEvent::SeccfgBackup(record) = first else {
            panic!("first event is not SeccfgBackup: {first:?}");
        };
        assert_eq!(record.path, "seccfg-20261125.bin");
        assert_eq!(record.sha256, "aa");
        assert_eq!(record.format, "SecCfg V4");
        assert_eq!(record.lock, "default (locked)");
        assert_eq!(record.address, 0x1000);
        assert_eq!(
            JobEvent::SeccfgBackup(record).log_line().as_deref(),
            Some("SECCFG-BACKUP: seccfg-20261125.bin | sha256=aa | SecCfg V4 | lock=default (locked) | at=0x1000")
        );
        let JobEvent::Log(second) = second else {
            panic!("second event is not a log line: {second:?}");
        };
        assert!(
            second.starts_with("Seccfg backup saved:"),
            "second line: {second}"
        );
    }
}
