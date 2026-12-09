// Paneles EDL (Qualcomm) de la GUI (egui): handshake Sahara
// y GPT. Leer, programar y borrar particiones por Firehose
// viven en panels_edl_firehose.rs, que reutiliza
// open_firehose de aquí.
//
// Espejo de menu.rs::edl_sahara_hello y de main.rs::probe_edl
// para el handshake, y de qualcomm::firehose para el resto:
// llaman a las MISMAS APIs (SaharaSession, FirehoseSession),
// pero todo el trabajo USB que bloquea va por
// GuiApp::spawn_job, nunca en el hilo de UI. Los resultados
// del job llegan al log de GuiApp por el canal; cada panel
// muestra la salida propia del panel (ver show_output): el
// truncado del registro global no puede desplazarla.
//
// Cada operación Firehose es un solo job: abre Sahara, sube
// el loader, arranca Firehose y hace su operación, porque la
// sesión Firehose no sobrevive entre jobs (la app no guarda
// sesiones USB abiertas). Con "programmer already running"
// se saltan Sahara y la subida y se arranca Firehose directo
// sobre el equipo (FirehoseSession::start_on_device): es el
// caso del equipo que re-enumeró tras subir el loader, o de
// un programmer que ya estaba corriendo. JobEvent::Done lo manda
// solo spawn_job al salir del hilo (DoneGuard en app.rs): los
// jobs no lo mandan.

use std::sync::mpsc::Sender;

use eframe::egui;

use super::logos::Brand;
use super::theme::error_text_color;
use crate::core::usb_monitor::{find_device_info, DeviceMode, UsbDevice};
use crate::gui::app::{panel_button_enabled, GuiApp, JobEvent, JobOutput};
use crate::gui::pickers;
use crate::qualcomm::{
    dump_memory_to_dir, loaders_for_soc, parse_image_map, resolve_loader, socs, FirehoseConfig,
    FirehoseSession, SaharaMode, SaharaSession, VipTables,
};

use super::panels_adb::{send_block, send_line};
use super::panels_devices::{selected_device_in_mode, selected_device_line, show_output};
use crate::core::parse::parse_u32;

/// Estado propio de los paneles EDL. Vive en
/// GuiApp::edl_state.
pub struct EdlState {
    /// Ruta del loader (programmer Firehose, .mbn/.elf) a subir
    /// con Sahara. Específico del SoC y a menudo firmado: la
    /// herramienta lo sube, no lo consigue ni lo firma.
    pub loader_path: String,
    /// SoC elegido en el selector de loaders incluidos (vacío =
    /// todos / elegir a mano por ruta).
    pub loader_soc: String,
    /// Error al resolver un loader incluido elegido en el
    /// selector (fichero no verificado en disco).
    pub loader_error: String,
    /// Imágenes Sahara extra para la subida multi-imagen
    /// ("id:ruta, id:ruta"; vacío = solo el loader).
    pub extra_images: String,
    /// Directorio donde guardar el ramdump (0x900e).
    pub ramdump_dir: String,
    /// Directorio con las tablas de digests VIP
    /// (DigestsToSign.bin.mbn + ChainedTableOfDigests<N>.bin);
    /// vacío = sin VIP.
    pub vip_tables_dir: String,
    /// Tipo de memoria para <configure> ("emmc", "ufs", ...).
    pub memory_name: String,
    /// El programmer ya está corriendo: saltar Sahara y la
    /// subida y arrancar Firehose directo sobre el equipo.
    pub firehose_running: bool,
    /// LUN del que leer el GPT (texto; 0 por defecto).
    pub gpt_lun: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub hello_output: Vec<String>,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub gpt_output: Vec<String>,
    /// Partición a leer (etiqueta del GPT).
    pub read_partition: String,
    /// Fichero donde guardar la partición leída.
    pub read_out_path: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub read_output: Vec<String>,
    /// Partición a programar (etiqueta del GPT).
    pub program_partition: String,
    /// Fichero con la imagen a programar.
    pub program_path: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub program_output: Vec<String>,
    /// Error de validación del formulario de programar.
    pub program_error: String,
    /// True mientras la ventana de confirmación de programar
    /// está abierta.
    pub confirm_program: bool,
    /// Petición de programar ya validada, esperando confirmación.
    pub program_pending: Option<FirehoseProgramRequest>,
    /// Partición a borrar (etiqueta del GPT).
    pub erase_partition: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub erase_output: Vec<String>,
    /// Error de validación del formulario de borrar.
    pub erase_error: String,
    /// True mientras la ventana de confirmación de borrar está
    /// abierta.
    pub confirm_erase: bool,
    /// Petición de borrar ya validada, esperando confirmación.
    pub erase_pending: Option<String>,
    /// Etiqueta de la operación de borrar pendiente ("Wipe FRP",
    /// "Wipe data (factory reset)" o None para el borrado
    /// genérico por nombre): se enseña como título del modal.
    pub erase_pending_label: Option<String>,
    /// Directorio del set rawprogram (rawprogram1–5.xml +
    /// patch0–5.xml + imágenes) para el debrick por EDL.
    pub rawprogram_dir: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub rawprogram_output: Vec<String>,
    /// Error de validación del formulario rawprogram.
    pub rawprogram_error: String,
    /// True mientras la ventana de confirmación rawprogram
    /// está abierta.
    pub confirm_rawprogram: bool,
    /// Directorio del set ya validado, esperando confirmación.
    pub rawprogram_pending: Option<String>,
}

