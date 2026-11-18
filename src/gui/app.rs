// Estado y layout de la interfaz gráfica (egui/eframe).
//
// Contrato con los módulos de paneles (panels_devices.rs,
// panels_adb.rs, panels_samsung.rs, panels_frp.rs): cada uno
// define su estado (Default) y una función show_* por panel
// que recibe (&mut GuiApp, &mut egui::Ui):
//   panels_devices: DevicesState, show_devices, show_info
//   panels_adb:     AdbState, show_adb_shell, show_adb_list,
//                   show_fastboot
//   panels_samsung: SamsungState, show_mtp, show_odin_pit,
//                   show_odin_lz4
//   panels_edl:     EdlState, show_edl_sahara, show_edl_gpt
//                   (open_firehose compartido).
//   panels_edl_firehose: show_edl_read, show_edl_program,
//                   show_edl_erase.
//   panels_spd:     SpdState, show_spd_version, show_spd_fdl,
//                   show_spd_partitions, show_spd_read,
//                   show_spd_erase
//   panels_mtk:     MtkState, show_mtk_brom, show_mtk_serial,
//                   show_mtk_da (run_da_chain compartido).
//   panels_mtk_seccfg: show_mtk_seccfg.
//   panels_frp:     FrpState, show_frp_at, show_frp14,
//                   show_watch
//
// Los trabajos largos (conectar, flashear, ...) nunca corren
// en el hilo de la UI: el panel llama a GuiApp::spawn_job,
// que lanza un hilo; el hilo manda líneas por un canal y
// GuiApp las vacía en cada frame. La app nunca guarda la
// clave ADB (AdbKey no es Clone): solo key_path, y cada
// trabajo la carga dentro de su hilo con
// AdbKey::load_or_generate.
//
// eframe 0.37 no tiene App::update: el trabajo por frame va
// en logic() y el layout en ui().

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::thread;

use eframe::egui;

use crate::core::usb_monitor::UsbDevice;
use crate::gui::panels_adb::AdbState;
use crate::gui::panels_devices::DevicesState;
use crate::gui::panels_edl::EdlState;
use crate::gui::panels_frp::FrpState;
use crate::gui::panels_mtk::MtkState;
use crate::gui::panels_samsung::SamsungState;
use crate::gui::panels_spd::SpdState;
use crate::gui::{panels_adb, panels_devices, panels_edl, panels_edl_firehose, panels_frp, panels_mtk, panels_mtk_seccfg, panels_samsung, panels_spd};

/// Paneles de la barra lateral (uno por operación del menú).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Devices,
    Info,
    AdbShell,
    AdbList,
    Fastboot,
    Mtp,
    OdinPit,
    OdinLz4,
    EdlSahara,
    EdlGpt,
    EdlRead,
    EdlProgram,
    EdlErase,
    SpdVersion,
    SpdFdl,
    SpdPartitions,
    SpdRead,
    SpdErase,
    MtkBrom,
    MtkSerial,
    MtkDa,
    MtkSeccfg,
    FrpAt,
    Frp14,
    Watch,
}

impl Panel {
    /// Todos los paneles, en el orden de la barra lateral.
    pub const ALL: [Panel; 25] = [
        Panel::Devices,
        Panel::Info,
        Panel::AdbShell,
        Panel::AdbList,
        Panel::Fastboot,
        Panel::Mtp,
        Panel::OdinPit,
        Panel::OdinLz4,
        Panel::EdlSahara,
        Panel::EdlGpt,
        Panel::EdlRead,
        Panel::EdlProgram,
        Panel::EdlErase,
        Panel::SpdVersion,
        Panel::SpdFdl,
        Panel::SpdPartitions,
        Panel::SpdRead,
        Panel::SpdErase,
        Panel::MtkBrom,
        Panel::MtkSerial,
        Panel::MtkDa,
        Panel::MtkSeccfg,
        Panel::FrpAt,
        Panel::Frp14,
        Panel::Watch,
    ];

