// Paneles Spreadtrum de la GUI (egui): versión, subida de
// FDL1/FDL2, lista de particiones, leer flash, borrar y
// escribir flash.
//
// Espejo de menu.rs (spd_version, spd_partitions, spd_erase):
// llaman a las MISMAS APIs de spreadtrum/ (SpdSession),
// pero todo el trabajo USB que bloquea va por
// GuiApp::spawn_job, nunca en el hilo de UI. Los resultados
// del job llegan al log de GuiApp por el canal; cada panel
// muestra la salida propia del panel (ver show_output): el
// truncado del registro global no puede desplazarla.
//
// Fases: una conexión recién hecha está en BootRom y solo sabe
// pedir la versión. Leer flash, borrar y listar particiones
// necesitan FDL1 o FDL2 corriendo, así que el panel trae la
// subida por pasos (primero FDL1, luego FDL2, cada una en su
// job): al ejecutar FDL1 el equipo se re-enumera y sigue en
// FDL1, y al ejecutar FDL2 sigue en FDL2, así que los jobs
// siguientes reconectan y encuentran la fase que toca
// (SpdSession::connect la detecta por el checksum). Las
// direcciones de carga dependen del chipset (ver el panel de
// FDL) y un FDL o una dirección equivocados pueden dejar el
// equipo inservible. JobEvent::Done lo manda solo spawn_job al salir
// del hilo (DoneGuard en app.rs): los jobs no lo mandan.

use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::usb_monitor::{find_device_info, DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobEvent, JobOutput};
use super::logos::Brand;
use super::theme::{error_text_color, ok_text_color, warning_text_color};
use crate::gui::pickers;
use crate::spreadtrum::{SpdSession, SpdStage};

use super::panels_adb::send_line;
use super::panels_devices::{
    selected_device_in_mode, selected_device_line, show_output,
};
use crate::core::parse::parse_u32;

/// Lectura máxima de flash en un solo job (read_flash lee en
/// trozos de 1 KiB y el resultado entero queda en RAM).
const MAX_SPD_READ_BYTES: u64 = 64 * 1024 * 1024;

/// Estado propio de los paneles Spreadtrum. Vive en
/// GuiApp::spd_state.
pub struct SpdState {
    /// Ruta del FDL1 (del .pac del equipo).
    pub fdl1_path: String,
    /// Dirección de carga del FDL1 (hex 0x... o decimal).
    pub fdl1_address: String,
    /// Ruta del FDL2 (del .pac del equipo).
    pub fdl2_path: String,
    /// Dirección de carga del FDL2 (hex 0x... o decimal).
    pub fdl2_address: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub fdl_output: Vec<String>,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub version_output: Vec<String>,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub partitions_output: Vec<String>,
    /// Dirección base (o ID de partición) a leer.
    pub read_address: String,
    /// Desplazamiento dentro de la zona a leer.
    pub read_offset: String,
    /// Número de bytes a leer.
    pub read_length: String,
    /// Fichero donde guardar la zona leída.
    pub read_out_path: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub read_output: Vec<String>,
    /// Error de validación del formulario de lectura.
    pub read_error: String,
    /// Dirección a borrar (hex 0x... o decimal).
    pub erase_address: String,
    /// Tamaño a borrar en bytes (hex 0x... o decimal).
    pub erase_size: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub erase_output: Vec<String>,
    /// Error de validación del formulario de borrado.
    pub erase_error: String,
    /// True mientras la ventana de confirmación de borrado está
    /// abierta.
    pub confirm_erase: bool,
    /// Petición de borrar ya validada, esperando confirmación.
    pub erase_pending: Option<SpdEraseRequest>,
    /// Fichero con los datos a escribir.
    pub write_path: String,
    /// Dirección donde escribir (hex 0x... o decimal).
    pub write_address: String,
    /// True si el FDL es de feature phone (SC6531E): ignorar
    /// el error 0xA4 tras END_DATA (ver SpdSession::
    /// set_ignore_flash_cfg_error).
    pub write_feature_phone: bool,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub write_output: Vec<String>,
    /// Error de validación del formulario de escritura.
    pub write_error: String,
    /// True mientras la ventana de confirmación de escritura está
    /// abierta.
    pub confirm_write: bool,
    /// Petición de escribir ya validada, esperando confirmación.
    pub write_pending: Option<SpdWriteRequest>,
}

