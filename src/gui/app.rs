// Estado y layout de la interfaz gráfica (egui/eframe).
//
// Contrato con los módulos de paneles (panels_devices.rs,
// panels_adb.rs, panels_samsung.rs, panels_frp.rs): cada uno
// define su estado (Default) y una función show_* por panel
// que recibe (&mut GuiApp, &mut egui::Ui):
//   panels_devices: DevicesState, show_devices, show_info
//   panels_adb:     AdbState, show_adb_reboot, show_fastboot_reboot,
//   panels_samsung: SamsungState, show_mtp, show_odin_pit,
//                   show_odin_lz4, show_odin_erase_userdata,
//                   show_odin_zero_partitions
//                   (note_pit_partition_line: centinelas del job
//                   de particiones PIT -> estado del panel).
//   panels_edl:     EdlState, show_edl_sahara, show_edl_gpt
//                   (open_firehose compartido).
//   panels_edl_firehose: show_edl_read, show_edl_program,
//                   show_edl_erase.
//   panels_spd:     SpdState, show_spd_version, show_spd_fdl,
//                   show_spd_partitions, show_spd_read,
//                   show_spd_erase, show_spd_write
//   panels_mtk:     MtkState, show_mtk_brom, show_mtk_serial,
//                   show_mtk_da (run_da_chain compartido).
//   panels_mtk_seccfg: show_mtk_seccfg.
//   panels_frp:     FrpState, show_frp_at, show_frp14,
//                   show_watch
//   panels_xiaomi:  XiaomiState, show_xiaomi_device_info,
//                   show_xiaomi_anti, show_xiaomi_edl
//   panels_tested_devices: persistent lab device catalog
//
// Los trabajos largos (conectar, flashear, ...) nunca corren
// en el hilo de la UI: el panel llama a GuiApp::spawn_job,
// que lanza un hilo; el hilo manda líneas por un canal y
// GuiApp las vacía en cada frame. ADB/Fastboot se delegan a los
// ejecutables externos de platform-tools.
//
// eframe 0.37 no tiene App::update: el trabajo por frame va
// en logic() y el layout en ui().

use std::sync::mpsc::{Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::core::usb_monitor::{SelectionMemory, UsbDevice};
use crate::gui::panels_adb::AdbState;
use crate::gui::panels_devices::DevicesState;
use crate::gui::panels_edl::EdlState;
use crate::gui::panels_frp::FrpState;
use crate::gui::panels_mtk::MtkState;
use crate::gui::panels_samsung::SamsungState;
use crate::gui::panels_spd::SpdState;
use crate::gui::panels_tested_devices::TestedDevicesState;
use crate::gui::panels_xiaomi::XiaomiState;
use crate::gui::{
    panels_adb, panels_devices, panels_edl, panels_edl_firehose, panels_frp, panels_mtk,
    panels_mtk_erase, panels_mtk_seccfg, panels_samsung, panels_spd, panels_tested_devices,
    panels_xiaomi,
};
use crate::navigation::Section;

/// Paneles de la barra lateral (uno por operación del menú).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Panel {
    #[default]
    Devices,
    TestedDevices,
    Info,
    AdbReboot,
    FastbootReboot,
    Mtp,
    OdinPit,
    OdinLz4,
    OdinTar,
    OdinErase,
    OdinZeroPartitions,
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
    SpdWrite,
    MtkProcedures,
    MtkBrom,
    MtkSerial,
    MtkDa,
    MtkSeccfg,
    MtkErase,
    FrpAt,
    Frp14,
    SamsungDisableUpdates,
    Watch,
    XiaomiDeviceInfo,
    XiaomiAnti,
    XiaomiEdl,
}

impl Panel {
    /// Todos los paneles, en el orden de la barra lateral
    /// (agrupados por sección en show_side_panel).
    pub const ALL: [Panel; 35] = [
        Panel::Devices,
        Panel::TestedDevices,
        Panel::Info,
        Panel::AdbReboot,
        Panel::FastbootReboot,
        Panel::Mtp,
        Panel::OdinPit,
        Panel::OdinLz4,
        Panel::OdinTar,
        Panel::OdinErase,
        Panel::OdinZeroPartitions,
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
        Panel::SpdWrite,
        Panel::MtkProcedures,
        Panel::MtkBrom,
        Panel::MtkSerial,
        Panel::MtkDa,
        Panel::MtkSeccfg,
        Panel::MtkErase,
        Panel::FrpAt,
        Panel::Frp14,
        Panel::SamsungDisableUpdates,
        Panel::Watch,
        Panel::XiaomiDeviceInfo,
        Panel::XiaomiAnti,
        Panel::XiaomiEdl,
    ];