    /// Título que se muestra en la barra lateral.
    pub fn title(&self) -> &'static str {
        match self {
            Panel::Devices => "Dispositivos USB",
            Panel::Info => "Información del equipo",
            Panel::AdbShell => "ADB: shell",
            Panel::AdbList => "ADB: listar /sdcard",
            Panel::Fastboot => "Fastboot: getvar",
            Panel::Mtp => "MTP: almacenamientos",
            Panel::OdinPit => "Download/Odin: PIT",
            Panel::OdinLz4 => "Download/Odin: flashear .lz4",
            Panel::EdlSahara => "EDL: handshake Sahara",
            Panel::EdlGpt => "EDL: leer GPT",
            Panel::EdlRead => "EDL: leer partición",
            Panel::EdlProgram => "EDL: programar partición",
            Panel::EdlErase => "EDL: borrar partición",
            Panel::SpdVersion => "Spreadtrum: versión",
            Panel::SpdFdl => "Spreadtrum: subir FDL1/FDL2",
            Panel::SpdPartitions => "Spreadtrum: particiones",
            Panel::SpdRead => "Spreadtrum: leer flash",
            Panel::SpdErase => "Spreadtrum: borrar flash",
            Panel::MtkBrom => "MTK: BROM + chip info",
            Panel::MtkSerial => "MTK: BROM por serie (COM)",
            Panel::MtkDa => "MTK: subir DA + flash info",
            Panel::MtkSeccfg => "MTK: seccfg",
            Panel::FrpAt => "FRP Samsung por AT",
            Panel::Frp14 => "FRP Samsung 14/15",
            Panel::Watch => "Vigilar conexiones",
        }
    }
}

/// Marcador que el hilo de un trabajo manda por el canal al
/// terminar (tras su última línea): logic() lo usa para
/// limpiar `busy`. Empieza por NUL para no confundirse con
/// ninguna línea real del equipo.
pub const JOB_DONE: &str = "\0DONE";

/// Máximo de líneas del registro: al superarlo se descartan
/// las más antiguas para que el log no crezca sin límite.
const MAX_LOG_LINES: usize = 5000;

/// Máximo de líneas de la salida propia de un panel: al
/// superarlo se descartan las más antiguas de ESE panel, sin
/// tocar la salida de los demás ni el registro global.
const MAX_PANEL_OUTPUT_LINES: usize = 2000;

/// Destino de la salida del trabajo en curso: el panel que lo
/// lanzó. Solo hay un trabajo a la vez (lo garantiza `busy`),
/// así que basta un único destino activo: cada línea del
/// trabajo va al registro global y a la salida propia de su
/// panel, y al terminar (JOB_DONE) el destino se limpia. La
/// salida de cada panel vive en su estado (p. ej.
/// `AdbState::shell_output`), separada de `GuiApp::log`: el
/// truncado del registro global ya no puede desplazar ni
/// comerse la salida de ningún panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobOutput {
    Info,
    AdbShell,
    AdbList,
    Fastboot,
    Mtp,
    OdinPit,
    OdinLz4,
    EdlSahara,
    EdlGpt,
    EdlRead,
    EdlProgram,
    EdlErase,
    SpdVersion,
    SpdFdl,
    SpdPartitions,
    SpdRead,
    SpdErase,
    MtkBrom,
    MtkSerial,
    MtkDa,
    MtkSeccfgRead,
    MtkSeccfgWrite,
    FrpAt,
    Frp14,
}

