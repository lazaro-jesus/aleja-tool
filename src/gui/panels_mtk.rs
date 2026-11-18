// Paneles MTK de la GUI (egui): BROM por USB y por serie,
// subida de la DA con flash info y DRAM. El seccfg vive en
// panels_mtk_seccfg.rs, que reutiliza run_da_chain de aquí.
//
// Espejo de menu.rs (mtk_brom_info, mtk_brom_serial_info,
// mtk_da_flash_info) y de main.rs::probe_da: llaman a las
// MISMAS APIs (BromSession, BromSerialSession, DaSession,
// parse_da_file), pero todo el trabajo USB que bloquea va por
// GuiApp::spawn_job, nunca en el hilo de UI. Los resultados
// del job llegan al log de GuiApp por el canal; cada panel
// muestra la salida propia del panel (ver show_output): el
// truncado del registro global no puede desplazarla.
//
// La cadena BROM -> DA1 -> setup -> DA2 vive en run_da_chain
// (pub(crate): lo comparten el panel de DA y el de seccfg):
// subir la DA, el setup (con DRAM si la DA pide 0xBC3 y hay
// un preloader con EMI), leer la flash info y la GPT/PMT. La
// sesión DA no sobrevive entre jobs, así que cada job de
// seccfg repite la cadena entera y luego hace su operación
// antes del finish(). El panel de DA es solo lectura. JOB_DONE
// lo manda solo
// spawn_job al salir del hilo (DoneGuard en app.rs): los jobs
// no lo mandan.
//
// Lo que NO se cablea aquí (igual que en probe_da): el DA
// XFlash (V5) no tiene marcador fiable en el fichero, así que
// no se elige solo; el DA XML (V6) solo hace wait_start +
// set_runtime_parameter. SLA/DAA: cero código (claves OEM).

use std::sync::mpsc::Sender;

use eframe::egui;

use crate::core::device_info::read_mtk_info;
use crate::core::gpt::{GptTable, parse_gpt};
use crate::core::pmt::PmtTable;
use crate::core::usb_monitor::{DeviceMode, UsbDevice, find_device_info};
use crate::gui::app::{GuiApp, JobOutput};
use crate::mtk::da::{
    DaSession, FlashKind, LegacyFlashType, SeccfgLockState, XmlSession, extract_emi, parse_da_file,
};
use crate::mtk::{BromSerialSession, BromSession, DaKind, da_file_kind};

use super::panels_adb::{send_block, send_line};
use super::panels_devices::{selected_device_in_modes, selected_device_line, show_output};

/// Estado propio de los paneles MTK. Vive en GuiApp::mtk_state.
pub struct MtkState {
    /// Ruta del fichero DA (MTK_AllInOne_DA.bin y compañía).
    pub da_path: String,
    /// Ruta del preloader (opcional): de él se extrae el blob
    /// EMI si la DA pide configuración DRAM (errorcode 0xBC3).
    pub preloader_path: String,
    /// Puerto serie a mano para el BROM por COM (p. ej. COM3);
    /// vacío = solo auto-detección.
    pub serial_port: String,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub brom_output: Vec<String>,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub serial_output: Vec<String>,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub da_output: Vec<String>,
    /// Dirección explícita del seccfg (hex 0x... o decimal;
    /// vacío = resolver por GPT).
    pub seccfg_address: String,
    /// Estado de bloqueo que se quiere escribir en el seccfg.
    pub seccfg_desired: SeccfgLockState,
    /// Cambiar también dm-verity (solo V4; desbloquear +
    /// critical -> 1, bloquear + critical -> 0).
    pub seccfg_critical: bool,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub seccfg_read_output: Vec<String>,
    /// Salida propia del último job de este panel (vacía = aún no se ha corrido nada).
    pub seccfg_write_output: Vec<String>,
    /// Error de validación del formulario de seccfg.
    pub seccfg_error: String,
    /// True mientras la ventana de confirmación de escritura de
    /// seccfg está abierta.
    pub confirm_seccfg_write: bool,
    /// Petición de escritura de seccfg ya validada, esperando
    /// confirmación.
    pub seccfg_write_pending: Option<MtkSeccfgRequest>,
}