impl Default for EdlState {
    fn default() -> Self {
        Self {
            loader_path: String::new(),
            loader_soc: String::new(),
            loader_error: String::new(),
            extra_images: String::new(),
            ramdump_dir: "ramdump".to_string(),
            vip_tables_dir: String::new(),
            memory_name: "emmc".to_string(),
            firehose_running: false,
            gpt_lun: "0".to_string(),
            hello_output: Vec::new(),
            gpt_output: Vec::new(),
            read_partition: "boot".to_string(),
            read_out_path: String::new(),
            read_output: Vec::new(),
            program_partition: String::new(),
            program_path: String::new(),
            program_output: Vec::new(),
            program_error: String::new(),
            confirm_program: false,
            program_pending: None,
            erase_partition: String::new(),
            erase_output: Vec::new(),
            erase_error: String::new(),
            confirm_erase: false,
            erase_pending: None,
            erase_pending_label: None,
            rawprogram_dir: String::new(),
            rawprogram_output: Vec::new(),
            rawprogram_error: String::new(),
            confirm_rawprogram: false,
            rawprogram_pending: None,
        }
    }
}

/// Una petición de programar por Firehose ya validada en el
/// hilo de UI.
#[derive(Debug, Clone)]
pub struct FirehoseProgramRequest {
    /// Partición destino (etiqueta del GPT).
    pub partition: String,
    /// Fichero con la imagen a programar.
    pub path: String,
}