/// Estado de la aplicación GUI.
pub struct GuiApp {
    /// Registro visible en la parte inferior (también lo
    /// alimenta cada trabajo con sus líneas).
    pub log: Vec<String>,
    /// Con dry-run, las operaciones de escritura validan y
    /// anotan el plan sin escribir en el equipo.
    pub dry_run: bool,
    /// Etiqueta del trabajo en curso, si hay uno.
    pub busy: Option<String>,
    /// Panel visible en la zona central.
    pub panel: Panel,
    /// Equipos USB conectados (se refresca desde el panel
    /// de dispositivos).
    pub devices: Vec<UsbDevice>,
    /// Índice en `devices` del equipo elegido, si hay uno.
    pub selected: Option<usize>,
    /// Ruta de la clave RSA del host para ADB (None si no
    /// hay directorio home): los trabajos la cargan dentro
    /// de su hilo; la app no guarda la clave.
    pub key_path: Option<PathBuf>,
    /// Estado del panel de dispositivos e información.
    pub devices_state: DevicesState,
    /// Estado de los paneles ADB y Fastboot.
    pub adb_state: AdbState,
    /// Estado de los paneles MTP y Download/Odin.
    pub samsung_state: SamsungState,
    /// Estado de los paneles EDL (Qualcomm).
    pub edl_state: EdlState,
    /// Estado de los paneles Spreadtrum.
    pub spd_state: SpdState,
    /// Estado de los paneles MTK.
    pub mtk_state: MtkState,
    /// Estado de los paneles FRP y de vigilancia.
    pub frp_state: FrpState,
    /// Extremo emisor del canal de trabajos (se clona uno
    /// por trabajo; el receptor se vacía en logic()).
    tx: Sender<String>,
    /// Extremo receptor del canal de trabajos.
    rx: Receiver<String>,
    /// Panel destino de las líneas del trabajo en curso (None
    /// si no hay trabajo): su salida propia recibe cada línea
    /// además del registro global.
    job_output: Option<JobOutput>,
}