impl Default for SpdState {
    fn default() -> Self {
        Self {
            fdl1_path: String::new(),
            fdl1_address: String::new(),
            fdl2_path: String::new(),
            fdl2_address: String::new(),
            fdl_output: Vec::new(),
            version_output: Vec::new(),
            partitions_output: Vec::new(),
            read_address: String::new(),
            read_offset: "0".to_string(),
            read_length: "4096".to_string(),
            read_out_path: String::new(),
            read_output: Vec::new(),
            read_error: String::new(),
            erase_address: String::new(),
            erase_size: String::new(),
            erase_output: Vec::new(),
            erase_error: String::new(),
            confirm_erase: false,
            erase_pending: None,
            write_path: String::new(),
            write_address: String::new(),
            write_feature_phone: false,
            write_output: Vec::new(),
            write_error: String::new(),
            confirm_write: false,
            write_pending: None,
        }
    }
}

/// Una petición de escribir ya validada en el hilo de UI.
#[derive(Debug, Clone)]
pub struct SpdWriteRequest {
    /// Fichero con los datos a escribir.
    pub path: String,
    /// Dirección donde escribir.
    pub address: u32,
    /// Tamaño de los datos en bytes.
    pub size: u64,
    /// True si el FDL es de feature phone (SC6531E): ignorar
    /// el error 0xA4 tras END_DATA.
    pub feature_phone: bool,
}

/// Una petición de borrar ya validada en el hilo de UI.
#[derive(Debug, Clone, Copy)]
pub struct SpdEraseRequest {
    /// Dirección a borrar.
    pub address: u32,
    /// Tamaño a borrar en bytes.
    pub size: u32,
}

/// Conecta con el equipo Spreadtrum (hilo de trabajo, nunca
/// UI) y anota versión y fase. Devuelve None (tras mandar el
/// error al log) si el equipo se desconectó o no conecta.
fn connect_spd(tx: &Sender<JobEvent>, device: &UsbDevice) -> Option<SpdSession> {
    let Some(info) = find_device_info(device.id) else {
        send_line(tx, "The device disconnected.");
        return None;
    };
    match SpdSession::connect(&info) {
        Ok(session) => {
            let version = session.version().unwrap_or("unknown");
            send_line(tx, &format!("Spreadtrum version: {version}"));
            send_line(tx, &format!("Stage: {:?}", session.stage()));
            Some(session)
        }
        Err(error) => {
            send_line(tx, &format!("Could not connect to Spreadtrum: {error}"));
            None
        }
    }
}

/// Exige FDL1 o FDL2 corriendo para una operación de flash:
/// en BootRom el equipo no sabe leer, borrar ni listar
/// particiones. Devuelve false (tras mandar el aviso al log)
/// si hay que subir los FDL primero.
fn require_fdl(tx: &Sender<JobEvent>, session: &SpdSession) -> bool {
    if session.stage() == SpdStage::BootRom {
        send_line(
            tx,
            "This needs FDL1 or FDL2 running: upload FDL1, then FDL2, first (Spreadtrum: FDL panel).",
        );
        return false;
    }
    true
}

/// Spreadtrum: conecta y pide la versión del BootROM/FDL,
/// como menu.rs::spd_version.
pub fn show_spd_version(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Unisoc, "Spreadtrum: version");
    ui.label(selected_device_line(app));
    ui.label("Connects and asks the BootROM/FDL version. Connect the device while it is off: the BootROM only answers for ~20 s after plug-in.");
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Get version"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::Spreadtrum) {
            Ok(device) => {
                app.spawn_job("Spreadtrum version", JobOutput::SpdVersion, move |tx| {
                    let _ = connect_spd(&tx, &device);
                });
            }
            Err(message) => app.log_line(message),
        }
    }
    show_output(ui, &app.spd_state.version_output, app.is_busy());
}

