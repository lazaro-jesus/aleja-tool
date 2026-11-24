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

use std::path::Path;
use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::gpt::{resolve_partition, GptTable};
use crate::core::pmt::PmtTable;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobOutput};
use crate::gui::pickers;
use crate::mtk::da::{
    default_backup_dir, detect_seccfg_format, load_seccfg_backup, read_seccfg, read_seccfg_v3,
    restore_seccfg, restore_seccfg_v3, save_seccfg_backup, seccfg_backup_filename, sha256_hex,
    timestamp_now, write_seccfg, write_seccfg_v3, DaSession, SecCfgFormat, SeccfgBackupMeta,
    SeccfgLockState,
};
use crate::core::partition_names::SECCFG_PARTITION_NAME;

use super::panels_adb::{send_block, send_line};
use super::panels_devices::{
    selected_device_in_modes, selected_device_line, show_output,
};
use crate::core::parse::parse_u64;
use super::panels_mtk::{
    resolve_mtk_brom_session, run_da_chain, MtkSeccfgRequest, MtkSeccfgRestoreRequest, MtkState,
    SeccfgBackupRecord, SeccfgCurrentInfo,
};

/// Centinela del job al log: copia de seccfg guardada en
/// disco. Formato:
/// `SECCFG-BACKUP: <ruta> | sha256=<hex> | <formato> |
/// lock=<estado> | at=0x<dirección>`.
/// Lo parsea note_seccfg_line (llamada desde
/// GuiApp::log_job_line) para guardar la copia en
/// MtkState::seccfg_backup: es lo que habilita el botón
/// Write sin anulación. La ruta no puede contener '|'.
pub(crate) const SECCFG_BACKUP_SENTINEL: &str = "SECCFG-BACKUP:";
/// Centinela del job al log: estado actual leído del seccfg.
/// Formato:
/// `SECCFG-CURRENT: <formato> | lock=<estado> |
/// algo=<algoritmo> | at=0x<dirección>`.
/// Lo parsea note_seccfg_line para MtkState::seccfg_current:
/// la ventana de confirmación muestra el estado actual junto
/// al objetivo, en vez de solo el objetivo.
pub(crate) const SECCFG_CURRENT_SENTINEL: &str = "SECCFG-CURRENT:";

/// Registra una línea de un job de seccfg: si es un
/// centinela, actualiza el estado del panel (copia guardada o
/// estado actual leído). La llama GuiApp al recibir la línea
/// por el canal, antes de cualquier truncado: el centinela no
/// se puede perder por recorte del registro ni de la salida
/// del panel, y no hace falta reescanear el log en cada frame.
/// Las líneas que no son centinelas se ignoran.
pub(crate) fn note_seccfg_line(state: &mut MtkState, line: &str) {
    if let Some(rest) = line.strip_prefix(SECCFG_BACKUP_SENTINEL) {
        let parts: Vec<&str> = rest.split('|').collect();
        if parts.len() < 5 {
            return;
        }
        let Some(sha256) = parts[1].trim().strip_prefix("sha256=") else {
            return;
        };
        let Some(lock) = parts[3].trim().strip_prefix("lock=") else {
            return;
        };
        let Some(address) = parts[4]
            .trim()
            .strip_prefix("at=0x")
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        else {
            return;
        };
        state.seccfg_backup = Some(SeccfgBackupRecord {
            path: parts[0].trim().to_string(),
            sha256: sha256.to_string(),
            format: parts[2].trim().to_string(),
            lock: lock.to_string(),
            address,
        });
    } else if let Some(rest) = line.strip_prefix(SECCFG_CURRENT_SENTINEL) {
        let parts: Vec<&str> = rest.split('|').collect();
        if parts.len() < 4 {
            return;
        }
        let Some(lock) = parts[1].trim().strip_prefix("lock=") else {
            return;
        };
        let Some(algo) = parts[2].trim().strip_prefix("algo=") else {
            return;
        };
        let Some(address) = parts[3]
            .trim()
            .strip_prefix("at=0x")
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        else {
            return;
        };
        state.seccfg_current = Some(SeccfgCurrentInfo {
            format: parts[0].trim().to_string(),
            lock: lock.to_string(),
            algo: algo.to_string(),
            address,
        });
    }
}