impl GuiApp {
    /// Crea la app: canal de trabajos, panel inicial
    /// (Devices) y estados de paneles en su Default.
    pub fn new(key_path: Option<PathBuf>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            log: Vec::new(),
            dry_run: false,
            busy: None,
            panel: Panel::default(),
            devices: Vec::new(),
            selected: None,
            key_path,
            devices_state: DevicesState::default(),
            adb_state: AdbState::default(),
            samsung_state: SamsungState::default(),
            edl_state: EdlState::default(),
            spd_state: SpdState::default(),
            mtk_state: MtkState::default(),
            frp_state: FrpState::default(),
            tx,
            rx,
            job_output: None,
        }
    }

    /// Lanza un trabajo en un hilo aparte: las líneas que el
    /// trabajo mande por el canal acaban en el registro y en
    /// la salida propia del panel que lo lanzó (`target`), y,
    /// al terminar, logic() limpia `busy` y el destino. Si ya
    /// hay un trabajo en curso, no lanza otro: el rechazo va
    /// al registro y a la salida de ese panel (vacía, para que
    /// el panel muestre solo el rechazo, como antes mostraba
    /// la marca). El destino se fija aquí, solo al aceptar el
    /// trabajo: así el trabajo en curso nunca alimenta la
    /// salida de otro panel.
    pub fn spawn_job(
        &mut self,
        label: &str,
        target: JobOutput,
        job: impl FnOnce(Sender<String>) + Send + 'static,
    ) {
        if let Some(running) = &self.busy {
            let message = format!(
                "Ya hay un trabajo en curso ({running}); espera a que termine."
            );
            self.log_line(message.clone());
            let output = self.output_for_mut(target);
            output.clear();
            push_panel_line(output, message);
            return;
        }
        self.busy = Some(label.to_string());
        self.job_output = Some(target);
        self.output_for_mut(target).clear();
        self.log_job_line(format!(">>> {label}"));
        let tx = self.tx.clone();
        thread::spawn(move || {
            // El guarda manda JOB_DONE al salir del hilo,
            // también si el trabajo entra en pánico: si no,
            // `busy` quedaría puesto para siempre.
            let _done = DoneGuard { tx: tx.clone() };
            job(tx);
        });
    }

    /// Buffer de salida propia del panel indicado.
    fn output_for_mut(&mut self, target: JobOutput) -> &mut Vec<String> {
        match target {
            JobOutput::Info => &mut self.devices_state.info_output,
            JobOutput::AdbShell => &mut self.adb_state.shell_output,
            JobOutput::AdbList => &mut self.adb_state.list_output,
            JobOutput::Fastboot => &mut self.adb_state.fastboot_output,
            JobOutput::Mtp => &mut self.samsung_state.mtp_output,
            JobOutput::OdinPit => &mut self.samsung_state.pit_output,
            JobOutput::OdinLz4 => &mut self.samsung_state.lz4_output,
            JobOutput::EdlSahara => &mut self.edl_state.hello_output,
            JobOutput::EdlGpt => &mut self.edl_state.gpt_output,
            JobOutput::EdlRead => &mut self.edl_state.read_output,
            JobOutput::EdlProgram => &mut self.edl_state.program_output,
            JobOutput::EdlErase => &mut self.edl_state.erase_output,
            JobOutput::SpdVersion => &mut self.spd_state.version_output,
            JobOutput::SpdFdl => &mut self.spd_state.fdl_output,
            JobOutput::SpdPartitions => &mut self.spd_state.partitions_output,
            JobOutput::SpdRead => &mut self.spd_state.read_output,
            JobOutput::SpdErase => &mut self.spd_state.erase_output,
            JobOutput::MtkBrom => &mut self.mtk_state.brom_output,
            JobOutput::MtkSerial => &mut self.mtk_state.serial_output,
            JobOutput::MtkDa => &mut self.mtk_state.da_output,
            JobOutput::MtkSeccfgRead => &mut self.mtk_state.seccfg_read_output,
            JobOutput::MtkSeccfgWrite => &mut self.mtk_state.seccfg_write_output,
            JobOutput::FrpAt => &mut self.frp_state.at_output,
            JobOutput::Frp14 => &mut self.frp_state.frp14_output,
        }
    }

    /// Añade una línea al registro y, si hay un trabajo en
    /// curso, a la salida propia de su panel. Las líneas del
    /// trabajo FRP por AT se registran además como centinelas
    /// de fase al llegar, antes de cualquier truncado.
    fn log_job_line(&mut self, line: String) {
        let target = self.job_output;
        self.log_line(line.clone());
        if let Some(target) = target {
            if target == JobOutput::FrpAt {
                panels_frp::note_frp_at_line(&mut self.frp_state, &line);
            }
            push_panel_line(self.output_for_mut(target), line);
        }
    }

    /// Añade una línea al registro (descarta las más antiguas
    /// al pasar de MAX_LOG_LINES).
    pub fn log_line(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > MAX_LOG_LINES {
            let excess = self.log.len() - MAX_LOG_LINES;
            self.log.drain(..excess);
        }
    }

    /// ¿Hay un trabajo en curso?
    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    /// Vacía el canal de trabajos: cada línea va al registro
    /// y a la salida propia de su panel, y JOB_DONE limpia
    /// `busy` y el destino. Se llama desde logic(), una vez
    /// por frame.
    fn drain_jobs(&mut self) {
        while let Ok(line) = self.rx.try_recv() {
            if line == JOB_DONE {
                self.busy = None;
                self.job_output = None;
            } else {
                self.log_job_line(line);
            }
        }
    }

    /// Muestra el panel central según `self.panel`.
    fn show_current_panel(&mut self, ui: &mut egui::Ui) {
        match self.panel {
            Panel::Devices => panels_devices::show_devices(self, ui),
            Panel::Info => panels_devices::show_info(self, ui),
            Panel::AdbShell => panels_adb::show_adb_shell(self, ui),
            Panel::AdbList => panels_adb::show_adb_list(self, ui),
            Panel::Fastboot => panels_adb::show_fastboot(self, ui),
            Panel::Mtp => panels_samsung::show_mtp(self, ui),
            Panel::OdinPit => panels_samsung::show_odin_pit(self, ui),
            Panel::OdinLz4 => panels_samsung::show_odin_lz4(self, ui),
            Panel::EdlSahara => panels_edl::show_edl_sahara(self, ui),
            Panel::EdlGpt => panels_edl::show_edl_gpt(self, ui),
            Panel::EdlRead => panels_edl_firehose::show_edl_read(self, ui),
            Panel::EdlProgram => panels_edl_firehose::show_edl_program(self, ui),
            Panel::EdlErase => panels_edl_firehose::show_edl_erase(self, ui),
            Panel::SpdVersion => panels_spd::show_spd_version(self, ui),
            Panel::SpdFdl => panels_spd::show_spd_fdl(self, ui),
            Panel::SpdPartitions => panels_spd::show_spd_partitions(self, ui),
            Panel::SpdRead => panels_spd::show_spd_read(self, ui),
            Panel::SpdErase => panels_spd::show_spd_erase(self, ui),
            Panel::MtkBrom => panels_mtk::show_mtk_brom(self, ui),
            Panel::MtkSerial => panels_mtk::show_mtk_serial(self, ui),
            Panel::MtkDa => panels_mtk::show_mtk_da(self, ui),
            Panel::MtkSeccfg => panels_mtk_seccfg::show_mtk_seccfg(self, ui),
            Panel::FrpAt => panels_frp::show_frp_at(self, ui),
            Panel::Frp14 => panels_frp::show_frp14(self, ui),
            Panel::Watch => panels_frp::show_watch(self, ui),
        }
    }

    /// Barra superior: dry-run siempre visible e indicador
    /// del trabajo en curso.
    fn show_top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.dry_run, "Dry-run");
                ui.label("Las operaciones de escritura validan y anotan el plan sin tocar el equipo.");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    match &self.busy {
                        Some(label) => {
                            ui.spinner();
                            ui.label(format!("Trabajando: {label}…"));
                        }
                        None => {
                            ui.label("Sin trabajos en curso");
                        }
                    }
                });
            });
        });
    }

    /// Barra lateral con la lista de paneles.
    fn show_side_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("side_panel")
            .resizable(false)
            .default_size(220.0)
            .show(ui, |ui| {
                ui.heading("ALEJA Tool");
                ui.separator();
                for panel in Panel::ALL {
                    if ui
                        .selectable_label(self.panel == panel, panel.title())
                        .clicked()
                    {
                        self.panel = panel;
                    }
                }
            });
    }

    /// Registro inferior desplazable, con Limpiar y Copiar.
    fn show_log_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("log_panel")
            .resizable(true)
            .default_size(180.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Registro");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Copiar").clicked() {
                            let text = self.log.join("\n");
                            ui.ctx().copy_text(text);
                        }
                        if ui.button("Limpiar").clicked() {
                            self.log.clear();
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.monospace(line);
                        }
                    });
            });
    }
}