/// Abre una sesión Firehose (hilo de trabajo, nunca UI): si el
/// programmer ya corre, arranca directo sobre el equipo; si no,
/// handshake Sahara, subida del loader y arranque. Devuelve
/// None (tras mandar el error al log) si algo falla.
pub(crate) fn open_firehose(
    tx: &Sender<JobEvent>,
    device: &UsbDevice,
    loader_path: &str,
    memory_name: &str,
    already_running: bool,
    extra_images: &str,
    vip_tables_dir: &str,
) -> Option<FirehoseSession> {
    // Tablas de digests VIP (opcional): se cargan una vez aquí
    // y van en la config; sin ellas, un programmer que exija
    // VIP falla en start() antes de cualquier <configure>.
    let vip_tables = if vip_tables_dir.trim().is_empty() {
        None
    } else {
        match VipTables::load(std::path::Path::new(vip_tables_dir.trim())) {
            Ok(tables) => Some(tables),
            Err(error) => {
                send_line(tx, &format!("VIP digest tables: {error}"));
                return None;
            }
        }
    };
    let config = FirehoseConfig {
        memory_name: memory_name.to_string(),
        vip_tables,
        ..Default::default()
    };
    if already_running {
        send_line(
            tx,
            "Firehose: programmer already running, starting on device",
        );
        let Some(info) = find_device_info(device.id) else {
            send_line(tx, "The device disconnected.");
            return None;
        };
        return match FirehoseSession::start_on_device(&info, config) {
            Ok(session) => {
                send_block(tx, &session.greeting);
                if let Some(warning) = &session.vip_warning {
                    send_line(tx, &format!("VIP: {warning}"));
                }
                send_line(
                    tx,
                    &format!(
                        "Firehose started (memory {}, sector {} bytes)",
                        session.memory_name, session.sector_size
                    ),
                );
                Some(session)
            }
            Err(error) => {
                send_line(tx, &format!("Could not start Firehose: {error}"));
                None
            }
        };
    }
    let mut sahara = match SaharaSession::open_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open EDL: {error}"));
            return None;
        }
    };
    let hello = match sahara.hello_handshake() {
        Ok(hello) => hello,
        Err(error) => {
            send_line(tx, &format!("Sahara handshake failed: {error}"));
            send_line(
                tx,
                "If the device is already running a Firehose programmer, tick \"programmer already running\" and retry.",
            );
            return None;
        }
    };
    send_line(
        tx,
        &format!(
            "Sahara HELLO: version {}, compatible {}, max packet {}, mode {:?}",
            hello.version, hello.compatible, hello.max_length, hello.mode
        ),
    );
    let loader = match std::fs::read(loader_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            send_line(tx, &format!("Could not read {loader_path}: {error}"));
            return None;
        }
    };
    // Imágenes extra multi-imagen ("id:ruta, ..."): se leen
    // aquí y se suben junto al loader (el loader como id 13).
    let extras = match parse_image_map(extra_images) {
        Ok(pairs) => pairs,
        Err(error) => {
            send_line(tx, &format!("Extra Sahara images: {error}"));
            return None;
        }
    };
    let mut extra_bytes: Vec<(u32, Vec<u8>)> = Vec::with_capacity(extras.len());
    for (id, path) in &extras {
        match std::fs::read(path) {
            Ok(bytes) => extra_bytes.push((*id, bytes)),
            Err(error) => {
                send_line(tx, &format!("Could not read extra image {path}: {error}"));
                return None;
            }
        }
    }
    if extra_bytes.is_empty() {
        send_line(tx, &format!("Uploading loader ({} bytes)...", loader.len()));
        if let Err(error) = sahara.upload_loader(&loader) {
            send_line(tx, &format!("Loader upload failed: {error}"));
            return None;
        }
    } else {
        send_line(
            tx,
            &format!(
                "Uploading loader ({} bytes) + {} extra image(s)...",
                loader.len(),
                extra_bytes.len()
            ),
        );
        let extra_refs: Vec<(u32, &[u8])> = extra_bytes
            .iter()
            .map(|(id, bytes)| (*id, bytes.as_slice()))
            .collect();
        if let Err(error) = sahara.upload_loader_with_extras(&loader, &extra_refs) {
            send_line(tx, &format!("Loader upload failed: {error}"));
            return None;
        }
    }
    send_line(tx, "Loader uploaded.");
    match FirehoseSession::start(sahara.into_transport(), config) {
        Ok(session) => {
            send_block(tx, &session.greeting);
            if let Some(warning) = &session.vip_warning {
                send_line(tx, &format!("VIP: {warning}"));
            }
            send_line(
                tx,
                &format!(
                    "Firehose started (memory {}, sector {} bytes)",
                    session.memory_name, session.sector_size
                ),
            );
            Some(session)
        }
        Err(error) => {
            send_line(tx, &format!("Could not start Firehose: {error}"));
            send_line(
                tx,
                "The device may have re-enumerated after the loader started: tick \"programmer already running\" and retry.",
            );
            None
        }
    }
}

/// EDL: handshake Sahara (HELLO), como menu.rs::edl_sahara_hello,
/// pero leyendo además la identidad del chip cuando el equipo
/// está en modo Command.
pub fn show_edl_sahara(app: &mut GuiApp, ui: &mut egui::Ui) {
    app.brand_header(ui, Brand::Qualcomm, "EDL: Sahara handshake");
    ui.label(selected_device_line(app));
    ui.label("Reads the Sahara HELLO of the device in EDL mode (9008).");
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "Handshake Sahara").clicked() {
        match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => {
                app.spawn_job("Sahara handshake", JobOutput::EdlSahara, move |tx| {
                    edl_sahara_job(&tx, device);
                });
            }
            Err(message) => app.log_line(message),
        }
    }
    ui.separator();
    ui.label("Ramdump (0x900e, Memory Debug mode): dumps the device memory regions to files.");
    ui.label("Output directory:");
    ui.text_edit_singleline(&mut app.edl_state.ramdump_dir);
    if panel_button_enabled(ui, !busy, "Read ramdump").clicked() {
        match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => {
                let dir = app.edl_state.ramdump_dir.trim().to_string();
                app.spawn_job("EDL ramdump", JobOutput::EdlSahara, move |tx| {
                    edl_ramdump_job(&tx, device, dir);
                });
            }
            Err(message) => app.log_line(message),
        }
    }
    show_output(ui, &app.edl_state.hello_output, app.is_busy());
}