/// Dirección del seccfg para el backup y el centinela de
/// estado actual: explícita si se dio, si no por GPT y si no
/// por PMT. None si no se puede localizar.
fn seccfg_address(
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    explicit_address: Option<u64>,
) -> Option<u64> {
    if let Some(address) = explicit_address {
        return Some(address);
    }
    if let Some(table) = gpt {
        if let Ok((offset, _size)) = resolve_partition(SECCFG_PARTITION_NAME, table) {
            return Some(offset);
        }
    }
    if let Some(table) = pmt {
        if let Some(partition) = table.find(SECCFG_PARTITION_NAME) {
            return Some(partition.offset_bytes);
        }
    }
    None
}

/// Toma una copia de seguridad del seccfg actual en disco
/// (directorio `seccfg-backups` bajo %LOCALAPPDATA%\ALEJA
/// Tool) y manda al log la ruta + SHA-256 (centinela
/// SECCFG-BACKUP, que habilita el botón Write). Devuelve el
/// registro de la copia, o None (tras mandar el motivo) si
/// algo falló: quien llama NO escribe nada sin copia. La
/// lectura verifica el hash antes de guardar (con el motor
/// SEJ si es HW); los bytes guardados son los leídos, tal
/// cual, sin recalcular nada.
fn backup_current_seccfg(
    tx: &Sender<String>,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    explicit_address: Option<u64>,
    format: SecCfgFormat,
) -> Option<SeccfgBackupRecord> {
    let Some(address) = seccfg_address(gpt, pmt, explicit_address) else {
        send_line(tx, "Cannot back up seccfg: no GPT/PMT entry and no explicit address.");
        return None;
    };
    // Leer y verificar el seccfg actual (mismo camino que la
    // lectura del panel): si no verifica, no hay copia.
    let (raw, algo, lock) = match format {
        SecCfgFormat::V3 => match read_seccfg_v3(session, gpt, explicit_address) {
            Ok(current) => (
                current.raw,
                current.algo.display().to_string(),
                current.attr.display().to_string(),
            ),
            Err(error) => {
                send_line(tx, &format!("Cannot back up seccfg V3: {error}"));
                return None;
            }
        },
        SecCfgFormat::V4 => match read_seccfg(session, gpt, explicit_address) {
            Ok(current) => (
                current.raw,
                current.algo.display().to_string(),
                current.lock.display().to_string(),
            ),
            Err(error) => {
                send_line(tx, &format!("Cannot back up seccfg: {error}"));
                return None;
            }
        },
        SecCfgFormat::Unknown => {
            send_line(tx, "Cannot back up seccfg: unknown format.");
            return None;
        }
    };
    let timestamp = match timestamp_now() {
        Ok(timestamp) => timestamp,
        Err(error) => {
            send_line(tx, &format!("Cannot back up seccfg: {error}"));
            return None;
        }
    };
    let dir = match default_backup_dir("seccfg-backups") {
        Ok(dir) => dir,
        Err(error) => {
            send_line(tx, &format!("Cannot back up seccfg: {error}"));
            return None;
        }
    };
    let path = dir.join(seccfg_backup_filename(format, &timestamp));
    let meta = SeccfgBackupMeta {
        algo: algo.clone(),
        lock: lock.clone(),
        hw_code: session.hw_code,
    };
    match save_seccfg_backup(&path, format, address, &raw, &meta) {
        Ok(path) => {
            let sha256 = sha256_hex(&raw);
            let record = SeccfgBackupRecord {
                path: path.display().to_string(),
                sha256: sha256.clone(),
                format: format.display().to_string(),
                lock,
                address,
            };
            send_line(
                tx,
                &format!(
                    "{SECCFG_BACKUP_SENTINEL} {} | sha256={} | {} | lock={} | at=0x{:x}",
                    record.path, sha256, record.format, record.lock, address
                ),
            );
            send_line(
                tx,
                &format!("Seccfg backup saved: {} (SHA-256 {})", record.path, sha256),
            );
            Some(record)
        }
        Err(error) => {
            send_line(tx, &format!("Cannot back up seccfg: {error}"));
            None
        }
    }
}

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
        ui.colored_label(egui::Color32::LIGHT_RED, app.mtk_state.seccfg_error.clone());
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
                egui::Color32::YELLOW,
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
    show_output(ui, &app.mtk_state.seccfg_read_output, app.is_busy());
    show_output(ui, &app.mtk_state.seccfg_backup_output, app.is_busy());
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
    // que el fichero es un backup válido. El equipo se vuelve
    // a elegir al confirmar, como en la escritura.
    let _ = device;
    app.mtk_state.seccfg_restore_pending = Some(MtkSeccfgRestoreRequest {
        da_path: request.da_path,
        preloader_path: request.preloader_path,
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
        return;
    };
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm seccfg write")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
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
                        egui::Color32::YELLOW,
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
                    egui::Color32::LIGHT_RED,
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
        });
    if confirmed || cancelled || !window_open {
        app.mtk_state.confirm_seccfg_write = false;
    }
    if confirmed {
        let device =
            selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
        launch_seccfg_write_job(app, device, request);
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
        return;
    };
    let mut window_open = true;
    let mut confirmed = false;
    let mut cancelled = false;
    egui::Window::new("Confirm seccfg restore")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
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
                        egui::Color32::YELLOW,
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
        });
    if confirmed || cancelled || !window_open {
        app.mtk_state.confirm_seccfg_restore = false;
    }
    if confirmed {
        let device =
            selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
        launch_seccfg_restore_job(app, device, request);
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

/// Trabajo del job de lectura de seccfg (hilo de trabajo,
/// nunca UI): cadena DA, detección de formato y lectura con
/// verificación. Solo lectura: no escribe nada en el equipo.
fn seccfg_read_job(tx: &Sender<String>, selected: Option<UsbDevice>, request: MtkSeccfgRequest) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", "")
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
                Ok(seccfg) => {
                    send_block(tx, &seccfg.display());
                    if let Some(address) = seccfg_address(
                        chain.gpt.as_ref(),
                        chain.pmt.as_ref(),
                        request.explicit_address,
                    ) {
                        send_line(
                            tx,
                            &format!(
                                "{SECCFG_CURRENT_SENTINEL} {} | lock={} | algo={} | at=0x{:x}",
                                SecCfgFormat::V3.display(),
                                seccfg.attr.display(),
                                seccfg.algo.display(),
                                address
                            ),
                        );
                    }
                }
                Err(error) => send_line(tx, &format!("Could not read seccfg V3: {error}")),
            }
        }
        Some(SecCfgFormat::V4) => {
            match read_seccfg(
                &mut chain.session,
                chain.gpt.as_ref(),
                request.explicit_address,
            ) {
                Ok(seccfg) => {
                    send_block(tx, &seccfg.display());
                    if let Some(address) = seccfg_address(
                        chain.gpt.as_ref(),
                        chain.pmt.as_ref(),
                        request.explicit_address,
                    ) {
                        send_line(
                            tx,
                            &format!(
                                "{SECCFG_CURRENT_SENTINEL} {} | lock={} | algo={} | at=0x{:x}",
                                SecCfgFormat::V4.display(),
                                seccfg.lock.display(),
                                seccfg.algo.display(),
                                address
                            ),
                        );
                    }
                }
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

/// Trabajo del job de copia de seccfg (hilo de trabajo, nunca
/// UI): cadena DA, detección de formato y copia a disco. Solo
/// lectura del equipo + escritura en disco: no escribe nada
/// en el equipo.
fn seccfg_backup_job(tx: &Sender<String>, selected: Option<UsbDevice>, request: MtkSeccfgRequest) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", "")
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
        Some(format) => {
            backup_current_seccfg(
                tx,
                &mut chain.session,
                chain.gpt.as_ref(),
                chain.pmt.as_ref(),
                request.explicit_address,
                format,
            );
        }
        None => send_line(tx, "Seccfg backup aborted: format not detected."),
    }
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
}