impl Default for MtkState {
    fn default() -> Self {
        Self {
            da_path: "MTK_AllInOne_DA.bin".to_string(),
            preloader_path: String::new(),
            serial_port: String::new(),
            brom_output: Vec::new(),
            serial_output: Vec::new(),
            da_output: Vec::new(),
            seccfg_address: String::new(),
            seccfg_desired: SeccfgLockState::Locked,
            seccfg_critical: false,
            seccfg_read_output: Vec::new(),
            seccfg_write_output: Vec::new(),
            seccfg_error: String::new(),
            confirm_seccfg_write: false,
            seccfg_write_pending: None,
        }
    }
}

/// Una petición de seccfg ya validada en el hilo de UI: lo que
/// necesitan los jobs de lectura y escritura además de la
/// cadena DA (que se repite dentro de cada job).
#[derive(Debug, Clone)]
pub struct MtkSeccfgRequest {
    /// Ruta del fichero DA.
    pub da_path: String,
    /// Ruta del preloader (opcional, para el EMI/DRAM).
    pub preloader_path: String,
    /// Dirección explícita del seccfg, si se dio.
    pub explicit_address: Option<u64>,
    /// Estado de bloqueo que se quiere escribir.
    pub desired: SeccfgLockState,
    /// Cambiar también dm-verity (solo V4).
    pub critical: bool,
}

/// El resultado de la cadena DA: la sesión DA2 en marcha con
/// su GPT/PMT, lista para operar. La sesión sigue viva (sin
/// finish): quien la recibe hace su operación y luego llama a
/// finish().
pub(crate) struct DaChain {
    pub(crate) session: DaSession,
    pub(crate) gpt: Option<GptTable>,
    pub(crate) pmt: Option<PmtTable>,
}

/// MTK: handshake BROM, chip info, target config, ME ID e
/// información del equipo, como menu.rs::mtk_brom_info.
pub fn show_mtk_brom(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTK: BROM handshake + chip info");
    ui.label(selected_device_line(app));
    ui.label("Handshake with the BROM/Preloader, then chip info, target config, ME ID and device info.");
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("BROM handshake + chip info"))
        .clicked()
    {
        match selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]) {
            Ok(device) => {
                app.spawn_job("MTK BROM info", JobOutput::MtkBrom, move |tx| {
                    mtk_brom_job(&tx, device);
                });
            }
            Err(message) => app.log_line(message),
        }
    }
    show_output(ui, &app.mtk_state.brom_output, app.is_busy());
}

/// Trabajo del job del BROM por USB (hilo de trabajo, nunca UI).
fn mtk_brom_job(tx: &Sender<String>, device: UsbDevice) {
    send_line(tx, &format!("MTK: BROM handshake on {}", device.display()));
    let Some(info) = find_device_info(device.id) else {
        send_line(tx, "The device disconnected.");
        return;
    };
    let mut session = match BromSession::open(&info) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open BROM: {error}"));
            return;
        }
    };
    if let Err(error) = session.handshake() {
        send_line(tx, &format!("BROM handshake failed: {error}"));
        return;
    }
    send_line(tx, &format!("BROM handshake ok ({})", session.display()));
    match session.chip_info() {
        Ok(info) => send_line(tx, &format!("{}", info.display())),
        Err(error) => {
            send_line(tx, &format!("chip info failed: {error}"));
            return;
        }
    }
    match session.target_config() {
        Ok(config) => send_line(tx, &format!("target config: {}", config.display())),
        Err(error) => send_line(tx, &format!("target config failed: {error}")),
    }
    match session.me_id() {
        Ok(me_id) => {
            let hex: String = me_id.iter().map(|byte| format!("{byte:02x}")).collect();
            send_line(tx, &format!("ME ID: {hex}"));
        }
        Err(error) => send_line(tx, &format!("ME ID failed: {error}")),
    }
    match read_mtk_info(&mut session) {
        Ok(info) => send_block(tx, &info.display()),
        Err(error) => send_line(tx, &format!("Device info failed: {error}")),
    }
}