    /// Sección de navegación del panel (navigation.rs): la
    /// barra lateral agrupa los paneles por sección, y el
    /// menú de consola usa las mismas secciones. El panel
    /// Info queda en las secciones generales, aunque por
    /// dentro lea por módem AT en Samsung MTP.
    pub fn section(&self) -> Section {
        match self {
            Panel::Devices | Panel::TestedDevices | Panel::Info | Panel::Watch => Section::General,
            Panel::AdbReboot | Panel::FastbootReboot => Section::AdbFastboot,
            Panel::Mtp
            | Panel::OdinPit
            | Panel::OdinLz4
            | Panel::OdinTar
            | Panel::OdinErase
            | Panel::OdinZeroPartitions
            | Panel::FrpAt
            | Panel::Frp14
            | Panel::SamsungDisableUpdates => Section::Samsung,
            Panel::EdlSahara
            | Panel::EdlGpt
            | Panel::EdlRead
            | Panel::EdlProgram
            | Panel::EdlErase => Section::QualcommEdl,
            Panel::SpdVersion
            | Panel::SpdFdl
            | Panel::SpdPartitions
            | Panel::SpdRead
            | Panel::SpdErase
            | Panel::SpdWrite => Section::Spreadtrum,
            Panel::MtkProcedures
            | Panel::MtkBrom
            | Panel::MtkSerial
            | Panel::MtkDa
            | Panel::MtkSeccfg
            | Panel::MtkErase => Section::Mtk,
            Panel::XiaomiDeviceInfo | Panel::XiaomiAnti | Panel::XiaomiEdl => Section::Xiaomi,
        }
    }

    /// Título que se muestra en la barra lateral.
    pub fn title(&self) -> &'static str {
        match self {
            Panel::Devices => "Dispositivos USB",
            Panel::TestedDevices => "Tested Devices",
            Panel::Info => "Información del equipo",
            Panel::AdbReboot => "ADB: reboot e info",
            Panel::FastbootReboot => "Fastboot: reboot e info",
            Panel::Mtp => "MTP: almacenamientos",
            Panel::OdinPit => "Download/Odin: PIT",
            Panel::OdinLz4 => "Download/Odin: flashear .lz4",
            Panel::OdinTar => "Download/Odin: flashear firmware .tar",
            Panel::OdinErase => "Download/Odin: borrar datos de usuario",
            Panel::OdinZeroPartitions => "Download/Odin: limpiar particiones con ceros",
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
            Panel::SpdWrite => "Spreadtrum: escribir flash",
            Panel::MtkProcedures => "MTK: procedimientos",
            Panel::MtkBrom => "MTK: BROM + chip info",
            Panel::MtkSerial => "MTK: BROM por serie (COM)",
            Panel::MtkDa => "MTK: subir DA + flash info",
            Panel::MtkSeccfg => "MTK: seccfg",
            Panel::MtkErase => "MTK: partition manager",
            Panel::FrpAt => "FRP",
            Panel::Frp14 => "FRP Samsung 14/15",
            Panel::SamsungDisableUpdates => "Samsung: desactivar actualizaciones",
            Panel::Watch => "Vigilar conexiones",
            Panel::XiaomiDeviceInfo => "Xiaomi: estado del bootloader",
            Panel::XiaomiAnti => "Xiaomi: anti-rollback",
            Panel::XiaomiEdl => "Xiaomi: entrar a EDL",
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
    AdbReboot,
    FastbootReboot,
    Mtp,
    OdinPit,
    OdinRebootDownload,
    OdinLz4,
    OdinTar,
    OdinErase,
    OdinZeroPartitions,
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
    SpdWrite,
    MtkProcedures,
    MtkBrom,
    MtkSerial,
    MtkDa,
    MtkSeccfgRead,
    MtkSeccfgWrite,
    MtkSeccfgBackup,
    MtkErase,
    MtkRestore,
    FrpAt,
    Frp14,
    SamsungDisableUpdates,
    XiaomiDeviceInfo,
    XiaomiAnti,
    XiaomiEdl,
}

/// Selección del puerto serie Samsung en la barra superior.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PortSelection {
    /// Autodetección (comportamiento de siempre): FRP abre el
    /// único módem y Odin usa el único COM de Download.
    #[default]
    Auto,
    /// Puerto concreto, por nombre ("COM6").
    Named(String),
}

/// Resuelve la selección a un nombre de puerto concreto, o
/// None con Automático (el llamador usa autodetección).
fn resolve_port_selection(selection: &PortSelection) -> Option<String> {
    match selection {
        PortSelection::Auto => None,
        PortSelection::Named(name) => Some(name.clone()),
    }
}