/// Spreadtrum: sube FDL1 y FDL2 (del .pac del equipo), cada
/// uno en su job. Las direcciones de carga dependen del
/// chipset; un FDL o una dirección equivocados pueden dejar
/// el equipo inservible.
pub fn show_spd_fdl(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Unisoc, "Spreadtrum: upload FDL1 / FDL2");
    ui.label(selected_device_line(app));
    ui.colored_label(
        warning_text_color(ui.visuals().dark_mode),
        "Load addresses depend on the chipset (spreadtrum/mod.rs header): T310 FDL1 0x5500, FDL2 0x9efffe00; UMS9230 (T606/T615) FDL1 0x65000800, FDL2 0x9efffe00; UMS9117 (T107/T117) FDL1 0x6200, FDL2 0x80100000; SC6531E FDL1 0x40004000, FDL2 0x14000000. A wrong FDL or address can brick the device.",
    );
    ui.label("Upload FDL1 first: after it runs, the device re-enumerates and stays in FDL1. Then upload FDL2.");
    ui.label("FDL1 file:");
    pickers::open_file_field(
        ui,
        &mut app.spd_state.fdl1_path,
        pickers::BIN_FILTERS,
        None,
    );
    ui.label("FDL1 load address (hex 0x... or decimal):");
    ui.text_edit_singleline(&mut app.spd_state.fdl1_address);
    ui.label("FDL2 file:");
    pickers::open_file_field(
        ui,
        &mut app.spd_state.fdl2_path,
        pickers::BIN_FILTERS,
        None,
    );
    ui.label("FDL2 load address (hex 0x... or decimal):");
    ui.text_edit_singleline(&mut app.spd_state.fdl2_address);
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Upload FDL1"))
            .clicked()
        {
            upload_fdl_clicked(app, true);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Upload FDL2"))
            .clicked()
        {
            upload_fdl_clicked(app, false);
        }
    });
    show_output(ui, &app.spd_state.fdl_output, app.is_busy());
}

/// Valida en el hilo de UI la subida de FDL1 o FDL2 y lanza
/// su job. `first` true sube FDL1, false FDL2.
fn upload_fdl_clicked(app: &mut GuiApp, first: bool) {
    let device = match selected_device_in_mode(app, DeviceMode::Spreadtrum) {
        Ok(device) => device,
        Err(message) => {
            app.log_line(message);
            return;
        }
    };
    let (path, address_text) = if first {
        (
            app.spd_state.fdl1_path.trim().to_string(),
            app.spd_state.fdl1_address.trim().to_string(),
        )
    } else {
        (
            app.spd_state.fdl2_path.trim().to_string(),
            app.spd_state.fdl2_address.trim().to_string(),
        )
    };
    if path.is_empty() {
        app.log_line(if first {
            "FDL1 file is empty.".to_string()
        } else {
            "FDL2 file is empty.".to_string()
        });
        return;
    }
    let address = match parse_u32(&address_text) {
        Some(address) => address,
        None => {
            app.log_line(format!("Load address is not a number: {address_text}"));
            return;
        }
    };
    let label = if first {
        "Spreadtrum upload FDL1"
    } else {
        "Spreadtrum upload FDL2"
    };
    app.spawn_job(label, JobOutput::SpdFdl, move |tx| {
        upload_fdl_job(&tx, device, path, address, first);
    });
}

/// Trabajo del job de subida de FDL (hilo de trabajo, nunca
/// UI). Tras FDL1 el equipo se re-enumera y la sesión vuelve
/// en FDL1; tras FDL2 no hay que reconectar.
fn upload_fdl_job(tx: &Sender<JobEvent>, device: UsbDevice, path: String, address: u32, first: bool) {
    let data = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            send_line(tx, &format!("Could not read {path}: {error}"));
            return;
        }
    };
    let Some(mut session) = connect_spd(tx, &device) else {
        return;
    };
    let result = if first {
        session.upload_fdl1(&data, address)
    } else {
        session.upload_fdl2(&data, address)
    };
    match result {
        Ok(()) => {
            let version = session.version().unwrap_or("unknown");
            send_line(
                tx,
                &format!(
                    "{} uploaded OK ({} bytes at 0x{address:08x}). Stage now: {:?}, version: {version}.",
                    if first { "FDL1" } else { "FDL2" },
                    data.len(),
                    session.stage()
                ),
            );
        }
        Err(error) => send_line(
            tx,
            &format!(
                "{} upload failed: {error}",
                if first { "FDL1" } else { "FDL2" }
            ),
        ),
    }
}