/// MTK: handshake BROM por puerto serie COM, como
/// menu.rs::mtk_brom_serial_info. Para equipos que no enumeran
/// por USB o van con el driver VCOM. Conecta el equipo
/// apagado: el puerto aparece al enchufarlo. 115200 8N1, sin
/// tocar RTS/DTR. No hay lector de información por serie
/// (read_mtk_info solo acepta BromSession por USB).
pub fn show_mtk_serial(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTK: BROM over serial (COM)");
    ui.label("Handshake with the BROM over a serial VCOM port. The auto-detection scores ports by VID/PID; if no port appears, type it by hand (e.g. COM3).");
    ui.label("Manual COM port (empty = auto-detect only):");
    ui.text_edit_singleline(&mut app.mtk_state.serial_port);
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("BROM handshake over COM"))
        .clicked()
    {
        let port = app.mtk_state.serial_port.trim().to_string();
        app.spawn_job("MTK BROM over COM", JobOutput::MtkSerial, move |tx| {
            mtk_serial_job(&tx, port);
        });
    }
    show_output(ui, &app.mtk_state.serial_output, app.is_busy());
}

/// Trabajo del job del BROM por serie (hilo de trabajo, nunca UI).
fn mtk_serial_job(tx: &Sender<String>, manual_port: String) {
    let mut session = match BromSerialSession::open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("No MTK serial port found: {error}"));
            if manual_port.is_empty() {
                send_line(tx, "Type the COM port by hand (e.g. COM3) and retry.");
                return;
            }
            match BromSerialSession::open_named_unchecked(&manual_port) {
                Ok(session) => session,
                Err(error) => {
                    send_line(tx, &format!("Could not open {manual_port}: {error}"));
                    return;
                }
            }
        }
    };
    send_line(tx, &format!("Serial port: {}", session.port_name()));
    if let Err(error) = session.handshake() {
        send_line(tx, &format!("BROM handshake over serial failed: {error}"));
        return;
    }
    send_line(
        tx,
        &format!("BROM handshake over serial ok ({})", session.display()),
    );
    match session.chip_info() {
        Ok(info) => send_line(tx, &format!("{}", info.display())),
        Err(error) => {
            send_line(tx, &format!("chip info failed: {error}"));
            return;
        }
    }
    match session.target_config() {
        Ok(config) => send_line(tx, &format!("target config: {}", config.display())),
        Err(error) => send_line(tx, &format!("target config failed: {error}")),
    }
    match session.me_id() {
        Ok(me_id) => {
            let hex: String = me_id.iter().map(|byte| format!("{byte:02x}")).collect();
            send_line(tx, &format!("ME ID: {hex}"));
        }
        Err(error) => send_line(tx, &format!("ME ID failed: {error}")),
    }
}