/// Valida la selección contra la lista actual: un puerto
/// elegido que ya no está vuelve a Automático; lo demás
/// queda como estaba. Función pura para poder probarla sin
/// hardware.
fn validate_port_selection(
    selection: PortSelection,
    ports: &[crate::samsung::frp::SerialCandidate],
) -> PortSelection {
    match &selection {
        PortSelection::Named(name)
            if !ports
                .iter()
                .any(|port| port.port_name.eq_ignore_ascii_case(name)) =>
        {
            PortSelection::Auto
        }
        _ => selection,
    }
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
    /// Acordeones de la barra lateral: uno por sección
    /// (Section::index()), true si está abierta. Es la
    /// fuente de verdad dentro de la sesión: al pintar se
    /// pasa como `default_open` del CollapsingHeader y el
    /// clic en la cabecera actualiza el bool (ver
    /// show_side_panel). Al arrancar todas están abiertas,
    /// como antes, y la sección del panel activo nunca
    /// arranca cerrada. Entre ejecuciones no se guarda:
    /// eframe se compila sin la feature "persistence".
    pub sections_open: [bool; Section::ALL.len()],
    /// Equipos USB conectados (se refresca desde el panel
    /// de dispositivos).
    pub devices: Vec<UsbDevice>,
    /// Índice en `devices` del equipo elegido, si hay uno.
    pub selected: Option<usize>,
    /// Memoria de la selección para el hueco del reinicio
    /// (ver core::usb_monitor::SelectionMemory): cuando el
    /// equipo se reinicia a Download desaparece de la lista
    /// unos segundos y la selección se perdería; esta memoria
    /// recuerda su identidad y lo reselecciona al reaparecer.
    pub selection_memory: SelectionMemory,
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
    /// Estado de los paneles Xiaomi.
    pub xiaomi_state: XiaomiState,
    /// Catálogo persistente de dispositivos comprobados en laboratorio.
    pub tested_devices_state: TestedDevicesState,
    /// Puerto serie Samsung elegido en la barra superior
    /// (Automático por defecto); lo usan FRP por AT y el begin
    /// Odin por serie en vez de la autodetección.
    pub port_selection: PortSelection,
    /// Puertos serie Samsung presentes, refrescados en el mismo
    /// tick de 2 s que los dispositivos USB.
    pub samsung_ports: Vec<crate::samsung::frp::SerialCandidate>,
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
    /// (Devices) y estados de paneles en su Default. Todos
    /// los acordeones de la barra lateral arrancan abiertos.
    pub fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            log: Vec::new(),
            dry_run: false,
            busy: None,
            panel: Panel::default(),
            sections_open: [true; Section::ALL.len()],
            devices: Vec::new(),
            selected: None,
            selection_memory: SelectionMemory::new(),
            devices_state: DevicesState::default(),
            adb_state: AdbState::default(),
            samsung_state: SamsungState::default(),
            edl_state: EdlState::default(),
            spd_state: SpdState::default(),
            mtk_state: MtkState::default(),
            frp_state: FrpState::default(),
            xiaomi_state: XiaomiState::default(),
            tested_devices_state: TestedDevicesState::default(),
            port_selection: PortSelection::default(),
            samsung_ports: Vec::new(),
            tx,
            rx,
            job_output: None,
        }
    }

    /// El puerto serie elegido, si no es Automático.
    pub fn selected_samsung_port(&self) -> Option<String> {
        resolve_port_selection(&self.port_selection)
    }

    /// Texto del desplegable de puertos: "Automático" o la
    /// etiqueta del puerto elegido (nombre amistoso si se
    /// conoce, si no el nombre del puerto).
    pub fn port_selection_label(&self) -> String {
        match &self.port_selection {
            PortSelection::Auto => "Automático".to_string(),
            PortSelection::Named(name) => self
                .samsung_ports
                .iter()
                .find(|port| port.port_name.eq_ignore_ascii_case(name))
                .map(|port| port.display())
                .unwrap_or_else(|| name.clone()),
        }
    }

    /// Refresca la lista de puertos Samsung y, si el puerto
    /// elegido ya no está, vuelve a Automático con una línea
    /// en el registro (nunca pánico ni bloqueo). Si enumerar
    /// falla, la lista queda vacía y la selección se valida
    /// contra ella igual.
    pub fn refresh_samsung_ports(&mut self) {
        let ports = match crate::samsung::frp::find_samsung_ports() {
            Ok(ports) => ports,
            Err(_) => Vec::new(),
        };
        let validated = validate_port_selection(self.port_selection.clone(), &ports);
        if validated != self.port_selection {
            if let PortSelection::Named(name) = &self.port_selection {
                self.log_line(format!(
                    "El puerto {name} ya no está disponible; la selección de puerto vuelve a Automático."
                ));
            }
            self.port_selection = validated;
        }
        self.samsung_ports = ports;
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
            let message = format!("Ya hay un trabajo en curso ({running}); espera a que termine.");
            self.log_line(message.clone());
            let output = self.output_for_mut(target);
            output.clear();
            push_panel_line(output, message);
            return;
        }
        // Un trabajo nuevo empieza sin Stop pendiente: el
        // token se limpia al lanzar, no al terminar.
        crate::core::cancel::clear_cancel();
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
            JobOutput::AdbReboot => &mut self.adb_state.reboot_output,
            JobOutput::FastbootReboot => &mut self.adb_state.fastboot_reboot_output,
            JobOutput::Mtp => &mut self.samsung_state.mtp_output,
            JobOutput::OdinPit => &mut self.samsung_state.pit_output,
            JobOutput::OdinRebootDownload => &mut self.samsung_state.reboot_download_output,
            JobOutput::OdinLz4 => &mut self.samsung_state.lz4_output,
            JobOutput::OdinTar => &mut self.samsung_state.tar_output,
            JobOutput::OdinErase => &mut self.samsung_state.erase_output,
            JobOutput::OdinZeroPartitions => &mut self.samsung_state.partitions_output,
            JobOutput::SamsungDisableUpdates => &mut self.samsung_state.disable_updates_output,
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
            JobOutput::SpdWrite => &mut self.spd_state.write_output,
            JobOutput::MtkProcedures => &mut self.mtk_state.procedures_output,
            JobOutput::MtkBrom => &mut self.mtk_state.brom_output,
            JobOutput::MtkSerial => &mut self.mtk_state.serial_output,
            JobOutput::MtkDa => &mut self.mtk_state.da_output,
            JobOutput::MtkSeccfgRead => &mut self.mtk_state.seccfg_read_output,
            JobOutput::MtkSeccfgWrite => &mut self.mtk_state.seccfg_write_output,
            JobOutput::MtkSeccfgBackup => &mut self.mtk_state.seccfg_backup_output,
            JobOutput::MtkErase => &mut self.mtk_state.erase_output,
            JobOutput::MtkRestore => &mut self.mtk_state.restore_output,
            JobOutput::FrpAt => &mut self.frp_state.at_output,
            JobOutput::Frp14 => &mut self.frp_state.frp14_output,
            JobOutput::XiaomiDeviceInfo => &mut self.xiaomi_state.device_info_output,
            JobOutput::XiaomiAnti => &mut self.xiaomi_state.anti_output,
            JobOutput::XiaomiEdl => &mut self.xiaomi_state.edl_output,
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
            if target == JobOutput::OdinZeroPartitions {
                panels_samsung::note_pit_partition_line(&mut self.samsung_state, &line);
            }
            if matches!(
                target,
                JobOutput::MtkSeccfgRead
                    | JobOutput::MtkSeccfgWrite
                    | JobOutput::MtkSeccfgBackup
            ) {
                panels_mtk_seccfg::note_seccfg_line(&mut self.mtk_state, &line);
            }
            if matches!(
                target,
                JobOutput::MtkProcedures
                    | JobOutput::MtkDa
                    | JobOutput::MtkSeccfgRead
                    | JobOutput::MtkSeccfgWrite
                    | JobOutput::MtkSeccfgBackup
                    | JobOutput::MtkErase
                    | JobOutput::MtkRestore
            ) {
                panels_mtk::note_mtk_da_line(&mut self.mtk_state, &line);
            }
            push_panel_line(self.output_for_mut(target), line);
        }
    }

    /// Añade una línea al registro (descarta las más antiguas
    /// al pasar de MAX_LOG_LINES). Es el embudo único de todo
    /// lo que llega al panel Registro — líneas de trabajos
    /// (vía log_job_line) y mensajes directos de los paneles
    /// (app.log_line) — así que aquí mismo se escribe también
    /// al archivo de registro de la sesión (file_log): el
    /// archivo recibe exactamente las mismas líneas que la
    /// pantalla, una sola vez cada una.
    pub fn log_line(&mut self, line: String) {
        crate::core::file_log::write_global_line(&line);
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
            Panel::TestedDevices => panels_tested_devices::show_tested_devices(self, ui),
            Panel::Info => panels_devices::show_info(self, ui),
            Panel::AdbReboot => panels_adb::show_adb_reboot(self, ui),
            Panel::FastbootReboot => panels_adb::show_fastboot_reboot(self, ui),
            Panel::Mtp => panels_samsung::show_mtp(self, ui),
            Panel::OdinPit => panels_samsung::show_odin_pit(self, ui),
            Panel::OdinLz4 => panels_samsung::show_odin_lz4(self, ui),
            Panel::OdinTar => panels_samsung::show_odin_tar(self, ui),
            Panel::OdinErase => panels_samsung::show_odin_erase_userdata(self, ui),
            Panel::OdinZeroPartitions => {
                panels_samsung::show_odin_zero_partitions(self, ui)
            }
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
            Panel::SpdWrite => panels_spd::show_spd_write(self, ui),
            Panel::MtkProcedures => panels_mtk::show_mtk_procedures(self, ui),
            Panel::MtkBrom => panels_mtk::show_mtk_brom(self, ui),
            Panel::MtkSerial => panels_mtk::show_mtk_serial(self, ui),
            Panel::MtkDa => panels_mtk::show_mtk_da(self, ui),
            Panel::MtkSeccfg => panels_mtk_seccfg::show_mtk_seccfg(self, ui),
            Panel::MtkErase => panels_mtk_erase::show_mtk_erase(self, ui),
            Panel::FrpAt => panels_frp::show_frp_at(self, ui),
            Panel::Frp14 => panels_frp::show_frp14(self, ui),
            Panel::SamsungDisableUpdates => {
                panels_samsung::show_samsung_disable_updates(self, ui)
            }
            Panel::Watch => panels_frp::show_watch(self, ui),
            Panel::XiaomiDeviceInfo => panels_xiaomi::show_xiaomi_device_info(self, ui),
            Panel::XiaomiAnti => panels_xiaomi::show_xiaomi_anti(self, ui),
            Panel::XiaomiEdl => panels_xiaomi::show_xiaomi_edl(self, ui),
        }
    }

    /// Barra superior: dry-run siempre visible e indicador
    /// del trabajo en curso.
    fn show_top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top_bar").show(ui, |ui| {
            // Fila 1: selector de puerto + equipo USB elegido.
            // El desplegable se clona antes: dentro del closure
            // no se puede pedir prestado `self.samsung_ports`
            // mientras se escribe en `self.port_selection`.
            // La fila es ancha (el nombre amistoso es largo),
            // así que el dry-run y el Stop van en la fila 2.
            let ports = self.samsung_ports.clone();
            let selected_label = self.port_selection_label();
            let device_label = match self.selected.and_then(|index| self.devices.get(index)) {
                Some(device) => format!(
                    "Equipo: {} mode={}",
                    device.display_name(),
                    device.mode
                ),
                None => "Equipo: —".to_string(),
            };
            ui.horizontal(|ui| {
                ui.label("Puerto:");
                egui::ComboBox::from_id_salt("port_selector")
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.port_selection,
                            PortSelection::Auto,
                            "Automático",
                        );
                        for port in &ports {
                            ui.selectable_value(
                                &mut self.port_selection,
                                PortSelection::Named(port.port_name.clone()),
                                port.display(),
                            );
                        }
                    });
                ui.label(device_label);
            });
            // Fila 2: dry-run + Stop (como antes).
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.dry_run, "Dry-run");
                ui.label("Las operaciones de escritura validan y anotan el plan sin tocar el equipo.");
                // Clonado: el match no puede pedir prestado
                // `self.busy` mientras el botón Stop escribe en
                // el registro con `self.log_line`.
                let busy = self.busy.clone();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    match busy {
                        Some(label) => {
                            if ui.button("Stop").clicked() {
                                crate::core::cancel::request_cancel();
                                self.log_line(
                                    "Stop solicitado: el trabajo en curso se detiene en el próximo punto de control."
                                        .to_string(),
                                );
                            }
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

    /// Cambia al panel dado y abre su sección en la barra
    /// lateral, para que el destino quede visible. Lo usan
    /// los enlaces (por ejemplo, el "Método" de un registro
    /// en Tested Devices, que lleva al panel del método).
    pub fn go_to_panel(&mut self, panel: Panel) {
        self.sections_open[panel.section().index()] = true;
        self.panel = panel;
    }

    /// Barra lateral AGRUPADA por sección (navigation.rs):
    /// cada sección es un acordeón (CollapsingHeader) con
    /// sus paneles dentro, y todo el contenido va en un
    /// ScrollArea vertical para que ningún panel quede fuera
    /// de alcance. Las mismas secciones que el menú de
    /// consola.
    ///
    /// El estado abierto/cerrado vive en GuiApp
    /// (`sections_open`): se pasa como `default_open` y el
    /// clic en la cabecera invierte el bool. No se usa
    /// `.open(Some(_))`: en egui 0.37 eso ignora los clics
    /// y el acordeón dejaría de plegarse a mano. El estado
    /// implícito de egui (por Id de cabecera) existe igual
    /// por debajo, pero la fuente de verdad es el bool de
    /// GuiApp: así el acordeón sobrevive a los cambios de
    /// panel y se puede abrir por código (p. ej. al elegir
    /// un panel, su sección se marca abierta).
    fn show_side_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("side_panel")
            .resizable(false)
            .default_size(220.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.heading("ALEJA Tool");
                        ui.separator();
                        // Selector de dispositivo, visible en
                        // cualquier sección: el mismo estado que
                        // el panel de dispositivos (self.selected).
                        // Sin esto había que cambiar de sección
                        // para elegir el equipo antes de usar
                        // los demás paneles.
                        if self.devices.is_empty() {
                            ui.label("Dispositivo: ninguno conectado");
                        } else {
                            // Las filas se preparan antes, como en
                            // show_devices: mismo formato.
                            let rows: Vec<String> = self
                                .devices
                                .iter()
                                .map(|device| {
                                    let serial = device
                                        .serial_number
                                        .clone()
                                        .map(|serial| format!(" serie={serial}"))
                                        .unwrap_or_default();
                                    format!(
                                        "{:04x}:{:04x}  {}  {}{}",
                                        device.vendor_id,
                                        device.product_id,
                                        device.mode.label(),
                                        device.display_name(),
                                        serial
                                    )
                                })
                                .collect();
                            let selected_text = match self.selected.and_then(|index| rows.get(index))
                            {
                                Some(row) => row.clone(),
                                None => "Elegir dispositivo…".to_string(),
                            };
                            egui::ComboBox::from_id_salt("device_selector")
                                .selected_text(selected_text)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_value(&mut self.selected, None, "Ninguno")
                                        .changed()
                                    {
                                        // Quitar la selección es explícito:
                                        // olvidar la memoria para que el
                                        // próximo refresco no la resucite.
                                        self.selection_memory.forget();
                                    }
                                    for (index, row) in rows.iter().enumerate() {
                                        if ui
                                            .selectable_value(&mut self.selected, Some(index), row)
                                            .changed()
                                        {
                                            // El clic es la selección explícita:
                                            // se recuerda para sobrevivir al
                                            // hueco del reinicio a Download.
                                            if let Some(device) = self.devices.get(index) {
                                                self.selection_memory.remember(device.identity());
                                            }
                                        }
                                    }
                                });
                        }
                        ui.separator();
                        for section in Section::ALL {
                            let index = section.index();
                            // Cuerpo sin sangría extra: los
                            // paneles ya llevan su sangría de
                            // 12 px, como antes del acordeón.
                            let response = egui::CollapsingHeader::new(section.label())
                                .default_open(self.sections_open[index])
                                .show_unindented(ui, |ui| {
                                    for panel in Panel::ALL {
                                        if panel.section() != section {
                                            continue;
                                        }
                                        // Sangría del grupo: el panel queda
                                        // dentro de su sección.
                                        let clicked = ui
                                            .horizontal(|ui| {
                                                ui.add_space(12.0);
                                                ui.selectable_label(
                                                    self.panel == panel,
                                                    panel.title(),
                                                )
                                                .clicked()
                                            })
                                            .inner;
                                        if clicked {
                                            self.panel = panel;
                                            // El panel elegido es visible,
                                            // así que su sección queda
                                            // abierta.
                                            self.sections_open[index] = true;
                                        }
                                    }
                                });
                            if response.header_response.clicked() {
                                self.sections_open[index] = !self.sections_open[index];
                            }
                            ui.add_space(4.0);
                        }
                    });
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
    /// trabajos (líneas al registro, JOB_DONE limpia busy) y
    /// mantener la lista de dispositivos al día en TODA la
    /// app, no solo en el panel de dispositivos. Antes solo
    /// se refrescaba allí (y en Vigilar): tras un reboot a
    /// Download el equipo re-enumeraba con otro DeviceId y
    /// otro modo, y los demás paneles seguían viendo la
    /// entrada vieja en ADB ("Selected device is in mode ADB,
    /// expected Download", A505G 2026-11-19). El refresco es
    /// solo enumeración (sin abrir ningún equipo), cada 2 s,
    /// y respeta el interruptor de auto-refresco del panel de
    /// dispositivos; la selección sigue al mismo equipo por
    /// identidad (ver refresh_devices).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_jobs();
        if self.devices_state.auto_refresh {
            ctx.request_repaint_after(Duration::from_secs(2));
            let due = match self.devices_state.last_refresh {
                None => true,
                Some(last) => last.elapsed() >= Duration::from_secs(2),
            };
            if due {
                panels_devices::refresh_devices(self);
                self.refresh_samsung_ports();
                self.devices_state.last_refresh = Some(Instant::now());
            }
        }
    }

    /// Al cerrar la ventana: vaciar lo pendiente del archivo
    /// de registro de la sesión (cada línea ya hizo flush al
    /// escribirse, así que esto es solo el cierre ordenado).
    /// eframe 0.37 con backend glow: la firma lleva el
    /// contexto glow (Option<&eframe::glow::Context>).
    /// Si quedó una sesión Odin guardada para la limpieza
    /// con ceros, se suelta (drop: el COM se cierra) para no
    /// dejar el puerto abierto al cerrar la GUI. Sin
    /// end_session(): el equipo puede ya no estar y no se
    /// debe bloquear el cierre.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.samsung_state.odin_zero_session.discard();
        crate::core::file_log::flush_global_file_log();
    }

    /// Layout: barra superior, lateral, registro inferior y
    /// panel central según `self.panel`. El cuerpo central
    /// va en un ScrollArea vertical: los paneles largos
    /// (FRP 14/15, EDL, MTK, seccfg) se desplazan hasta
    /// abajo. Cada panel tiene su propio Id de scroll, así
    /// que cada uno recuerda su posición al volver a él.
    ///
    /// Los ScrollArea internos de algunos paneles (salida
    /// de jobs con max_height 220, lista de dispositivos,
    /// registro de Vigilar) siguen funcionando dentro del
    /// scroll exterior: el contenido de un ScrollArea tiene
    /// altura finita (la del viewport), así que el interno
    /// toma como mucho esa altura y desplaza por su cuenta.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show_top_bar(ui);
        self.show_side_panel(ui);
        self.show_log_panel(ui);
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(self.panel)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    self.show_current_panel(ui);
                });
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
/// vuelve hasta que se cierra.
pub fn run_gui() {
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
        Box::new(|cc| {
            super::theme::apply_github_dark(&cc.egui_ctx);
            Ok(Box::new(GuiApp::new()))
        }),
    ) {
        eprintln!("GUI error: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::Panel;
    use crate::navigation::Section;
    use std::collections::HashSet;

    /// Paneles por sección, en el orden de Panel::ALL.
    fn panels_in(section: Section) -> Vec<Panel> {
        Panel::ALL
            .iter()
            .copied()
            .filter(|panel| panel.section() == section)
            .collect()
    }

    #[test]
    fn all_panels_are_listed_exactly_once() {
        assert_eq!(Panel::ALL.len(), 35);
        let unique: HashSet<Panel> = Panel::ALL.iter().copied().collect();
        assert_eq!(unique.len(), Panel::ALL.len());
    }

    #[test]
    fn panel_titles_are_unique() {
        let titles: HashSet<&str> = Panel::ALL.iter().map(|panel| panel.title()).collect();
        assert_eq!(titles.len(), Panel::ALL.len());
    }

    #[test]
    fn panel_distribution_matches_sections() {
        // General 4, ADB/Fastboot 2, Samsung 9, Qualcomm 5,
        // Spreadtrum 6, MTK 6, Xiaomi 3 = 35.
        assert_eq!(panels_in(Section::General).len(), 4);
        assert_eq!(panels_in(Section::AdbFastboot).len(), 2);
        assert_eq!(panels_in(Section::Samsung).len(), 9);
        assert_eq!(panels_in(Section::QualcommEdl).len(), 5);
        assert_eq!(panels_in(Section::Spreadtrum).len(), 6);
        assert_eq!(panels_in(Section::Mtk).len(), 6);
        assert_eq!(panels_in(Section::Xiaomi).len(), 3);
    }

    #[test]
    fn adb_fastboot_section_holds_both_panels() {
        assert_eq!(
            panels_in(Section::AdbFastboot),
            vec![Panel::AdbReboot, Panel::FastbootReboot]
        );
    }

    #[test]
    fn frp_panel_is_titled_frp() {
        // El submódulo FRP Samsung por AT se llama "FRP" a
        // secas en la barra lateral.
        assert_eq!(Panel::FrpAt.title(), "FRP");
    }

    #[test]
    fn info_stays_in_general_sections() {
        // El panel Info queda en las secciones generales,
        // aunque por dentro lea por módem AT en Samsung MTP.
        assert_eq!(Panel::Info.section(), Section::General);
        assert_eq!(panels_in(Section::General).len(), 4);
        assert!(panels_in(Section::General).contains(&Panel::Devices));
        assert!(panels_in(Section::General).contains(&Panel::TestedDevices));
        assert!(panels_in(Section::General).contains(&Panel::Info));
        assert!(panels_in(Section::General).contains(&Panel::Watch));
    }

    #[test]
    fn xiaomi_panels_are_in_the_xiaomi_section() {
        let xiaomi = panels_in(Section::Xiaomi);
        assert_eq!(
            xiaomi,
            vec![Panel::XiaomiDeviceInfo, Panel::XiaomiAnti, Panel::XiaomiEdl,]
        );
    }

    #[test]
    fn samsung_panels_include_frp_and_odin() {
        let samsung = panels_in(Section::Samsung);
        assert!(samsung.contains(&Panel::Mtp));
        assert!(samsung.contains(&Panel::OdinPit));
        assert!(samsung.contains(&Panel::OdinLz4));
        assert!(samsung.contains(&Panel::OdinTar));
        assert!(samsung.contains(&Panel::OdinErase));
        assert!(samsung.contains(&Panel::OdinZeroPartitions));
        assert!(samsung.contains(&Panel::FrpAt));
        assert!(samsung.contains(&Panel::Frp14));
        assert!(samsung.contains(&Panel::SamsungDisableUpdates));
    }

    #[test]
    fn all_sections_open_by_default() {
        // Los acordeones de la barra lateral arrancan todos
        // abiertos, como antes, y la sección del panel
        // inicial (General, con Devices) está abierta.
        let app = super::GuiApp::new();
        assert_eq!(app.sections_open.len(), Section::ALL.len());
        assert!(app.sections_open.iter().all(|open| *open));
        assert!(app.sections_open[app.panel.section().index()]);
    }

    /// Candidato sintético para probar la selección de puerto
    /// sin hardware.
    fn port_candidate(port_name: &str) -> crate::samsung::frp::SerialCandidate {
        crate::samsung::frp::SerialCandidate {
            port_name: port_name.to_string(),
            vid: Some(0x04e8),
            pid: Some(0x685d),
            manufacturer: Some("SAMSUNG".to_string()),
            product: Some("SAMSUNG Mobile USB Modem".to_string()),
            friendly_name: Some(format!("SAMSUNG Mobile USB Modem #4 ({port_name})")),
            score: 4,
        }
    }

    /// Automático no resuelve a ningún puerto: el llamador usa
    /// autodetección, como antes.
    #[test]
    fn auto_selection_resolves_to_none() {
        assert_eq!(
            super::resolve_port_selection(&super::PortSelection::Auto),
            None
        );
    }

    /// Un puerto concreto resuelve a su nombre.
    #[test]
    fn named_selection_resolves_to_its_port() {
        assert_eq!(
            super::resolve_port_selection(&super::PortSelection::Named("COM6".to_string())),
            Some("COM6".to_string())
        );
    }

    /// El puerto elegido que sigue presente se conserva.
    #[test]
    fn validation_keeps_a_present_port() {
        let ports = vec![port_candidate("COM6")];
        assert_eq!(
            super::validate_port_selection(super::PortSelection::Named("COM6".to_string()), &ports),
            super::PortSelection::Named("COM6".to_string())
        );
    }

    /// El puerto elegido que desapareció vuelve a Automático
    /// (nunca se queda una selección huérfana).
    #[test]
    fn validation_resets_a_missing_port_to_auto() {
        let ports = vec![port_candidate("COM6")];
        assert_eq!(
            super::validate_port_selection(super::PortSelection::Named("COM9".to_string()), &ports),
            super::PortSelection::Auto
        );
        assert_eq!(
            super::validate_port_selection(super::PortSelection::Named("COM6".to_string()), &[]),
            super::PortSelection::Auto
        );
    }

    /// La barra arranca en Automático y sin puertos listados.
    #[test]
    fn port_bar_starts_in_auto() {
        let app = super::GuiApp::new();
        assert_eq!(app.port_selection, super::PortSelection::Auto);
        assert!(app.samsung_ports.is_empty());
        assert_eq!(app.selected_samsung_port(), None);
        assert_eq!(app.port_selection_label(), "Automático");
    }

    /// La etiqueta del desplegable es el nombre amistoso del
    /// puerto elegido, no el COM a secas.
    #[test]
    fn port_label_shows_friendly_name() {
        let mut app = super::GuiApp::new();
        app.samsung_ports = vec![port_candidate("COM6")];
        app.port_selection = super::PortSelection::Named("COM6".to_string());
        assert_eq!(
            app.port_selection_label(),
            "SAMSUNG Mobile USB Modem #4 (COM6)"
        );
    }
}