impl eframe::App for GuiApp {
    /// Trabajo por frame sin pintar: vaciar el canal de
    /// trabajos (líneas al registro, JOB_DONE limpia busy).
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_jobs();
    }

    /// Layout: barra superior, lateral, registro inferior y
    /// panel central según `self.panel`.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show_top_bar(ui);
        self.show_side_panel(ui);
        self.show_log_panel(ui);
        egui::CentralPanel::default().show(ui, |ui| {
            self.show_current_panel(ui);
        });
    }
}

/// Añade una línea a la salida propia de un panel,
/// descartando las más antiguas al pasar de
/// MAX_PANEL_OUTPUT_LINES. El recorte solo afecta a ese
/// panel: su salida nunca se desplaza por el truncado del
/// registro global ni por la salida de otros paneles.
fn push_panel_line(output: &mut Vec<String>, line: String) {
    output.push(line);
    if output.len() > MAX_PANEL_OUTPUT_LINES {
        let excess = output.len() - MAX_PANEL_OUTPUT_LINES;
        output.drain(..excess);
    }
}

/// Guarda que manda JOB_DONE por el canal al salir del hilo
/// del trabajo (también si el trabajo entra en pánico).
struct DoneGuard {
    tx: Sender<String>,
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(JOB_DONE.to_string());
    }
}

/// Abre la ventana principal (1100x700, renderer glow) y no
/// vuelve hasta que se cierra. `key_path` es la ruta de la
/// clave RSA del host para ADB (la resuelve main.rs con
/// AdbKey::default_path()); los trabajos la cargan dentro de
/// su hilo con AdbKey::load_or_generate.
pub fn run_gui(key_path: Option<PathBuf>) {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ALEJA Tool")
            .with_inner_size([1100.0, 700.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    if let Err(error) = eframe::run_native(
        "ALEJA Tool",
        options,
        Box::new(|_cc| Ok(Box::new(GuiApp::new(key_path)))),
    ) {
        eprintln!("GUI error: {error}");
    }
}