/// Lee la GPT del equipo (34 sectores: MBR + cabecera +
/// entradas) con la DA2 y la parsea, como main.rs::probe_gpt.
/// Se prueba primero con sector de 512 bytes y, si no hay
/// GPT, con 4096. Solo se llama con el tamaño del flash ya
/// conocido: si el flash es más pequeño que los 34 sectores,
/// no se lee nada.
fn read_gpt_table(
    tx: &Sender<String>,
    da: &mut DaSession,
    total_size_bytes: u64,
) -> Option<GptTable> {
    for sector_size in [512usize, 4096usize] {
        let bytes_needed = 34 * sector_size;
        if bytes_needed as u64 > total_size_bytes {
            continue;
        }
        match da.read_flash(0, bytes_needed as u32) {
            Ok(bytes) => match parse_gpt(&bytes, sector_size) {
                Ok(table) => {
                    send_line(
                        tx,
                        &format!(
                            "GPT ({} partitions, sector {}):",
                            table.partitions.len(),
                            sector_size
                        ),
                    );
                    for partition in &table.partitions {
                        send_line(tx, &format!("  {}", partition.display()));
                    }
                    return Some(table);
                }
                Err(error) => {
                    send_line(
                        tx,
                        &format!("GPT parse failed (sector {sector_size}): {error}"),
                    );
                }
            },
            Err(error) => {
                send_line(tx, &format!("GPT read failed (sector {sector_size}): {error}"));
                return None;
            }
        }
    }
    None
}