/// EDL: lee el ramdump del equipo en modo Memory Debug (0x900e)
/// y guarda cada región en un fichero del directorio pedido
/// (nombre de fichero de la tabla del equipo). Trabajo del job
/// (hilo de trabajo, nunca UI).
fn edl_ramdump_job(tx: &Sender<JobEvent>, device: UsbDevice, dir: String) {
    let mut sahara = match SaharaSession::open_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open EDL: {error}"));
            return;
        }
    };
    let hello = match sahara.hello_handshake() {
        Ok(hello) => hello,
        Err(error) => {
            send_line(tx, &format!("Sahara handshake failed: {error}"));
            return;
        }
    };
    if hello.mode != SaharaMode::MemoryDebug {
        send_line(
            tx,
            &format!(
                "The device is not in Memory Debug mode (0x900e): mode is {:?}. Ramdump needs a crashed device enumerating as 05c6:900e.",
                hello.mode
            ),
        );
        return;
    }
    let dir = if dir.trim().is_empty() {
        "ramdump".to_string()
    } else {
        dir.trim().to_string()
    };
    match dump_memory_to_dir(&mut sahara, &dir) {
        Ok(regions) => {
            send_line(
                tx,
                &format!("Ramdump OK: {} regions in {dir}:", regions.len()),
            );
            for (region, size) in &regions {
                send_line(
                    tx,
                    &format!("  {} ({}): {} bytes", region.region, region.filename, size),
                );
            }
        }
        Err(error) => send_line(tx, &format!("Ramdump failed: {error}")),
    }
}

/// Trabajo del job del handshake (hilo de trabajo, nunca UI).
fn edl_sahara_job(tx: &Sender<JobEvent>, device: UsbDevice) {
    send_line(
        tx,
        &format!("EDL: Sahara handshake on {}", device.display()),
    );
    let mut session = match SaharaSession::open_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open EDL: {error}"));
            return;
        }
    };
    match session.hello_handshake() {
        Ok(hello) => {
            send_line(tx, "Sahara HELLO:");
            send_line(tx, &format!("  version: {}", hello.version));
            send_line(tx, &format!("  compatible: {}", hello.compatible));
            send_line(tx, &format!("  max packet: {}", hello.max_length));
            send_line(tx, &format!("  mode: {:?}", hello.mode));
            // La identidad del chip solo se lee en modo Command.
            if hello.mode == SaharaMode::Command {
                match session.chip_id() {
                    Ok(chip) => {
                        send_line(
                            tx,
                            &format!(
                                "  chip id: msm 0x{:08x}, oem 0x{:08x}, model 0x{:08x}",
                                chip.msm_id, chip.oem_id, chip.model_id
                            ),
                        );
                    }
                    Err(error) => send_line(tx, &format!("  chip id failed: {error}")),
                }
            }
        }
        Err(error) => send_line(tx, &format!("Sahara handshake failed: {error}")),
    }
}