/// Spreadtrum: lista las particiones del FDL, como
/// menu.rs::spd_partitions. Solo lectura. Necesita FDL1 o
/// FDL2 corriendo (en la práctica, FDL2). El tamaño a veces
/// viene en sectores de 4 KiB según el FDL: contrasta con la
/// GPT del equipo.
pub fn show_spd_partitions(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Unisoc, "Spreadtrum: list partitions");
    ui.label(selected_device_line(app));
    ui.label("Lists the partition table announced by FDL2. Needs FDL running (upload FDL1, then FDL2, first).");
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("List partitions"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::Spreadtrum) {
            Ok(device) => {
                app.spawn_job(
                    "Spreadtrum partitions",
                    JobOutput::SpdPartitions,
                    move |tx| {
                        let Some(mut session) = connect_spd(&tx, &device) else {
                            return;
                        };
                        if !require_fdl(&tx, &session) {
                            return;
                        }
                        match session.partition_list() {
                            Ok(partitions) => {
                                send_line(
                                    &tx,
                                    &format!("Spreadtrum partitions ({}):", partitions.len()),
                                );
                                for part in &partitions {
                                    send_line(
                                        &tx,
                                        &format!("  {} ({} bytes)", part.name, part.size),
                                    );
                                }
                            }
                            Err(error) => {
                                send_line(&tx, &format!("Could not list partitions: {error}"))
                            }
                        }
                    },
                );
            }
            Err(message) => app.log_line(message),
        }
    }
    show_output(ui, &app.spd_state.partitions_output, app.is_busy());
}

/// Spreadtrum: lee flash por dirección y la guarda en un
/// fichero, como SpdSession::read_flash. Necesita FDL1 o FDL2
/// corriendo. La dirección es la base o el ID de partición
/// (p. ej. 0x80000003 para leer flash en crudo en feature
/// phones, o el ID de la partición en smartphones).
pub fn show_spd_read(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Unisoc, "Spreadtrum: read flash");
    ui.label(selected_device_line(app));
    ui.label("Reads a flash area by address and saves it to a file. Needs FDL running (upload FDL1, then FDL2, first).");
    ui.label("Address (hex 0x... or decimal; partition ID or flash base):");
    ui.text_edit_singleline(&mut app.spd_state.read_address);
    ui.label("Offset inside the area (hex 0x... or decimal):");
    ui.text_edit_singleline(&mut app.spd_state.read_offset);
    ui.label("Length in bytes (hex 0x... or decimal, max 64 MiB):");
    ui.text_edit_singleline(&mut app.spd_state.read_length);
    ui.label("Save to file:");
    pickers::save_file_field(
        ui,
        &mut app.spd_state.read_out_path,
        pickers::BIN_FILTERS,
        None,
    );
    if !app.spd_state.read_error.is_empty() {
        ui.colored_label(error_text_color(ui.visuals().dark_mode), app.spd_state.read_error.clone());
    }
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Read flash"))
        .clicked()
    {
        app.spd_state.read_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::Spreadtrum) {
            Ok(device) => device,
            Err(message) => {
                app.spd_state.read_error = message;
                return;
            }
        };
        let address = match parse_u32(app.spd_state.read_address.trim()) {
            Some(address) => address,
            None => {
                app.spd_state.read_error = format!(
                    "Address is not a number: {}",
                    app.spd_state.read_address.trim()
                );
                return;
            }
        };
        let offset = match parse_u32(app.spd_state.read_offset.trim()) {
            Some(offset) => offset,
            None => {
                app.spd_state.read_error = format!(
                    "Offset is not a number: {}",
                    app.spd_state.read_offset.trim()
                );
                return;
            }
        };
        let length = match parse_u32(app.spd_state.read_length.trim()) {
            Some(length) => length,
            None => {
                app.spd_state.read_error = format!(
                    "Length is not a number: {}",
                    app.spd_state.read_length.trim()
                );
                return;
            }
        };
        if length == 0 || u64::from(length) > MAX_SPD_READ_BYTES {
            app.spd_state.read_error =
                format!("Length must be between 1 and {MAX_SPD_READ_BYTES} bytes.");
            return;
        }
        let out_path = app.spd_state.read_out_path.trim().to_string();
        if out_path.is_empty() {
            app.spd_state.read_error = "Output file is empty.".to_string();
            return;
        }
        app.spawn_job("Spreadtrum read flash", JobOutput::SpdRead, move |tx| {
            let Some(mut session) = connect_spd(&tx, &device) else {
                return;
            };
            if !require_fdl(&tx, &session) {
                return;
            }
            match session.read_flash(address, offset, length as usize) {
                Ok(bytes) => {
                    let preview: String = bytes
                        .iter()
                        .take(16)
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<Vec<String>>()
                        .join(" ");
                    match std::fs::write(&out_path, &bytes) {
                        Ok(()) => send_line(
                            &tx,
                            &format!(
                                "Read {} bytes from 0x{address:08x}+0x{offset:x} and saved to {out_path} (first bytes: {preview}).",
                                bytes.len()
                            ),
                        ),
                        Err(error) => {
                            send_line(&tx, &format!("Could not save {out_path}: {error}"))
                        }
                    }
                }
                Err(error) => send_line(&tx, &format!("Read flash failed: {error}")),
            }
        });
    }
    show_output(ui, &app.spd_state.read_output, app.is_busy());
}