/// Cadena BROM -> DA1 -> setup -> DA2 (hilo de trabajo, nunca
/// UI): espejo de main.rs::probe_da, con una diferencia: el
/// setup va por send_setup_with_dram, que cubre el caso sin
/// DRAM (devuelve None) y el flujo 0xBC3 con el blob EMI del
/// preloader que se le pase. Devuelve la sesión DA2 en marcha
/// con su GPT/PMT, o None si no hay sesión con la que seguir
/// (el motivo ya quedó en el log). No llama a finish(): quien
/// recibe la cadena hace su operación y luego la termina.
pub(crate) fn run_da_chain(
    tx: &Sender<String>,
    device: &UsbDevice,
    da_path: &str,
    preloader_path: &str,
) -> Option<DaChain> {
    let Some(info) = find_device_info(device.id) else {
        send_line(tx, "The device disconnected.");
        return None;
    };
    let mut session = match BromSession::open(&info) {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open BROM: {error}"));
            return None;
        }
    };
    if let Err(error) = session.handshake() {
        send_line(tx, &format!("BROM handshake failed: {error}"));
        return None;
    }
    // Versiones para el setup de la DA1 (se leen en BROM, antes
    // de jump_da: después ya no hay BROM que preguntar).
    let hw_code = match session.chip_info() {
        Ok(info) => {
            send_line(tx, &format!("{}", info.display()));
            info.hw_code
        }
        Err(error) => {
            send_line(tx, &format!("chip info failed: {error}"));
            return None;
        }
    };
    let brom_ver = match session.brom_version() {
        Ok(version) => version,
        Err(error) => {
            send_line(tx, &format!("BROM version read failed: {error} (using 0)"));
            0
        }
    };
    let bl_ver = match session.preloader_version() {
        Ok(version) => version,
        Err(error) => {
            send_line(
                tx,
                &format!("preloader version read failed: {error} (using 0)"),
            );
            0
        }
    };
    let da_file = match std::fs::read(da_path) {
        Ok(bytes) => bytes,
        Err(_) => {
            send_line(tx, &format!("no DA file ({da_path})"));
            return None;
        }
    };
    let da = match parse_da_file(&da_file) {
        Ok(da) => da,
        Err(error) => {
            send_line(tx, &format!("DA file parse failed: {error}"));
            return None;
        }
    };
    let Some(entry) = da.find_entry(hw_code) else {
        send_line(tx, &format!("no DA entry for hw_code 0x{hw_code:04x}"));
        return None;
    };
    let Some(region) = entry.regions.get(entry.da1_index()) else {
        send_line(tx, "DA entry has no DA1 region");
        return None;
    };
    let Some(da1) = da.da1_bytes(&da_file, entry) else {
        send_line(tx, "DA entry has no DA1 bytes");
        return None;
    };
    let da2 = da.da2_bytes(&da_file, entry);
    let da2_region = entry.regions.get(entry.da2_index());
    if let Err(error) = session.send_da(region.load_address, da1, region.sig_len) {
        send_line(tx, &format!("send_da failed: {error}"));
        return None;
    }
    if let Err(error) = session.jump_da(region.load_address) {
        send_line(tx, &format!("jump_da failed: {error}"));
        return None;
    }
    send_line(
        tx,
        &format!("DA uploaded, jumping to 0x{:08x}", region.load_address),
    );
    let channel = session.into_channel();
    match da_file_kind(&da_file) {
        DaKind::Legacy => {
            let mut da_session = match DaSession::start(channel) {
                Ok(da_session) => da_session,
                Err(error) => {
                    send_line(tx, &format!("DA start failed: {error}"));
                    return None;
                }
            };
            if let Some(info) = &da_session.info {
                send_line(tx, &format!("    {}", info.display()));
            }
            if let Some(da1_info) = &da_session.da1_info {
                send_line(tx, &format!("    {}", da1_info.display()));
            }
            da_session.hw_code = Some(hw_code);
            // El tipo de flash sale de la fase DA1 (ya validada
            // en start()); si no llegó, Unknown usa los valores
            // por defecto del setup.
            let flash_type = da_session
                .da1_info
                .as_ref()
                .map_or(LegacyFlashType::Unknown, |info| info.flash_type);
            let mut da2_running = false;
            if let (Some(da2), Some(da2_region)) = (da2, da2_region) {
                // Blob EMI del preloader, solo si se dio uno: sin
                // él, el flujo 0xBC3 se para con el id DRAM.
                let emi = if preloader_path.is_empty() {
                    None
                } else {
                    match std::fs::read(preloader_path) {
                        Ok(bytes) => match extract_emi(&bytes, false) {
                            Some(blob) => {
                                send_line(
                                    tx,
                                    &format!(
                                        "EMI blob from preloader (version 0x{:x}, {} bytes)",
                                        blob.version,
                                        blob.data.len()
                                    ),
                                );
                                Some(blob)
                            }
                            None => {
                                send_line(
                                    tx,
                                    "No EMI blob in the preloader file; DRAM setup will fail if the DA asks for it.",
                                );
                                None
                            }
                        },
                        Err(error) => {
                            send_line(
                                tx,
                                &format!("Could not read preloader {preloader_path}: {error}"),
                            );
                            None
                        }
                    }
                };
                match da_session.send_setup_with_dram(
                    hw_code,
                    brom_ver,
                    bl_ver,
                    flash_type,
                    emi.as_ref(),
                ) {
                    Ok(dram) => {
                        match dram {
                            Some(dram) => send_line(
                                tx,
                                &format!(
                                    "DRAM configured: ret {} type 0x{:02x} chip_select {} size {} bytes (checksum 0x{:04x})",
                                    dram.ret, dram.ram_type, dram.chip_select, dram.size, dram.checksum
                                ),
                            ),
                            None => send_line(tx, "No DRAM config needed."),
                        }
                        match da_session.expect_soc_ok() {
                            Ok(()) => match da_session.boot_to_da2(da2, da2_region.load_address)
                            {
                                Ok(()) => {
                                    da2_running = true;
                                    send_line(tx, "DA2 running");
                                }
                                Err(error) => {
                                    send_line(tx, &format!("DA2 boot failed: {error}"))
                                }
                            },
                            Err(error) => {
                                send_line(tx, &format!("DA setup not accepted (SOC_OK): {error}"))
                            }
                        }
                    }
                    Err(error) => send_line(tx, &format!("DA setup failed: {error}")),
                }
            } else {
                send_line(tx, "DA entry has no DA2 bytes");
            }
            let mut gpt = None;
            let mut pmt = None;
            if da2_running {
                match da_session.read_flash_info() {
                    Ok(flash_info) => {
                        send_line(tx, &format!("    {}", flash_info.display()));
                        if matches!(flash_info.kind, FlashKind::Emmc | FlashKind::Ufs) {
                            if let Some(total) = flash_info.total_size_bytes {
                                gpt = read_gpt_table(tx, &mut da_session, total);
                            }
                        }
                        // PMT: en NAND no hay GPT; la tabla PMT
                        // es la que resuelve particiones por
                        // nombre.
                        if matches!(flash_info.kind, FlashKind::Nand) {
                            match da_session.read_pmt() {
                                Ok(table) => {
                                    send_line(
                                        tx,
                                        &format!("PMT ({} partitions):", table.partitions.len()),
                                    );
                                    for partition in &table.partitions {
                                        send_line(tx, &format!("  {}", partition.display()));
                                    }
                                    pmt = Some(table);
                                }
                                Err(error) => {
                                    send_line(tx, &format!("PMT read failed: {error}"))
                                }
                            }
                        }
                    }
                    Err(error) => {
                        send_line(tx, &format!("read_flash_info failed: {error}"));
                    }
                }
            }
            // La sesión solo se devuelve si la DA2 corre y la
            // flash info quedó leída (sin ella no hay límites
            // de escritura y el seccfg no puede operar seguro):
            // si no, se termina aquí, como hace probe_da.
            if da2_running && da_session.flash_info.is_some() {
                return Some(DaChain {
                    session: da_session,
                    gpt,
                    pmt,
                });
            }
            match da_session.finish() {
                Ok(()) => send_line(tx, "DA finished"),
                Err(error) => send_line(tx, &format!("DA finish failed: {error}")),
            }
            None
        }
        DaKind::V6 => {
            let mut xml = XmlSession::start(channel);
            match xml.wait_start() {
                Ok(()) => {
                    send_line(tx, "XML DA ready");
                    match xml.set_runtime_parameter() {
                        Ok(()) => send_line(tx, "runtime parameter set"),
                        Err(error) => {
                            send_line(tx, &format!("set runtime parameter failed: {error}"))
                        }
                    }
                }
                Err(error) => send_line(tx, &format!("XML DA start failed: {error}")),
            }
            send_line(
                tx,
                "XML DA: no flash info is read here (same as the console probe).",
            );
            None
        }
        DaKind::Unknown => {
            send_line(tx, "unknown DA kind (XFlash V5 has no reliable marker and is not auto-selected)");
            None
        }
    }
}