/// Campos comunes de los paneles Firehose: loader, memoria y
/// el atajo del programmer ya corriendo.
pub(crate) fn firehose_fields(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.label("Loader (Firehose programmer, .mbn/.elf, SoC-specific):");
    pickers::open_file_field(
        ui,
        &mut app.edl_state.loader_path,
        pickers::BIN_FILTERS,
        None,
    );
    // Selector de loader incluido (assets/qualcomm-firehose/):
    // primero el SoC, luego el fichero; al elegir uno, la ruta
    // se pone con la ruta verificada en disco. El campo de
    // arriba sigue aceptando cualquier ruta a mano.
    ui.label("Bundled loader (pick by SoC, or choose a file above):");
    let socs = socs();
    egui::ComboBox::from_label("SoC")
        .selected_text(if app.edl_state.loader_soc.is_empty() {
            "All / choose by file"
        } else {
            app.edl_state.loader_soc.as_str()
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(
                &mut app.edl_state.loader_soc,
                String::new(),
                "All / choose by file",
            );
            for soc in &socs {
                ui.selectable_value(&mut app.edl_state.loader_soc, (*soc).to_string(), *soc);
            }
        });
    if !app.edl_state.loader_soc.is_empty() {
        let loaders = loaders_for_soc(&app.edl_state.loader_soc);
        egui::ComboBox::from_label("Loader")
            .selected_text("Choose a bundled loader…")
            .show_ui(ui, |ui| {
                for loader in loaders {
                    let label = format!("{} ({} bytes)", loader.file, loader.size);
                    if ui.selectable_label(false, label).clicked() {
                        match resolve_loader(loader.file) {
                            Ok(path) => {
                                app.edl_state.loader_path = path.to_string_lossy().into_owned();
                                app.edl_state.loader_error.clear();
                            }
                            Err(error) => {
                                app.edl_state.loader_error = error;
                            }
                        }
                    }
                }
            });
    }
    if !app.edl_state.loader_error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.edl_state.loader_error.clone(),
        );
    }
    ui.label("Extra Sahara images for multi-image programmers (id:path, comma-separated, e.g. 42:second.bin; empty = loader only):");
    ui.text_edit_singleline(&mut app.edl_state.extra_images);
    ui.label("VIP digest tables directory (optional — only for programmers that require VIP; empty = no VIP):");
    ui.text_edit_singleline(&mut app.edl_state.vip_tables_dir);
    ui.label("Memory name for <configure> (emmc, ufs, ...):");
    ui.text_edit_singleline(&mut app.edl_state.memory_name);
    ui.checkbox(
        &mut app.edl_state.firehose_running,
        "Programmer already running (skip Sahara + loader upload)",
    );
}

/// EDL: lee el GPT de un LUN con Firehose, como
/// FirehoseSession::read_gpt. Necesita el loader (o el atajo
/// del programmer ya corriendo).
pub fn show_edl_gpt(app: &mut GuiApp, ui: &mut egui::Ui) {
    app.brand_header(ui, Brand::Qualcomm, "EDL: read GPT");
    ui.label(selected_device_line(app));
    ui.label("Uploads the loader, starts Firehose and reads the partition table of a LUN.");
    firehose_fields(app, ui);
    ui.label("LUN:");
    ui.text_edit_singleline(&mut app.edl_state.gpt_lun);
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "Read GPT").clicked() {
        let device = match selected_device_in_mode(app, DeviceMode::Edl) {
            Ok(device) => device,
            Err(message) => {
                app.log_line(message);
                return;
            }
        };
        let lun = match parse_u32(app.edl_state.gpt_lun.trim()) {
            Some(lun) => lun,
            None => {
                app.log_line(format!(
                    "LUN is not a number: {}",
                    app.edl_state.gpt_lun.trim()
                ));
                return;
            }
        };
        let loader_path = app.edl_state.loader_path.trim().to_string();
        let memory_name = app.edl_state.memory_name.trim().to_string();
        let already_running = app.edl_state.firehose_running;
        let extra_images = app.edl_state.extra_images.trim().to_string();
        let vip_tables_dir = app.edl_state.vip_tables_dir.trim().to_string();
        if !already_running && loader_path.is_empty() {
            app.log_line("Loader path is empty: give the programmer file, or tick \"programmer already running\".".to_string());
            return;
        }
        app.spawn_job("EDL read GPT", JobOutput::EdlGpt, move |tx| {
            edl_gpt_job(
                &tx,
                device,
                loader_path,
                memory_name,
                already_running,
                extra_images,
                vip_tables_dir,
                lun,
            );
        });
    }
    show_output(ui, &app.edl_state.gpt_output, app.is_busy());
}

/// Trabajo del job del GPT (hilo de trabajo, nunca UI).
fn edl_gpt_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    loader_path: String,
    memory_name: String,
    already_running: bool,
    extra_images: String,
    vip_tables_dir: String,
    lun: u32,
) {
    let Some(mut session) = open_firehose(
        tx,
        &device,
        &loader_path,
        &memory_name,
        already_running,
        &extra_images,
        &vip_tables_dir,
    ) else {
        return;
    };
    match session.read_gpt(lun) {
        Ok(partitions) => {
            send_line(
                tx,
                &format!("GPT LUN {lun} ({} partitions):", partitions.len()),
            );
            for part in &partitions {
                send_line(
                    tx,
                    &format!(
                        "  {} (LUN {}, start sector {}, {} sectors, {} bytes)",
                        part.label,
                        part.physical_partition_number,
                        part.start_sector,
                        part.num_sectors,
                        part.size_bytes(session.sector_size)
                    ),
                );
            }
        }
        Err(error) => send_line(tx, &format!("Could not read GPT: {error}")),
    }
}