/// Spreadtrum: borra una zona de flash por dirección y tamaño,
/// como menu.rs::spd_erase. Pide confirmación; con dry-run
/// solo valida y anota el plan. No borra por nombre. Antes de
/// borrar valida el rango contra la tabla de particiones (rechaza
/// el bootloader splloader/uboot y los rangos fuera de tabla) y
/// guarda un backup de la zona (spd_erase_0x{address:08x}_{size}
/// .bak); si el backup falla, no se borra nada. Tras borrar relee
/// la zona y exige que esté a cero.
pub fn show_spd_erase(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Unisoc, "Spreadtrum: erase flash");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the erase is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: erasing writes to the device for real. Confirmation is required. The range is checked against the partition table (never erase the bootloader: splloader/uboot) and a backup is saved first.",
        );
    }
    ui.label("Address (hex 0x... or decimal):");
    ui.text_edit_singleline(&mut app.spd_state.erase_address);
    ui.label("Size in bytes (hex 0x... or decimal):");
    ui.text_edit_singleline(&mut app.spd_state.erase_size);
    if !app.spd_state.erase_error.is_empty() {
        ui.colored_label(error_text_color(ui.visuals().dark_mode), app.spd_state.erase_error.clone());
    }
    let busy = app.is_busy();
    if ui.add_enabled(!busy, egui::Button::new("Erase")).clicked() {
        app.spd_state.erase_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::Spreadtrum) {
            Ok(device) => device,
            Err(message) => {
                app.spd_state.erase_error = message;
                return;
            }
        };
        let address = match parse_u32(app.spd_state.erase_address.trim()) {
            Some(address) => address,
            None => {
                app.spd_state.erase_error = format!(
                    "Address is not a number: {}",
                    app.spd_state.erase_address.trim()
                );
                return;
            }
        };
        let size = match parse_u32(app.spd_state.erase_size.trim()) {
            Some(size) => size,
            None => {
                app.spd_state.erase_error =
                    format!("Size is not a number: {}", app.spd_state.erase_size.trim());
                return;
            }
        };
        if size == 0 {
            app.spd_state.erase_error = "Size must not be zero.".to_string();
            return;
        }
        let request = SpdEraseRequest { address, size };
        if app.dry_run {
            launch_erase_job(app, device, request);
        } else {
            app.pin_confirm_device(Some(&device));
            app.spd_state.erase_pending = Some(request);
            app.spd_state.confirm_erase = true;
        }
    }
    show_erase_confirm_window(app, ui);
    show_output(ui, &app.spd_state.erase_output, app.is_busy());
}