/// MTK: sube la DA y lee la flash info (con GPT/PMT), como
/// menu.rs::mtk_da_flash_info. Solo lectura.
pub fn show_mtk_da(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTK: upload DA + read flash info");
    ui.label(selected_device_line(app));
    ui.label("Uploads the DA1 for this hw_code, runs the DA1 setup (with DRAM/EMI if the DA asks for it), boots DA2 and reads the flash info, GPT and PMT. Read-only.");
    ui.label("DA file:");
    ui.text_edit_singleline(&mut app.mtk_state.da_path);
    ui.label("Preloader file (optional, for the EMI blob if the DA needs DRAM config):");
    ui.text_edit_singleline(&mut app.mtk_state.preloader_path);
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Upload DA + read flash info"))
        .clicked()
    {
        let device = match selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom])
        {
            Ok(device) => device,
            Err(message) => {
                app.log_line(message);
                return;
            }
        };
        let da_path = app.mtk_state.da_path.trim().to_string();
        if da_path.is_empty() {
            app.log_line("DA file path is empty.".to_string());
            return;
        }
        let preloader_path = app.mtk_state.preloader_path.trim().to_string();
        app.spawn_job("MTK upload DA", JobOutput::MtkDa, move |tx| {
            let Some(mut chain) = run_da_chain(&tx, &device, &da_path, &preloader_path) else {
                return;
            };
            match chain.session.finish() {
                Ok(()) => send_line(&tx, "DA finished"),
                Err(error) => send_line(&tx, &format!("DA finish failed: {error}")),
            }
        });
    }
    show_output(ui, &app.mtk_state.da_output, app.is_busy());
}