/// Trabajo del job de restauración de seccfg (hilo de trabajo,
/// nunca UI): cadena DA y restauración del backup con
/// restore_seccfg / restore_seccfg_v3, que verifican el backup
/// con la sesión (hash HW incluido), no hacen nada si el
/// equipo ya está en ese estado, y en dry-run solo validan y
/// anotan el plan.
fn seccfg_restore_job(
    tx: &Sender<String>,
    selected: Option<UsbDevice>,
    request: MtkSeccfgRestoreRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", "")
    else {
        return;
    };
    chain.session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is written to the device.");
    }
    match request.format {
        SecCfgFormat::V3 => {
            match restore_seccfg_v3(
                &mut chain.session,
                chain.gpt.as_ref(),
                request.explicit_address,
                &request.backup_bytes,
            ) {
                Ok(report) => {
                    send_line(tx, &report.display());
                    if dry_run {
                        send_line(tx, "Dry-run plan:");
                        send_block(tx, &chain.session.dry_run_plan());
                    }
                }
                Err(error) => {
                    send_line(tx, &format!("Could not restore seccfg V3: {error}"));
                }
            }
        }
        SecCfgFormat::V4 => {
            match restore_seccfg(
                &mut chain.session,
                chain.gpt.as_ref(),
                request.explicit_address,
                &request.backup_bytes,
            ) {
                Ok(report) => {
                    send_line(tx, &report.display());
                    if dry_run {
                        send_line(tx, "Dry-run plan:");
                        send_block(tx, &chain.session.dry_run_plan());
                    }
                }
                Err(error) => send_line(tx, &format!("Could not restore seccfg: {error}")),
            }
        }
        SecCfgFormat::Unknown => {
            send_line(tx, "Cannot restore seccfg: unknown backup format.");
        }
    }
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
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
    tx: &Sender<String>,
    selected: Option<UsbDevice>,
    request: MtkSeccfgRequest,
    dry_run: bool,
) {
    let Some(session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    let Some(mut chain) = run_da_chain(tx, session, &request.da_path, &request.preloader_path, "", "", "")
    else {
        return;
    };
    // La guarda de dry-run de la sesión es lo que hace que
    // write_seccfg solo valide y anote el plan.
    chain.session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is written to the device.");
    }
    let Some(format) = detect_seccfg(
        tx,
        &mut chain.session,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        request.explicit_address,
    ) else {
        match chain.session.finish() {
            Ok(()) => send_line(tx, "DA finished"),
            Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
        }
        return;
    };
    // Copia de seguridad ANTES de escribir (solo en vivo: en
    // dry-run no se escribe nada, ni en el equipo ni en disco;
    // el plan dice que la escritura en vivo tomaría la copia
    // primero). Si la copia falla en vivo, la escritura se
    // cancela: sin copia no se escribe nada.
    if dry_run {
        send_line(
            tx,
            "Dry-run: no backup is taken (dry-run writes nothing); the live write takes a fresh backup first.",
        );
    } else if !request.skip_backup {
        let backed_up = backup_current_seccfg(
            tx,
            &mut chain.session,
            chain.gpt.as_ref(),
            chain.pmt.as_ref(),
            request.explicit_address,
            format,
        )
        .is_some();
        if !backed_up {
            send_line(
                tx,
                "Seccfg write aborted: the backup failed (see above). Nothing was written.",
            );
            match chain.session.finish() {
                Ok(()) => send_line(tx, "DA finished"),
                Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
            }
            return;
        }
    } else {
        send_line(
            tx,
            "WARNING: writing seccfg WITHOUT a backup (operator override).",
        );
    }
    match format {
        SecCfgFormat::V3 => {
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
        SecCfgFormat::V4 => {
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
        SecCfgFormat::Unknown => {
            send_line(tx, "Seccfg write aborted: unknown format.");
        }
    }
    match chain.session.finish() {
        Ok(()) => send_line(tx, "DA finished"),
        Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
    }
}