/// Ventana de confirmación del borrado real. La decisión se
/// recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_erase_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.spd_state.confirm_erase {
        return;
    }
    let Some(request) = app.spd_state.erase_pending else {
        app.spd_state.confirm_erase = false;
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
    let response = egui::Modal::new(egui::Id::unique("confirm-spd-erase")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Spreadtrum erase");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This erases a flash area on the device for real. The range is checked against the partition table first (never erase the bootloader: splloader/uboot) and a backup is saved before erasing.",
            );
            ui.label(format!("Address: 0x{:08x}", request.address));
            ui.label(format!("Size: {} bytes", request.size));
            ui.label(format!(
                "Backup: {}",
                SpdSession::erase_backup_path(request.address, request.size).display()
            ));
            ui.horizontal(|ui| {
                if ui.button("Erase for real").clicked() {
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
        app.spd_state.confirm_erase = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::Spreadtrum) {
            Ok(device) => launch_erase_job(app, device, request),
            Err(message) => {
                app.spd_state.erase_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de borrar (hilo de trabajo, nunca UI):
/// valida contra la tabla, backup primero, luego el borrado,
/// luego readback a cero.
fn launch_erase_job(app: &mut GuiApp, device: UsbDevice, request: SpdEraseRequest) {
    app.spd_state.erase_pending = None;
    let dry_run = app.dry_run;
    let backup_path = SpdSession::erase_backup_path(request.address, request.size);
    app.spawn_job("Spreadtrum erase", JobOutput::SpdErase, move |tx| {
        let Some(mut session) = connect_spd(&tx, &device) else {
            return;
        };
        if !require_fdl(&tx, &session) {
            return;
        }
        session.set_dry_run(dry_run);
        if dry_run {
            send_line(&tx, "DRY-RUN enabled: nothing is written to the device.");
        }
        match session.erase_guarded(request.address, request.size, &backup_path) {
            Ok(backup_bytes) => {
                if dry_run {
                    send_line(&tx, "Dry-run OK (nothing written):");
                    send_line(&tx, &session.dry_run_plan());
                } else {
                    send_line(
                        &tx,
                        &format!(
                            "Backup of 0x{:08x} ({} bytes) saved to {}.",
                            request.address,
                            backup_bytes,
                            backup_path.display()
                        ),
                    );
                    send_line(
                        &tx,
                        &format!(
                            "Erased 0x{:08x} (+{} bytes) OK, readback is all zeros (verified).",
                            request.address, request.size
                        ),
                    );
                }
            }
            Err(error) => send_line(&tx, &format!("Erase failed: {error}")),
        }
    });
}

/// Spreadtrum: escribe un fichero en flash por dirección,
/// como menu.rs::spd_write. Necesita FDL1 o FDL2 corriendo.
/// Antes de escribir lee la zona y la guarda como backup
/// (<fichero>.bak): si la lectura del backup falla, no se
/// escribe nada. Tras escribir lee la zona de vuelta y la
/// compara con lo escrito.
pub fn show_spd_write(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Unisoc, "Spreadtrum: write flash");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the write is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: writing changes the device for real. A backup of the target area is saved first (<file>.bak). Confirmation is required. Never write the bootloader (splloader/uboot).",
        );
    }
    ui.label("File to write:");
    pickers::open_file_field(ui, &mut app.spd_state.write_path, pickers::BIN_FILTERS, None);
    ui.label("Address (hex 0x... or decimal):");
    ui.text_edit_singleline(&mut app.spd_state.write_address);
    ui.checkbox(
        &mut app.spd_state.write_feature_phone,
        "Feature-phone FDL (SC6531E): ignore the 0xA4 error after END_DATA",
    );
    ui.label("Only for feature-phone FDLs, where END_DATA can return 0xA4 even though the write landed. On any other chip 0xA4 is an error and the write is reported as failed.");
    if !app.spd_state.write_error.is_empty() {
        ui.colored_label(error_text_color(ui.visuals().dark_mode), app.spd_state.write_error.clone());
    }
    let busy = app.is_busy();
    if ui.add_enabled(!busy, egui::Button::new("Write flash")).clicked() {
        app.spd_state.write_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::Spreadtrum) {
            Ok(device) => device,
            Err(message) => {
                app.spd_state.write_error = message;
                return;
            }
        };
        let path = app.spd_state.write_path.trim().to_string();
        if path.is_empty() {
            app.spd_state.write_error = "File is empty.".to_string();
            return;
        }
        let size = match std::fs::metadata(&path) {
            Ok(metadata) => metadata.len(),
            Err(error) => {
                app.spd_state.write_error = format!("Could not read {path}: {error}");
                return;
            }
        };
        if size == 0 || size > MAX_SPD_READ_BYTES {
            app.spd_state.write_error =
                format!("File must be between 1 and {MAX_SPD_READ_BYTES} bytes.");
            return;
        }
        let address = match parse_u32(app.spd_state.write_address.trim()) {
            Some(address) => address,
            None => {
                app.spd_state.write_error = format!(
                    "Address is not a number: {}",
                    app.spd_state.write_address.trim()
                );
                return;
            }
        };
        let request = SpdWriteRequest {
            path,
            address,
            size,
            feature_phone: app.spd_state.write_feature_phone,
        };
        if app.dry_run {
            launch_write_job(app, device, request);
        } else {
            app.pin_confirm_device(Some(&device));
            app.spd_state.write_pending = Some(request);
            app.spd_state.confirm_write = true;
        }
    }
    show_write_confirm_window(app, ui);
    show_output(ui, &app.spd_state.write_output, app.is_busy());
}

/// Ventana de confirmación de la escritura real. La decisión se
/// recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_write_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.spd_state.confirm_write {
        return;
    }
    let Some(request) = app.spd_state.write_pending.clone() else {
        app.spd_state.confirm_write = false;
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
    let response = egui::Modal::new(egui::Id::unique("confirm-spd-write")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Spreadtrum write");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes a file to flash on the device for real. A backup of the target area is saved first. Never write the bootloader (splloader/uboot).",
            );
            ui.label(format!("File: {}", request.path));
            ui.label(format!("Address: 0x{:08x}", request.address));
            ui.label(format!("Size: {} bytes", request.size));
            ui.label(format!("Backup: {}.bak", request.path));
            ui.label(format!(
                "Feature-phone FDL (ignore 0xA4): {}",
                if request.feature_phone { "yes" } else { "no" }
            ));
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
        app.spd_state.confirm_write = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::Spreadtrum) {
            Ok(device) => launch_write_job(app, device, request),
            Err(message) => {
                app.spd_state.write_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de escribir (hilo de trabajo, nunca UI):
/// backup primero, luego la escritura, luego readback.
fn launch_write_job(app: &mut GuiApp, device: UsbDevice, request: SpdWriteRequest) {
    app.spd_state.write_pending = None;
    let dry_run = app.dry_run;
    app.spawn_job("Spreadtrum write flash", JobOutput::SpdWrite, move |tx| {
        let data = match std::fs::read(&request.path) {
            Ok(bytes) => bytes,
            Err(error) => {
                send_line(&tx, &format!("Could not read {}: {error}", request.path));
                return;
            }
        };
        let Some(mut session) = connect_spd(&tx, &device) else {
            return;
        };
        if !require_fdl(&tx, &session) {
            return;
        }
        session.set_dry_run(dry_run);
        session.set_ignore_flash_cfg_error(request.feature_phone);
        if dry_run {
            send_line(&tx, "DRY-RUN enabled: nothing is written to the device.");
        }
        if !dry_run {
            // Backup primero: si no se puede leer la zona, no
            // se escribe nada (fail-closed).
            let backup_path = format!("{}.bak", request.path);
            match session.read_flash(request.address, 0, data.len()) {
                Ok(backup) => match std::fs::write(&backup_path, &backup) {
                    Ok(()) => send_line(
                        &tx,
                        &format!(
                            "Backup of 0x{:08x} ({} bytes) saved to {backup_path}.",
                            request.address,
                            backup.len()
                        ),
                    ),
                    Err(error) => {
                        send_line(&tx, &format!("Could not save backup {backup_path}: {error}"));
                        return;
                    }
                },
                Err(error) => {
                    send_line(&tx, &format!("Backup read failed, not writing: {error}"));
                    return;
                }
            }
        }
        match session.write_flash(request.address, &data) {
            Ok(()) => {
                if dry_run {
                    send_line(&tx, "Dry-run OK (nothing written):");
                    send_line(&tx, &session.dry_run_plan());
                } else {
                    match session.read_flash(request.address, 0, data.len()) {
                        Ok(back) => {
                            if back == data {
                                send_line(
                                    &tx,
                                    &format!(
                                        "Wrote {} bytes at 0x{:08x} OK, readback matches.",
                                        data.len(),
                                        request.address
                                    ),
                                );
                            } else {
                                send_line(
                                    &tx,
                                    &format!(
                                        "Wrote {} bytes at 0x{:08x} but the readback DIFFERS: do not reboot, restore the backup.",
                                        data.len(),
                                        request.address
                                    ),
                                );
                            }
                        }
                        Err(error) => send_line(
                            &tx,
                            &format!(
                                "Wrote {} bytes at 0x{:08x} OK, but the readback failed: {error}",
                                data.len(),
                                request.address
                            ),
                        ),
                    }
                }
            }
            Err(error) => send_line(&tx, &format!("Write flash failed: {error}")),
        }
    });
}
