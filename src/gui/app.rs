// Estado y layout de la interfaz gráfica (egui/eframe).
//
// Contrato con los módulos de paneles (panels_devices.rs,
// panels_adb.rs, panels_samsung.rs, panels_frp.rs): cada uno
// define su estado (Default) y una función show_* por panel
// que recibe (&mut GuiApp, &mut egui::Ui):
//   panels_portada:  show_portada (sin estado propio: usa
//                   el de dispositivos y el resumen del
//                   último trabajo de GuiApp).
//   panels_devices: DevicesState, show_info, show_watch
//   panels_adb:     AdbState, show_adb_reboot, show_fastboot_reboot,
//   panels_samsung: SamsungState, show_mtp, show_odin_pit,
//                   show_odin_lz4, show_odin_erase_userdata,
//                   show_odin_zero_partitions
//                   (JobEvent::PitPartition: particiones PIT
//                   del job -> estado del panel).
//   panels_edl:     EdlState, show_edl_sahara, show_edl_gpt
//                   (open_firehose compartido).
//   panels_edl_firehose: show_edl_read, show_edl_program,
//                   show_edl_erase, show_edl_rawprogram.
//   panels_spd:     SpdState, show_spd_version, show_spd_fdl,
//                   show_spd_partitions, show_spd_read,
//                   show_spd_erase, show_spd_write
//   panels_mtk:     MtkState, show_mtk_brom, show_mtk_serial,
//                   show_mtk_da (run_da_chain compartido).
//   panels_mtk_seccfg: show_mtk_seccfg.
//   panels_frp:     FrpState, show_frp14,
//                   show_watch
//   panels_xiaomi:  XiaomiState, show_xiaomi_device_info,
//                   show_xiaomi_anti, show_xiaomi_edl
//   panels_miassistant: MiAssistantState,
//                   show_mi_assistant
//   panels_iphone:  IphoneState, show_iphone_info,
//                   show_iphone_recovery, show_iphone_restore,
//                   show_iphone_dfu, show_iphone_backup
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

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::adb::device_apps::DeviceApp;
use crate::core::tested_devices::TestedDevice;
use crate::core::usb_monitor::{DeviceIdentity, DeviceMode, SelectionMemory, UsbDevice};
use crate::gui::logos::Brand;
use crate::gui::models_column::{self, SelectedModel};
use crate::gui::panels_adb::AdbState;
use crate::gui::panels_apk_manager::ApkManagerState;
use crate::gui::panels_device_apps::DeviceAppsState;
use crate::gui::panels_devices::DevicesState;
use crate::gui::panels_edl::EdlState;
use crate::gui::panels_frp::FrpAtPhase;
use crate::gui::panels_frp::FrpState;
use crate::gui::panels_huawei::HuaweiState;
use crate::gui::panels_iphone::IphoneState;
use crate::gui::panels_miassistant::MiAssistantState;
use crate::gui::panels_mtk::MtkState;
use crate::gui::panels_mtk::{SeccfgBackupRecord, SeccfgCurrentInfo};
use crate::gui::panels_mtk_seccfg::{SECCFG_BACKUP_SENTINEL, SECCFG_CURRENT_SENTINEL};
use crate::gui::panels_samsung::SamsungState;
use crate::gui::panels_spd::SpdState;
use crate::gui::panels_tested_devices::TestedDevicesState;
use crate::gui::panels_xiaomi::XiaomiState;
use crate::gui::settings::AppSettings;
use crate::gui::theme::{
    apply_theme, install_system_font, secondary_label, section_title, theme_toggle_button, Theme,
};
use crate::gui::{
    panels_adb, panels_apk_manager, panels_device_apps, panels_devices, panels_edl,
    panels_edl_firehose, panels_frp, panels_huawei, panels_iphone, panels_miassistant, panels_mtk,
    panels_mtk_erase, panels_mtk_seccfg, panels_portada, panels_samsung, panels_spd,
    panels_tested_devices, panels_xiaomi,
};
use crate::iphone::AfcEntry;
use crate::mtk::da_chain::MtkTableKind;
use crate::mtk::devices::MtkDevice;
use crate::navigation::Section;
use crate::samsung::PitEntry;

/// Equipo destino fijado al abrir una ventana de
/// confirmación (revisión profunda, ítem 4, segunda
/// defensa): la identidad estable es la misma que usa la
/// memoria de selección (`DeviceIdentity`: serie + VID;
/// el DeviceId cambia al re-enumerar y no sirve para
/// seguir al mismo equipo). El texto es el que muestra la
/// ventana, para que el operador vea a qué equipo va la
/// operación antes de confirmar.
#[derive(Clone, Debug)]
pub struct PinnedDevice {
    /// Identidad estable del equipo fijado.
    pub identity: DeviceIdentity,
    /// Texto del equipo (`UsbDevice::display()` al fijarlo).
    pub display: String,
}

/// Paneles de la interfaz (uno por operación del menú).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Panel {
    /// Portada: resumen y accesos rápidos; es el panel
    /// inicial al arrancar (tanda 5, lote 1).
    #[default]
    Portada,
    TestedDevices,
    Info,
    AdbReboot,
    FastbootReboot,
    ApkManager,
    DeviceApps,
    Mtp,
    OdinPit,
    OdinLz4,
    OdinTar,
    OdinErase,
    OdinPitAlias,
    OdinZeroPartitions,
    EdlSahara,
    EdlGpt,
    EdlRead,
    EdlProgram,
    EdlErase,
    EdlRawprogram,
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
    Frp14,
    SamsungDisableUpdates,
    SamsungAdb,
    Watch,
    XiaomiDeviceInfo,
    XiaomiAnti,
    XiaomiEdl,
    MiAssistant,
    IphoneInfo,
    IphoneRecovery,
    IphoneRestore,
    IphoneDfu,
    IphoneDiagnostics,
    IphoneApps,
    IphoneSyslog,
    IphoneBackup,
    IphoneFiles,
    IphoneReport,
    Huawei,
}

/// Evento estructurado que un job manda por el canal a la UI
/// (P1-4): sustituye al IPC por líneas de texto parseadas
/// (`log_job_line` + los `note_*_line`). Cada evento lleva
/// sus datos tipados; el texto que se ve en el registro y en
/// la salida del panel sale de `log_line()` (la misma línea
/// que antes, para que el registro no cambie ni una línea),
/// y el estado del panel se actualiza desde los datos, no
/// parseando el texto.
///
/// - `Log`: una línea de texto tal cual (el caso general:
///   casi todos los jobs solo mandan texto).
/// - `Done`: fin del trabajo; lo manda `DoneGuard` al salir
///   del hilo, también si el trabajo entra en pánico.
/// - `PitPartitionsBegin` / `PitPartition`: la lista del
///   panel de limpieza con ceros (antes, las líneas
///   "[pit-partitions-begin]" y "[pit-partition]\t...").
/// - `MtkPartitions`: nombres de la GPT/PMT leídos por la
///   cadena DA (antes, las líneas "MTK-GPT:" / "MTK-PMT:").
///   La línea de texto la sigue emitiendo la cadena por el
///   sumidero de log, así que este evento no renderiza
///   ninguna: solo actualiza la lista del desplegable.
/// - `FrpAtPhase`: fase del flujo FRP por AT (antes, las
///   líneas "[frp-at] ...").
/// - `SeccfgBackup` / `SeccfgCurrent`: copia guardada y
///   estado actual del seccfg (antes, las líneas
///   "SECCFG-BACKUP:" / "SECCFG-CURRENT:").
/// - `DeviceApps`: apps listadas por el job de listado
///   (antes, nada: el panel no tenía de dónde sacarlas).
///   Como `MtkPartitions`, no deja línea: el job ya registra
///   el conteo por el sumidero de log.
#[derive(Clone, Debug)]
pub enum JobEvent {
    /// Una línea de log.
    Log(String),
    /// Fin del trabajo (lo manda `DoneGuard`).
    Done,
    /// La lista de particiones PIT empieza de nuevo: vaciar
    /// la lista del panel antes de rellenarla (un reintento
    /// no duplica entradas).
    PitPartitionsBegin,
    /// Una partición del PIT para la lista del panel.
    PitPartition(PitEntry),
    /// Nombres de particiones de una tabla leída por la
    /// cadena DA (GPT o PMT).
    MtkPartitions {
        // La cadena lo produce y documenta el origen, pero
        // el dispatch mezcla GPT y PMT en la misma lista,
        // como antes: no se lee.
        #[allow(dead_code)]
        kind: MtkTableKind,
        names: Vec<String>,
    },
    /// Cambio de fase del flujo FRP por AT.
    FrpAtPhase(FrpAtPhase),
    /// Copia de seccfg guardada en disco.
    SeccfgBackup(SeccfgBackupRecord),
    /// Estado actual del seccfg leído del equipo.
    SeccfgCurrent(SeccfgCurrentInfo),
    /// Apps instaladas listadas por el job (panel de apps
    /// del equipo por ADB): sustituye al listado del panel.
    DeviceApps(Vec<DeviceApp>),
    /// El listado AFC empieza de nuevo: vaciar la lista del
    /// panel antes de rellenarla (un reintento no duplica
    /// entradas).
    AfcEntriesBegin,
    /// Entradas de un directorio AFC listadas por el job
    /// (panel de archivos del iPhone): sustituye al listado
    /// del panel. Como `DeviceApps`, no deja línea: el job
    /// ya registra el conteo por `send_line`.
    AfcEntries(Vec<AfcEntry>),
    /// Ruta del respaldo del PIT guardado por el flujo PIT
    /// alias FRP (7.6) en vivo: el panel la guarda en su
    /// estado para la verificación posterior.
    PitAliasBackup(PathBuf),
    /// Un intercambio del formulario manual de comandos AT
    /// (panel MTP): el comando tal como se envió y la
    /// respuesta cruda del módem. El job ya registra las
    /// líneas en el log, así que este evento no deja línea:
    /// solo alimenta el historial del panel.
    AtManualReply { command: String, reply: String },
}

impl JobEvent {
    /// Línea de texto que este evento deja en el registro y
    /// en la salida del panel, si tiene: la misma que el job
    /// mandaba antes como línea centinela. None = el evento
    /// no deja línea (`Done`, o `MtkPartitions`, cuya línea
    /// ya la emitió la cadena DA por el sumidero de log).
    pub(crate) fn log_line(&self) -> Option<String> {
        match self {
            JobEvent::Log(line) => Some(line.clone()),
            JobEvent::Done => None,
            JobEvent::PitPartitionsBegin => Some("[pit-partitions-begin]".to_string()),
            JobEvent::PitPartition(entry) => Some(format!(
                "[pit-partition]\t{}\t{}\t{}\t{}\t{}\t{}",
                entry.name,
                entry.binary_type,
                entry.device_type,
                entry.partition_id,
                entry.block_size,
                entry.block_count
            )),
            JobEvent::MtkPartitions { .. } => None,
            JobEvent::DeviceApps(_) => None,
            JobEvent::AfcEntriesBegin => None,
            JobEvent::AfcEntries(_) => None,
            JobEvent::AtManualReply { .. } => None,
            JobEvent::PitAliasBackup(path) => Some(format!("PIT alias backup: {}", path.display())),
            JobEvent::FrpAtPhase(phase) => Some(phase.log_line()),
            JobEvent::SeccfgBackup(record) => Some(format!(
                "{SECCFG_BACKUP_SENTINEL} {} | sha256={} | {} | lock={} | at=0x{:x}",
                record.path, record.sha256, record.format, record.lock, record.address
            )),
            JobEvent::SeccfgCurrent(info) => Some(format!(
                "{SECCFG_CURRENT_SENTINEL} {} | lock={} | algo={} | at=0x{:x}",
                info.format, info.lock, info.algo, info.address
            )),
        }
    }
}

/// Máximo de líneas de la salida propia de un panel: al
/// superarlo se descartan las más antiguas de ESE panel, sin
/// tocar la salida de los demás.
const MAX_PANEL_OUTPUT_LINES: usize = 2000;

/// Destino de la salida del trabajo en curso: el panel que lo
/// lanzó. Solo hay un trabajo a la vez (lo garantiza `busy`),
/// así que basta un único destino activo: cada línea del
/// trabajo va al registro global y a la salida propia de su
/// panel, y al terminar (JobEvent::Done) el destino se limpia. La
/// salida de cada panel vive en su estado (p. ej.
/// `AdbState::shell_output`), separada de `GuiApp::log`: el
/// truncado del registro global ya no puede desplazar ni
/// comerse la salida de ningún panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobOutput {
    Info,
    AdbReboot,
    FastbootReboot,
    ApkManager,
    DeviceApps,
    Mtp,
    OdinPit,
    OdinRebootDownload,
    OdinLz4,
    OdinTar,
    OdinErase,
    OdinPitAlias,
    OdinZeroPartitions,
    EdlSahara,
    EdlGpt,
    EdlRead,
    EdlProgram,
    EdlErase,
    EdlRawprogram,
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
    Frp14,
    SamsungDisableUpdates,
    SamsungAdb,
    XiaomiDeviceInfo,
    XiaomiAnti,
    XiaomiEdl,
    MiAssistant,
    IphoneInfo,
    IphoneRecovery,
    IphoneRestore,
    IphoneDfu,
    IphoneDiagnostics,
    IphoneApps,
    IphoneSyslog,
    IphoneCrash,
    IphoneBackup,
    IphoneFiles,
    IphoneReport,
    Huawei,
}

impl JobOutput {
    /// Todos los destinos, para localizar la salida de un
    /// trabajo por su etiqueta (ver job_output_for_label).
    pub const ALL: [JobOutput; 53] = [
        JobOutput::Info,
        JobOutput::AdbReboot,
        JobOutput::FastbootReboot,
        JobOutput::ApkManager,
        JobOutput::DeviceApps,
        JobOutput::Mtp,
        JobOutput::OdinPit,
        JobOutput::OdinRebootDownload,
        JobOutput::OdinLz4,
        JobOutput::OdinTar,
        JobOutput::OdinErase,
        JobOutput::OdinPitAlias,
        JobOutput::OdinZeroPartitions,
        JobOutput::EdlSahara,
        JobOutput::EdlGpt,
        JobOutput::EdlRead,
        JobOutput::EdlProgram,
        JobOutput::EdlErase,
        JobOutput::EdlRawprogram,
        JobOutput::SpdVersion,
        JobOutput::SpdFdl,
        JobOutput::SpdPartitions,
        JobOutput::SpdRead,
        JobOutput::SpdErase,
        JobOutput::SpdWrite,
        JobOutput::MtkProcedures,
        JobOutput::MtkBrom,
        JobOutput::MtkSerial,
        JobOutput::MtkDa,
        JobOutput::MtkSeccfgRead,
        JobOutput::MtkSeccfgWrite,
        JobOutput::MtkSeccfgBackup,
        JobOutput::MtkErase,
        JobOutput::MtkRestore,
        JobOutput::Frp14,
        JobOutput::SamsungDisableUpdates,
        JobOutput::SamsungAdb,
        JobOutput::XiaomiDeviceInfo,
        JobOutput::XiaomiAnti,
        JobOutput::XiaomiEdl,
        JobOutput::MiAssistant,
        JobOutput::IphoneInfo,
        JobOutput::IphoneRecovery,
        JobOutput::IphoneRestore,
        JobOutput::IphoneDfu,
        JobOutput::IphoneDiagnostics,
        JobOutput::IphoneApps,
        JobOutput::IphoneSyslog,
        JobOutput::IphoneCrash,
        JobOutput::IphoneBackup,
        JobOutput::IphoneFiles,
        JobOutput::IphoneReport,
        JobOutput::Huawei,
    ];
}

/// Resultado de un trabajo terminado, para la barra superior
/// y la Portada (tanda 5, lote 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobOutcome {
    /// La última línea decisiva es un éxito explícito.
    Ok,
    /// La última línea decisiva es un fallo.
    Error,
    /// El trabajo se detuvo por Stop del usuario.
    Cancelled,
    /// Sin línea decisiva (salida vacía o solo informativa).
    Unknown,
}

impl JobOutcome {
    /// Palabra que se muestra en la barra superior y la
    /// Portada para este resultado.
    pub fn word(&self) -> &'static str {
        match self {
            JobOutcome::Ok => "OK",
            JobOutcome::Error => "error",
            JobOutcome::Cancelled => "cancelado",
            JobOutcome::Unknown => "terminado",
        }
    }
}

/// Resumen breve del último trabajo terminado: etiqueta,
/// resultado y última línea con contenido. Lo calculan la
/// barra superior y la Portada a partir de la salida del
/// panel que lanzó el trabajo, sin tocar el contrato de
/// trabajos (spawn_job / JobEvent::Done / drain_jobs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastJobSummary {
    /// Etiqueta del trabajo (la de spawn_job).
    pub label: String,
    /// Resultado clasificado.
    pub outcome: JobOutcome,
    /// Última línea con contenido (sin la marca ">>> "),
    /// recortada para caber en una línea de la barra.
    pub detail: String,
    /// Panel cuya salida es la del trabajo, si se localizó.
    pub target: Option<JobOutput>,
}

/// Largo máximo del detalle del resumen (caracteres).
const LAST_JOB_DETAIL_MAX_CHARS: usize = 120;

/// Resume el resultado de un trabajo a partir de sus líneas
/// de salida. Función pura (sin GuiApp) para poder probarla
/// sin hardware: se recorre la salida desde el final y la
/// primera línea decisiva manda — un fallo o un Stop tardío
/// pesan más que un éxito anterior; la marca ">>> etiqueta"
/// del inicio no decide nada. El detalle es la última línea
/// con contenido que no sea la marca.
pub(crate) fn summarize_job_output(
    label: &str,
    target: Option<JobOutput>,
    lines: &[String],
) -> LastJobSummary {
    let marker = format!(">>> {label}");
    let mut outcome = JobOutcome::Unknown;
    for line in lines.iter().rev() {
        if line == &marker {
            break;
        }
        let lower = line.to_lowercase();
        if lower.contains("cancelled by user") || lower.contains("stopped by user") {
            outcome = JobOutcome::Cancelled;
            break;
        }
        match panels_devices::output_line_class(line) {
            panels_devices::OutputLineClass::Error => {
                outcome = JobOutcome::Error;
                break;
            }
            panels_devices::OutputLineClass::Ok => {
                outcome = JobOutcome::Ok;
                break;
            }
            panels_devices::OutputLineClass::Warning
            | panels_devices::OutputLineClass::Skipped
            | panels_devices::OutputLineClass::Plain => {}
        }
    }
    let detail = lines
        .iter()
        .rev()
        .find(|line| !line.trim().is_empty() && *line != &marker)
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.chars().count() > LAST_JOB_DETAIL_MAX_CHARS {
                format!(
                    "{}…",
                    trimmed
                        .chars()
                        .take(LAST_JOB_DETAIL_MAX_CHARS)
                        .collect::<String>()
                )
            } else {
                trimmed.to_string()
            }
        })
        .unwrap_or_default();
    LastJobSummary {
        label: label.to_string(),
        outcome,
        detail,
        target,
    }
}

/// Color del resultado de un trabajo según el tema: los
/// mismos pares claro/oscuro del tema (ver theme).
pub(crate) fn job_outcome_color(outcome: JobOutcome, dark_mode: bool) -> Option<egui::Color32> {
    match outcome {
        JobOutcome::Ok => Some(super::theme::ok_text_color(dark_mode)),
        JobOutcome::Error => Some(super::theme::error_text_color(dark_mode)),
        JobOutcome::Cancelled => Some(super::theme::warning_text_color(dark_mode)),
        JobOutcome::Unknown => None,
    }
}

impl Panel {
    /// Sección de navegación del panel (navigation.rs): la
    /// usa el menú de consola; la barra lateral de la GUI
    /// agrupa por destino (ver destination()), no por
    /// sección. El panel Info queda en las secciones
    /// generales, aunque por dentro lea por módem AT en
    /// Samsung MTP.
    pub fn section(&self) -> Section {
        match self {
            Panel::Portada | Panel::TestedDevices | Panel::Info | Panel::Watch => Section::General,
            Panel::AdbReboot | Panel::FastbootReboot | Panel::ApkManager | Panel::DeviceApps => {
                Section::AdbFastboot
            }
            Panel::Mtp
            | Panel::OdinPit
            | Panel::OdinLz4
            | Panel::OdinTar
            | Panel::OdinErase
            | Panel::OdinPitAlias
            | Panel::OdinZeroPartitions
            | Panel::Frp14
            | Panel::SamsungDisableUpdates
            | Panel::SamsungAdb => Section::Samsung,
            Panel::EdlSahara
            | Panel::EdlGpt
            | Panel::EdlRead
            | Panel::EdlProgram
            | Panel::EdlErase
            | Panel::EdlRawprogram => Section::QualcommEdl,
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
            Panel::XiaomiDeviceInfo | Panel::XiaomiAnti | Panel::XiaomiEdl | Panel::MiAssistant => {
                Section::Xiaomi
            }
            Panel::IphoneInfo
            | Panel::IphoneRecovery
            | Panel::IphoneRestore
            | Panel::IphoneDfu
            | Panel::IphoneDiagnostics
            | Panel::IphoneApps
            | Panel::IphoneSyslog
            | Panel::IphoneBackup
            | Panel::IphoneFiles
            | Panel::IphoneReport => Section::Iphone,
            Panel::Huawei => Section::Huawei,
        }
    }

    /// Destino de navegación del panel: la fila superior
    /// muestra destinos, no paneles. General se parte en
    /// dos (Portada, que agrupa Portada/Información/
    /// Vigilar, y Dispositivos probados); cada una de las
    /// demás secciones es un destino, así que esos paneles
    /// se resuelven por su sección. Función pura para poder
    /// probarla sin hardware.
    pub fn destination(&self) -> NavDestination {
        match self {
            Panel::Portada | Panel::Info | Panel::Watch => NavDestination::Portada,
            Panel::TestedDevices => NavDestination::TestedDevices,
            _ => match self.section() {
                Section::AdbFastboot => NavDestination::AdbFastboot,
                Section::Samsung => NavDestination::Samsung,
                Section::QualcommEdl => NavDestination::QualcommEdl,
                Section::Spreadtrum => NavDestination::Spreadtrum,
                Section::Mtk => NavDestination::Mtk,
                Section::Xiaomi => NavDestination::Xiaomi,
                Section::Iphone => NavDestination::Iphone,
                Section::Huawei => NavDestination::Huawei,
                // General no llega aquí: sus paneles están
                // cubiertos arriba (Portada y Dispositivos
                // probados). Si un panel nuevo cae en
                // General, destination() lo mandaría a
                // Portada en silencio: el test
                // destination_matches_the_destination_listing
                // _each_panel fija que cada panel va al
                // destino que lo lista, así que ese descuido
                // falla en tests, no en la GUI en ejecución.
                Section::General => NavDestination::Portada,
            },
        }
    }

    /// Título que se muestra en la barra lateral.
    pub fn title(&self) -> &'static str {
        match self {
            Panel::Portada => "Portada",
            Panel::TestedDevices => "Dispositivos probados",
            Panel::Info => "Información del equipo",
            Panel::AdbReboot => "ADB: reboot e info",
            Panel::FastbootReboot => "Fastboot: reboot e info",
            Panel::ApkManager => "APK: instalar APK/XAPK",
            Panel::DeviceApps => "Apps del equipo: backup y desinstalación",
            Panel::Mtp => "MTP: almacenamientos",
            // «Download Mode» es el panel que vuelca el PIT
            // del equipo; no confundir con «reiniciar a
            // Download Mode» (el reinicio, en consola).
            Panel::OdinPit => "Download Mode",
            Panel::OdinLz4 => "Download/Odin: flashear .lz4",
            Panel::OdinTar => "Download/Odin: flashear firmware .tar",
            Panel::OdinErase => "Download/Odin: borrar datos de usuario",
            Panel::OdinPitAlias => "Download/Odin: PIT alias FRP (7.6)",
            Panel::OdinZeroPartitions => "Download/Odin: limpiar particiones con ceros",
            Panel::EdlSahara => "EDL: handshake Sahara",
            Panel::EdlGpt => "EDL: leer GPT",
            Panel::EdlRead => "EDL: leer partición",
            Panel::EdlProgram => "EDL: programar partición",
            Panel::EdlErase => "EDL: borrar partición",
            Panel::EdlRawprogram => "EDL: flashear set rawprogram",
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
            Panel::Frp14 => "FRP Samsung 14/15",
            Panel::SamsungDisableUpdates => "Samsung: desactivar actualizaciones",
            Panel::SamsungAdb => "Samsung: ADB",
            Panel::Watch => "Vigilar conexiones",
            Panel::XiaomiDeviceInfo => "Xiaomi: estado del bootloader",
            Panel::XiaomiAnti => "Xiaomi: anti-rollback",
            Panel::XiaomiEdl => "Xiaomi: entrar a EDL",
            Panel::MiAssistant => "Xiaomi: Mi Assistant",
            Panel::IphoneInfo => "iPhone: información del equipo",
            Panel::IphoneRecovery => "iPhone: entrar/salir de Recovery",
            Panel::IphoneRestore => "iPhone: actualizar/restaurar con IPSW",
            Panel::IphoneDfu => "iPhone: DFU",
            Panel::IphoneDiagnostics => "iPhone: diagnóstico y batería",
            Panel::IphoneApps => "iPhone: aplicaciones",
            Panel::IphoneSyslog => "iPhone: log en vivo",
            Panel::IphoneBackup => "iPhone: copia de seguridad",
            Panel::IphoneFiles => "iPhone: archivos",
            Panel::IphoneReport => "iPhone: informe de verificación",
            Panel::Huawei => "Huawei: HiSilicon",
        }
    }

    /// Título corto del panel para la tira de pestañas del
    /// destino (tanda 5, lote 2): el título largo no cabe en
    /// una pestaña. Único dentro de cada destino (ver el
    /// test); el título largo sigue en el hover de la
    /// pestaña.
    pub fn tab_title(&self) -> &'static str {
        match self {
            Panel::Portada => "Portada",
            Panel::TestedDevices => "Probados",
            Panel::Info => "Información",
            Panel::AdbReboot => "ADB reboot",
            Panel::FastbootReboot => "Fastboot reboot",
            Panel::ApkManager => "APK",
            Panel::DeviceApps => "Apps",
            Panel::Mtp => "MTP",
            Panel::OdinPit => "Download Mode",
            Panel::OdinLz4 => ".lz4",
            Panel::OdinTar => "ODIN",
            Panel::OdinErase => "Borrar datos",
            Panel::OdinPitAlias => "PIT alias FRP",
            Panel::OdinZeroPartitions => "Limpiar con ceros",
            Panel::EdlSahara => "Sahara",
            Panel::EdlGpt => "GPT",
            Panel::EdlRead => "Leer partición",
            Panel::EdlProgram => "Programar",
            Panel::EdlErase => "Borrar partición",
            Panel::EdlRawprogram => "Rawprogram",
            Panel::SpdVersion => "Versión",
            Panel::SpdFdl => "FDL",
            Panel::SpdPartitions => "Particiones",
            Panel::SpdRead => "Leer flash",
            Panel::SpdErase => "Borrar flash",
            Panel::SpdWrite => "Escribir flash",
            Panel::MtkProcedures => "Procedimientos",
            Panel::MtkBrom => "BROM",
            Panel::MtkSerial => "BROM por serie",
            Panel::MtkDa => "DA",
            Panel::MtkSeccfg => "Seccfg",
            Panel::MtkErase => "Particiones",
            Panel::Frp14 => "FRP 14/15",
            Panel::SamsungDisableUpdates => "Sin actualizaciones",
            Panel::SamsungAdb => "ADB",
            Panel::Watch => "Vigilar",
            Panel::XiaomiDeviceInfo => "Bootloader",
            Panel::XiaomiAnti => "Anti-rollback",
            Panel::XiaomiEdl => "Entrar a EDL",
            Panel::MiAssistant => "Mi Assistant",
            Panel::IphoneInfo => "Información",
            Panel::IphoneRecovery => "Recovery",
            Panel::IphoneRestore => "Restore",
            Panel::IphoneDfu => "DFU",
            Panel::IphoneDiagnostics => "Diagnóstico",
            Panel::IphoneApps => "Apps",
            Panel::IphoneSyslog => "Log en vivo",
            Panel::IphoneBackup => "Copia de seguridad",
            Panel::IphoneFiles => "Archivos",
            Panel::IphoneReport => "Informe",
            Panel::Huawei => "Huawei",
        }
    }
}

/// Destino de la fila superior de pestañas: un grupo de
/// paneles que se muestra como una sola entrada. Antes la
/// barra lateral tenía 9 destinos y los paneles del
/// destino activo se cambiaban con la tira de pestañas del
/// panel central; ahora la fila superior lista los 10
/// destinos como pestañas (NavDestination::ALL) y la
/// columna 3 lista las operaciones del destino. General se
/// parte en dos destinos (Portada y Dispositivos
/// probados); cada una de las demás secciones es un
/// destino. La consola no cambia: sigue usando Section
/// (navigation.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavDestination {
    /// Portada: resumen y accesos rápidos.
    Portada,
    /// Catálogo de dispositivos probados.
    TestedDevices,
    /// ADB y Fastboot (platform-tools).
    AdbFastboot,
    /// Samsung: MTP, Download/Odin y FRP.
    Samsung,
    /// Qualcomm EDL: Sahara + Firehose.
    QualcommEdl,
    /// Spreadtrum.
    Spreadtrum,
    /// MediaTek: BROM, DA y seccfg.
    Mtk,
    /// Xiaomi: bootloader y entrada a EDL.
    Xiaomi,
    /// iPhone/iPad: información, Recovery, restore con IPSW
    /// y DFU.
    Iphone,
    /// Huawei HiSilicon: unlock bootloader, FRP, flash y
    /// backup.
    Huawei,
}

impl NavDestination {
    /// Todos los destinos, en el orden de la fila superior
    /// de pestañas.
    pub const ALL: [NavDestination; 10] = [
        NavDestination::Portada,
        NavDestination::TestedDevices,
        NavDestination::AdbFastboot,
        NavDestination::Samsung,
        NavDestination::QualcommEdl,
        NavDestination::Spreadtrum,
        NavDestination::Mtk,
        NavDestination::Xiaomi,
        NavDestination::Iphone,
        NavDestination::Huawei,
    ];

    /// Etiqueta larga del destino: la muestran la cabecera
    /// de operaciones y la columna de modelos.
    pub fn label(&self) -> &'static str {
        match self {
            NavDestination::Portada => "Portada",
            NavDestination::TestedDevices => "Dispositivos probados",
            NavDestination::AdbFastboot => "ADB / Fastboot",
            NavDestination::Samsung => "Samsung",
            NavDestination::QualcommEdl => "Qualcomm (EDL)",
            NavDestination::Spreadtrum => "Spreadtrum",
            NavDestination::Mtk => "MTK",
            NavDestination::Xiaomi => "Xiaomi",
            NavDestination::Iphone => "iPhone",
            NavDestination::Huawei => "Huawei",
        }
    }

    /// Etiqueta corta del destino para las pestañas de la
    /// fila superior: «Dispositivos probados» no cabe como
    /// pestaña (se acorta a «Probados», como el tab_title
    /// del panel) y «Qualcomm (EDL)» a «Qualcomm».
    pub fn tab_label(&self) -> &'static str {
        match self {
            NavDestination::Portada => "Portada",
            NavDestination::TestedDevices => "Probados",
            NavDestination::AdbFastboot => "ADB / Fastboot",
            NavDestination::Samsung => "Samsung",
            NavDestination::QualcommEdl => "Qualcomm",
            NavDestination::Spreadtrum => "Spreadtrum",
            NavDestination::Mtk => "MTK",
            NavDestination::Xiaomi => "Xiaomi",
            NavDestination::Iphone => "iPhone",
            NavDestination::Huawei => "Huawei",
        }
    }

    /// Marca con logo (tarjeta «Marcas» de la Portada), si
    /// el destino es de una marca (Samsung, Qualcomm,
    /// Spreadtrum/Unisoc, MTK/MediaTek, Xiaomi,
    /// ADB-Fastboot/Android). Los demás destinos no tienen
    /// logo y muestran solo su etiqueta.
    ///
    /// Sin llamador en la GUI desde que los destinos pasaron
    /// a las pestañas de la fila superior (la Portada itera
    /// Brand directamente): se conserva porque documenta el
    /// mapeo destino → marca y la síntesis de la revisión
    /// lo deja fuera de cambios.
    #[allow(dead_code)]
    pub fn brand(&self) -> Option<Brand> {
        match self {
            NavDestination::Samsung => Some(Brand::Samsung),
            NavDestination::QualcommEdl => Some(Brand::Qualcomm),
            NavDestination::Spreadtrum => Some(Brand::Unisoc),
            NavDestination::Mtk => Some(Brand::MediaTek),
            NavDestination::Xiaomi => Some(Brand::Xiaomi),
            NavDestination::AdbFastboot => Some(Brand::Android),
            _ => None,
        }
    }

    /// Paneles del destino, en el orden de la tira de
    /// pestañas. El primero es el panel de entrada: al
    /// elegir el destino desde otro se abre ese panel.
    pub fn panels(&self) -> &'static [Panel] {
        match self {
            NavDestination::Portada => &[Panel::Portada, Panel::Info, Panel::Watch],
            NavDestination::TestedDevices => &[Panel::TestedDevices],
            NavDestination::AdbFastboot => &[
                Panel::AdbReboot,
                Panel::FastbootReboot,
                Panel::ApkManager,
                Panel::DeviceApps,
            ],
            NavDestination::Samsung => &[
                Panel::Mtp,
                Panel::OdinPit,
                Panel::OdinLz4,
                Panel::OdinTar,
                Panel::OdinErase,
                Panel::OdinPitAlias,
                Panel::OdinZeroPartitions,
                Panel::Frp14,
                Panel::SamsungDisableUpdates,
                Panel::SamsungAdb,
            ],
            NavDestination::QualcommEdl => &[
                Panel::EdlSahara,
                Panel::EdlGpt,
                Panel::EdlRead,
                Panel::EdlProgram,
                Panel::EdlErase,
                Panel::EdlRawprogram,
            ],
            NavDestination::Spreadtrum => &[
                Panel::SpdVersion,
                Panel::SpdFdl,
                Panel::SpdPartitions,
                Panel::SpdRead,
                Panel::SpdErase,
                Panel::SpdWrite,
            ],
            NavDestination::Mtk => &[
                Panel::MtkProcedures,
                Panel::MtkBrom,
                Panel::MtkSerial,
                Panel::MtkDa,
                Panel::MtkSeccfg,
                Panel::MtkErase,
            ],
            NavDestination::Xiaomi => &[
                Panel::XiaomiDeviceInfo,
                Panel::XiaomiAnti,
                Panel::XiaomiEdl,
                Panel::MiAssistant,
            ],
            NavDestination::Iphone => &[
                Panel::IphoneInfo,
                Panel::IphoneRecovery,
                Panel::IphoneRestore,
                Panel::IphoneDfu,
                Panel::IphoneDiagnostics,
                Panel::IphoneApps,
                Panel::IphoneSyslog,
                Panel::IphoneBackup,
                Panel::IphoneFiles,
                Panel::IphoneReport,
            ],
            NavDestination::Huawei => &[Panel::Huawei],
        }
    }

    /// Panel de entrada del destino (el primero de panels()).
    pub fn entry_panel(&self) -> Panel {
        self.panels()[0]
    }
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
    /// Etiqueta del trabajo en curso, si hay uno.
    pub busy: Option<String>,
    /// Panel visible (su destino manda en las columnas 2
    /// y 3; su operación se muestra en la columna 3).
    pub panel: Panel,
    /// Modelo elegido en la columna 2 (código de
    /// tested-devices.json o de mtk-devices.json). Solo
    /// contexto: las operaciones son las del destino, no
    /// dependen del modelo. Se limpia al cambiar de
    /// destino (ver go_to_panel).
    pub selected_model: Option<SelectedModel>,
    /// Filtro de texto rápido de la columna de modelos
    /// (código, nombre o chipset); vacío = sin filtrar.
    pub models_filter: String,
    /// La columna de modelos está desplegada (interruptor
    /// de la cabecera de operaciones). Es la visibilidad
    /// efectiva (ver col2_visible): en destinos sin
    /// catálogo la columna muestra la nota de que no hay
    /// modelos, no desaparece.
    pub models_column_open: bool,
    /// La columna de salida está desplegada (interruptor de
    /// la cabecera de operaciones).
    pub output_column_open: bool,
    /// Catálogo de probados (tested-devices.json
    /// embebido): modelos de la columna 2 en Samsung y
    /// en Dispositivos probados.
    pub tested_catalog: Vec<TestedDevice>,
    /// Catálogo MTK (mtk-devices.json embebido): modelos
    /// de la columna 2 en MTK, Xiaomi y Samsung.
    pub mtk_catalog: Vec<MtkDevice>,
    /// Tema de la interfaz (claro/oscuro). Se aplica al
    /// arrancar desde aleja-settings.json y se persiste al
    /// cambiarlo con el conmutador de la barra superior.
    pub theme: Theme,
    /// Interruptor global de ADB (botón "ADB" de la barra
    /// superior): con ADB apagado, ningún adb.exe se lanza
    /// en todo el programa (la puerta está en adb::cli::run).
    /// Se aplica al arrancar desde aleja-settings.json y se
    /// persiste al cambiarlo con el botón.
    pub adb_enabled: bool,
    /// Caché de texturas de logos de marca, por marca y tema
    /// (ver gui::logos::GuiApp::brand_texture). Es pub(crate)
    /// porque la caché la gestiona logos.rs, módulo hermano.
    pub(crate) logos: HashMap<(Brand, Theme), Option<egui::TextureHandle>>,
    /// Equipos USB conectados (se refresca cada 2 s desde
    /// logic() y a mano con el chip de la barra superior).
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
    /// Estado del panel APK manager.
    pub apk_manager_state: ApkManagerState,
    /// Estado del panel de apps del equipo por ADB.
    pub device_apps_state: DeviceAppsState,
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
    /// Estado del panel Mi Assistant.
    pub miassistant_state: MiAssistantState,
    /// Estado de los paneles iPhone.
    pub iphone_state: IphoneState,
    /// Estado del panel Huawei.
    pub huawei_state: HuaweiState,
    /// Catálogo persistente de dispositivos comprobados en laboratorio.
    pub tested_devices_state: TestedDevicesState,
    /// Puerto serie Samsung elegido en la barra superior
    /// (Automático por defecto); lo usan FRP por AT y el begin
    /// Odin por serie en vez de la autodetección.
    pub port_selection: PortSelection,
    /// Puertos serie Samsung presentes, refrescados en el mismo
    /// tick de 2 s que los dispositivos USB.
    pub samsung_ports: Vec<crate::samsung::frp::SerialCandidate>,
    /// Equipo destino fijado al abrir la ventana de
    /// confirmación que esté abierta (revisión profunda,
    /// ítem 4: las confirmaciones no eran modales y el
    /// equipo se re-resolvía al confirmar, así que cambiar
    /// de equipo detrás de la ventana flasheaba el equipo
    /// nuevo, no el validado). None = ninguna confirmación
    /// abierta, o la abierta se abrió sin equipo: en MTK el
    /// job espera a que aparezca el puerto, así que no hay
    /// equipo que fijar. Solo puede haber una confirmación
    /// abierta a la vez (el modal bloquea el resto de la UI),
    /// así que basta un solo hueco; se fija al abrir y se
    /// olvida al cerrar la ventana.
    pub confirm_device: Option<PinnedDevice>,
    /// Extremo emisor del canal de trabajos (se clona uno
    /// por trabajo; el receptor se vacía en logic()).
    tx: Sender<JobEvent>,
    /// Extremo receptor del canal de trabajos.
    rx: Receiver<JobEvent>,
    /// Panel destino de las líneas del trabajo en curso (None
    /// si no hay trabajo): su salida propia recibe cada línea
    /// además del registro global.
    job_output: Option<JobOutput>,
    /// Resumen del último trabajo terminado (etiqueta +
    /// resultado + última línea), para la barra superior y
    /// la Portada. Lo calcula la barra superior al detectar
    /// que el trabajo terminó, desde la salida de su panel:
    /// el contrato de trabajos no se toca (tanda 5, lote 1).
    pub(crate) last_job_summary: Option<LastJobSummary>,
    /// Etiqueta del trabajo en curso la última vez que la
    /// barra superior lo vio: sirve para detectar su fin
    /// (ocupado -> libre) sin tocar drain_jobs.
    last_seen_busy: Option<String>,
    /// Destino del trabajo en curso la última vez que la
    /// barra superior lo vio (el de `job_output` mientras
    /// estaba ocupado): al terminar, el resumen se calcula
    /// contra ese buffer directamente, sin depender de la
    /// marca ">>> etiqueta" (que push_panel_line recorta
    /// por delante en salidas de más de 2000 líneas).
    last_seen_busy_target: Option<JobOutput>,
}

impl GuiApp {
    /// Crea la app: canal de trabajos, panel inicial
    /// (Portada) y estados de paneles en su Default.
    pub fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            busy: None,
            panel: Panel::default(),
            selected_model: None,
            models_filter: String::new(),
            models_column_open: true,
            output_column_open: true,
            tested_catalog: crate::core::tested_devices::load_embedded().unwrap_or_default(),
            mtk_catalog: crate::mtk::devices::embedded_devices(),
            theme: Theme::default(),
            adb_enabled: true,
            logos: HashMap::new(),
            devices: Vec::new(),
            selected: None,
            selection_memory: SelectionMemory::new(),
            devices_state: DevicesState::default(),
            adb_state: AdbState::default(),
            apk_manager_state: ApkManagerState::default(),
            device_apps_state: DeviceAppsState::default(),
            samsung_state: SamsungState::default(),
            edl_state: EdlState::default(),
            spd_state: SpdState::default(),
            mtk_state: MtkState::default(),
            frp_state: FrpState::default(),
            xiaomi_state: XiaomiState::default(),
            miassistant_state: MiAssistantState::default(),
            iphone_state: IphoneState::default(),
            huawei_state: HuaweiState::default(),
            tested_devices_state: TestedDevicesState::default(),
            port_selection: PortSelection::default(),
            samsung_ports: Vec::new(),
            confirm_device: None,
            tx,
            rx,
            job_output: None,
            last_job_summary: None,
            last_seen_busy: None,
            last_seen_busy_target: None,
        }
    }

    /// El puerto serie elegido, si no es Automático.
    pub fn selected_samsung_port(&self) -> Option<String> {
        resolve_port_selection(&self.port_selection)
    }

    /// Fija el equipo destino de la confirmación que se
    /// abre: se llama en el clic que abre la ventana, con
    /// el equipo ya validado. None = la confirmación se
    /// abre sin equipo (MTK: el job espera a que aparezca
    /// el puerto); en ese caso al confirmar no hay nada
    /// que comparar y se acepta lo que haya seleccionado.
    pub fn pin_confirm_device(&mut self, device: Option<&UsbDevice>) {
        self.confirm_device = device.map(|device| PinnedDevice {
            identity: device.identity(),
            display: device.display(),
        });
    }

    /// Olvida el equipo fijado: se llama al cerrar la
    /// ventana de confirmación (confirmada, cancelada o
    /// cerrada con Esc/fondo), para que un pin viejo no
    /// sobreviva a la siguiente confirmación.
    pub fn clear_confirm_device(&mut self) {
        self.confirm_device = None;
    }

    /// Texto del equipo fijado para la ventana de
    /// confirmación: el equipo destino, no la selección
    /// actual (que es justo lo que puede haber cambiado).
    pub fn confirm_device_label(&self) -> String {
        match &self.confirm_device {
            Some(pinned) => format!("Device: {}", pinned.display),
            None => {
                "Device: none selected yet — the job waits for the device to appear.".to_string()
            }
        }
    }

    /// Resuelve el equipo seleccionado exigiendo que siga
    /// siendo el fijado al abrir la ventana de
    /// confirmación, y que esté en el modo dado. Si la
    /// selección cambió (u otro equipo ocupa su lugar),
    /// devuelve un error y NO se ejecuta nada: el llamador
    /// lo muestra en el panel y la operación se cancela.
    /// Sin equipo fijado se comporta como la resolución
    /// de siempre (solo exige equipo + modo).
    pub fn resolve_pinned_device_in_mode(&self, mode: DeviceMode) -> Result<UsbDevice, String> {
        match self.resolve_pinned_device_in_modes(&[mode])? {
            Some(device) => Ok(device),
            None => Err(
                "No device selected: select the connected device in the Devices panel. Mode changes may re-enumerate it."
                    .to_string(),
            ),
        }
    }

    /// Como `resolve_pinned_device_in_mode`, con varios
    /// modos aceptados y el equipo como Option (MTK: sin
    /// equipo seleccionado el job espera a que aparezca
    /// el puerto; si se fijó uno al abrir, tiene que
    /// seguir siendo ese).
    pub fn resolve_pinned_device_in_modes(
        &self,
        modes: &[DeviceMode],
    ) -> Result<Option<UsbDevice>, String> {
        let current = panels_devices::selected_device(self);
        if let Some(pinned) = &self.confirm_device {
            match &current {
                Some(device) => {
                    if device.identity() != pinned.identity {
                        return Err(format!(
                            "The selected device changed while the confirmation was open (was {}, now {}). Nothing was executed: confirm again for the new device.",
                            pinned.display,
                            device.display()
                        ));
                    }
                }
                None => {
                    return Err(format!(
                        "The device ({}) is no longer selected. Nothing was executed: select the device again and confirm.",
                        pinned.display
                    ));
                }
            }
        }
        if let Some(device) = &current {
            if !modes.contains(&device.mode) {
                let wanted: Vec<&str> = modes.iter().map(|mode| mode.label()).collect();
                return Err(format!(
                    "Selected device is in mode {} ({}), expected one of {}.",
                    device.mode.label(),
                    device.display(),
                    wanted.join(", ")
                ));
            }
        }
        Ok(current)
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
        job: impl FnOnce(Sender<JobEvent>) + Send + 'static,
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
        crate::core::file_log::clear_global_log_tail();
        self.log_job_event(JobEvent::Log(format!(">>> {label}")));
        let tx = self.tx.clone();
        thread::spawn(move || {
            // El guarda manda JobEvent::Done al salir del hilo,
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
            JobOutput::ApkManager => &mut self.apk_manager_state.output,
            JobOutput::DeviceApps => &mut self.device_apps_state.output,
            JobOutput::Mtp => &mut self.samsung_state.mtp_output,
            JobOutput::OdinPit => &mut self.samsung_state.pit_output,
            JobOutput::OdinRebootDownload => &mut self.samsung_state.reboot_download_output,
            JobOutput::OdinLz4 => &mut self.samsung_state.lz4_output,
            JobOutput::OdinTar => &mut self.samsung_state.tar_output,
            JobOutput::OdinErase => &mut self.samsung_state.erase_output,
            JobOutput::OdinPitAlias => &mut self.samsung_state.pit_alias_output,
            JobOutput::OdinZeroPartitions => &mut self.samsung_state.partitions_output,
            JobOutput::SamsungDisableUpdates => &mut self.samsung_state.disable_updates_output,
            JobOutput::SamsungAdb => &mut self.samsung_state.adb_output,
            JobOutput::EdlSahara => &mut self.edl_state.hello_output,
            JobOutput::EdlGpt => &mut self.edl_state.gpt_output,
            JobOutput::EdlRead => &mut self.edl_state.read_output,
            JobOutput::EdlProgram => &mut self.edl_state.program_output,
            JobOutput::EdlErase => &mut self.edl_state.erase_output,
            JobOutput::EdlRawprogram => &mut self.edl_state.rawprogram_output,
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
            JobOutput::MtkSeccfgRead | JobOutput::MtkSeccfgWrite | JobOutput::MtkSeccfgBackup => {
                &mut self.mtk_state.seccfg_output
            }
            JobOutput::MtkErase => &mut self.mtk_state.erase_output,
            JobOutput::MtkRestore => &mut self.mtk_state.restore_output,
            JobOutput::Frp14 => &mut self.frp_state.frp14_output,
            JobOutput::XiaomiDeviceInfo => &mut self.xiaomi_state.device_info_output,
            JobOutput::XiaomiAnti => &mut self.xiaomi_state.anti_output,
            JobOutput::XiaomiEdl => &mut self.xiaomi_state.edl_output,
            JobOutput::MiAssistant => &mut self.miassistant_state.output,
            JobOutput::IphoneInfo => &mut self.iphone_state.info_output,
            JobOutput::IphoneRecovery => &mut self.iphone_state.recovery_output,
            JobOutput::IphoneRestore => &mut self.iphone_state.restore_output,
            JobOutput::IphoneDfu => &mut self.iphone_state.dfu_output,
            JobOutput::IphoneDiagnostics => &mut self.iphone_state.diagnostics_output,
            JobOutput::IphoneApps => &mut self.iphone_state.apps_output,
            JobOutput::IphoneSyslog => &mut self.iphone_state.syslog_output,
            JobOutput::IphoneCrash => &mut self.iphone_state.crash_output,
            JobOutput::IphoneBackup => &mut self.iphone_state.backup_output,
            JobOutput::IphoneFiles => &mut self.iphone_state.afc_output,
            JobOutput::IphoneReport => &mut self.iphone_state.report_output,
            JobOutput::Huawei => &mut self.huawei_state.output,
        }
    }

    /// Buffer de salida propia del panel indicado (solo
    /// lectura): el espejo de output_for_mut para la barra
    /// superior y la Portada, que leen la salida del último
    /// trabajo sin tocar el contrato de trabajos. Los dos
    /// deben apuntar al mismo buffer (ver el test
    /// output_for_matches_output_for_mut).
    fn output_for(&self, target: JobOutput) -> &Vec<String> {
        match target {
            JobOutput::Info => &self.devices_state.info_output,
            JobOutput::AdbReboot => &self.adb_state.reboot_output,
            JobOutput::FastbootReboot => &self.adb_state.fastboot_reboot_output,
            JobOutput::ApkManager => &self.apk_manager_state.output,
            JobOutput::DeviceApps => &self.device_apps_state.output,
            JobOutput::Mtp => &self.samsung_state.mtp_output,
            JobOutput::OdinPit => &self.samsung_state.pit_output,
            JobOutput::OdinRebootDownload => &self.samsung_state.reboot_download_output,
            JobOutput::OdinLz4 => &self.samsung_state.lz4_output,
            JobOutput::OdinTar => &self.samsung_state.tar_output,
            JobOutput::OdinErase => &self.samsung_state.erase_output,
            JobOutput::OdinPitAlias => &self.samsung_state.pit_alias_output,
            JobOutput::OdinZeroPartitions => &self.samsung_state.partitions_output,
            JobOutput::SamsungDisableUpdates => &self.samsung_state.disable_updates_output,
            JobOutput::SamsungAdb => &self.samsung_state.adb_output,
            JobOutput::EdlSahara => &self.edl_state.hello_output,
            JobOutput::EdlGpt => &self.edl_state.gpt_output,
            JobOutput::EdlRead => &self.edl_state.read_output,
            JobOutput::EdlProgram => &self.edl_state.program_output,
            JobOutput::EdlErase => &self.edl_state.erase_output,
            JobOutput::EdlRawprogram => &self.edl_state.rawprogram_output,
            JobOutput::SpdVersion => &self.spd_state.version_output,
            JobOutput::SpdFdl => &self.spd_state.fdl_output,
            JobOutput::SpdPartitions => &self.spd_state.partitions_output,
            JobOutput::SpdRead => &self.spd_state.read_output,
            JobOutput::SpdErase => &self.spd_state.erase_output,
            JobOutput::SpdWrite => &self.spd_state.write_output,
            JobOutput::MtkProcedures => &self.mtk_state.procedures_output,
            JobOutput::MtkBrom => &self.mtk_state.brom_output,
            JobOutput::MtkSerial => &self.mtk_state.serial_output,
            JobOutput::MtkDa => &self.mtk_state.da_output,
            JobOutput::MtkSeccfgRead | JobOutput::MtkSeccfgWrite | JobOutput::MtkSeccfgBackup => {
                &self.mtk_state.seccfg_output
            }
            JobOutput::MtkErase => &self.mtk_state.erase_output,
            JobOutput::MtkRestore => &self.mtk_state.restore_output,
            JobOutput::Frp14 => &self.frp_state.frp14_output,
            JobOutput::XiaomiDeviceInfo => &self.xiaomi_state.device_info_output,
            JobOutput::XiaomiAnti => &self.xiaomi_state.anti_output,
            JobOutput::XiaomiEdl => &self.xiaomi_state.edl_output,
            JobOutput::MiAssistant => &self.miassistant_state.output,
            JobOutput::IphoneInfo => &self.iphone_state.info_output,
            JobOutput::IphoneRecovery => &self.iphone_state.recovery_output,
            JobOutput::IphoneRestore => &self.iphone_state.restore_output,
            JobOutput::IphoneDfu => &self.iphone_state.dfu_output,
            JobOutput::IphoneDiagnostics => &self.iphone_state.diagnostics_output,
            JobOutput::IphoneApps => &self.iphone_state.apps_output,
            JobOutput::IphoneSyslog => &self.iphone_state.syslog_output,
            JobOutput::IphoneCrash => &self.iphone_state.crash_output,
            JobOutput::IphoneBackup => &self.iphone_state.backup_output,
            JobOutput::IphoneFiles => &self.iphone_state.afc_output,
            JobOutput::IphoneReport => &self.iphone_state.report_output,
            JobOutput::Huawei => &self.huawei_state.output,
        }
    }

    /// Localiza la salida del trabajo con esta etiqueta:
    /// spawn_job deja como primera línea de la salida de su
    /// panel ">>> {etiqueta}", así que el panel se encuentra
    /// por esa marca. Las etiquetas de spawn_job son únicas
    /// por panel, así que la marca no es ambigua; si la
    /// salida se vació entre medias (otro trabajo del mismo
    /// panel), no hay nada que resumir.
    pub(crate) fn job_output_for_label(&self, label: &str) -> Option<(JobOutput, &Vec<String>)> {
        let marker = format!(">>> {label}");
        for target in JobOutput::ALL {
            let output = self.output_for(target);
            if output.first().is_some_and(|line| line == &marker) {
                return Some((target, output));
            }
        }
        None
    }

    /// Registra un evento de un job: su línea de texto va al
    /// archivo de registro de la sesión y, si hay un trabajo
    /// en curso, a la salida propia de su panel; sus datos
    /// estructurados actualizan el estado del panel que los
    /// usa. Es el sustituto de `log_job_line` + los
    /// `note_*_line` (P1-4): antes, el estado se sacaba
    /// parseando el texto; ahora viaja tipado en el evento y
    /// la línea solo se registra. El destino es el del trabajo
    /// en curso (lo fija spawn_job): cada evento se aplica
    /// solo si su panel es el que lanzó el trabajo, con los
    /// mismos destinos que tenía cada `note_*_line`.
    fn log_job_event(&mut self, event: JobEvent) {
        let target = self.job_output;
        if let Some(line) = event.log_line() {
            self.log_line(line.clone());
            if let Some(target) = target {
                push_panel_line(self.output_for_mut(target), line);
            }
        }
        if let Some(target) = target {
            self.apply_job_event(target, &event);
        }
    }

    /// Actualiza el estado del panel desde los datos de un
    /// evento de job (P1-4): la parte estructurada de
    /// log_job_event, separada del registro de la línea para
    /// poder probarla sin escribir en el archivo de sesión.
    /// Cada evento se aplica solo si su panel es el que lanzó
    /// el trabajo, con los mismos destinos que tenía cada
    /// `note_*_line`.
    fn apply_job_event(&mut self, target: JobOutput, event: &JobEvent) {
        match event {
            JobEvent::FrpAtPhase(phase) if target == JobOutput::Mtp => {
                panels_frp::apply_frp_at_phase(&mut self.frp_state, phase);
            }
            JobEvent::PitPartitionsBegin if target == JobOutput::OdinZeroPartitions => {
                self.samsung_state.pit_partitions.clear();
                self.samsung_state.pit_selected.clear();
            }
            JobEvent::PitPartition(entry) if target == JobOutput::OdinZeroPartitions => {
                self.samsung_state.pit_partitions.push(entry.clone());
                self.samsung_state.pit_selected.push(false);
            }
            JobEvent::MtkPartitions { names, .. }
                if matches!(
                    target,
                    JobOutput::MtkProcedures
                        | JobOutput::MtkDa
                        | JobOutput::MtkSeccfgRead
                        | JobOutput::MtkSeccfgWrite
                        | JobOutput::MtkSeccfgBackup
                        | JobOutput::MtkErase
                        | JobOutput::MtkRestore
                ) =>
            {
                if !names.is_empty() {
                    self.mtk_state.gpt_partition_names = names.clone();
                }
            }
            JobEvent::SeccfgBackup(record)
                if matches!(
                    target,
                    JobOutput::MtkSeccfgRead
                        | JobOutput::MtkSeccfgWrite
                        | JobOutput::MtkSeccfgBackup
                ) =>
            {
                self.mtk_state.seccfg_backup = Some(record.clone());
            }
            JobEvent::SeccfgCurrent(info)
                if matches!(
                    target,
                    JobOutput::MtkSeccfgRead
                        | JobOutput::MtkSeccfgWrite
                        | JobOutput::MtkSeccfgBackup
                ) =>
            {
                self.mtk_state.seccfg_current = Some(info.clone());
            }
            JobEvent::DeviceApps(apps) if target == JobOutput::DeviceApps => {
                self.device_apps_state.apps = apps.clone();
            }
            JobEvent::AfcEntriesBegin if target == JobOutput::IphoneFiles => {
                self.iphone_state.afc_entries.clear();
                self.iphone_state.afc_selected = None;
            }
            JobEvent::AfcEntries(entries) if target == JobOutput::IphoneFiles => {
                self.iphone_state.afc_entries = entries.clone();
                self.iphone_state.afc_selected = None;
            }
            JobEvent::PitAliasBackup(path) if target == JobOutput::OdinPitAlias => {
                self.samsung_state.pit_alias_backup = Some(path.clone());
            }
            JobEvent::AtManualReply { command, reply } if target == JobOutput::Mtp => {
                self.samsung_state.at_manual_history.push(
                    crate::samsung::at_manual::AtManualEntry {
                        command: command.clone(),
                        reply: reply.clone(),
                    },
                );
            }
            _ => {}
        }
    }

    /// Escribe una línea al archivo de registro de la sesión
    /// (file_log). Es el embudo único de todo lo que se
    /// registra — líneas de trabajos (vía log_job_event) y
    /// mensajes directos de los paneles (app.log_line) — así
    /// que el archivo recibe cada línea una sola vez. El
    /// panel Registro inferior ya no existe (quitado
    /// 2026-11-23: el registro vive en los archivos de log);
    /// cada panel muestra su propia salida.
    pub fn log_line(&mut self, line: String) {
        crate::core::file_log::write_global_line(&line);
    }

    /// ¿Hay un trabajo en curso?
    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    /// Vacía el canal de trabajos: cada evento va al registro
    /// y a la salida propia de su panel, y JobEvent::Done
    /// limpia `busy` y el destino. Se llama desde logic(),
    /// una vez por frame.
    fn drain_jobs(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            if matches!(event, JobEvent::Done) {
                self.busy = None;
                self.job_output = None;
            } else {
                self.log_job_event(event);
            }
        }
    }

    /// Muestra el panel central según `self.panel`.
    fn show_current_panel(&mut self, ui: &mut egui::Ui) {
        match self.panel {
            Panel::Portada => panels_portada::show_portada(self, ui),
            Panel::TestedDevices => panels_tested_devices::show_tested_devices(self, ui),
            Panel::Info => panels_devices::show_info(self, ui),
            Panel::AdbReboot => panels_adb::show_adb_reboot(self, ui),
            Panel::FastbootReboot => panels_adb::show_fastboot_reboot(self, ui),
            Panel::ApkManager => panels_apk_manager::show_apk_manager(self, ui),
            Panel::DeviceApps => panels_device_apps::show_device_apps(self, ui),
            Panel::Mtp => panels_samsung::show_mtp(self, ui),
            Panel::OdinPit => panels_samsung::show_odin_pit(self, ui),
            Panel::OdinLz4 => panels_samsung::show_odin_lz4(self, ui),
            Panel::OdinTar => panels_samsung::show_odin_tar(self, ui),
            Panel::OdinErase => panels_samsung::show_odin_erase_userdata(self, ui),
            Panel::OdinPitAlias => panels_samsung::show_odin_pit_alias(self, ui),
            Panel::OdinZeroPartitions => panels_samsung::show_odin_zero_partitions(self, ui),
            Panel::EdlSahara => panels_edl::show_edl_sahara(self, ui),
            Panel::EdlGpt => panels_edl::show_edl_gpt(self, ui),
            Panel::EdlRead => panels_edl_firehose::show_edl_read(self, ui),
            Panel::EdlProgram => panels_edl_firehose::show_edl_program(self, ui),
            Panel::EdlErase => panels_edl_firehose::show_edl_erase(self, ui),
            Panel::EdlRawprogram => panels_edl_firehose::show_edl_rawprogram(self, ui),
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
            Panel::Frp14 => panels_frp::show_frp14(self, ui),
            Panel::SamsungDisableUpdates => panels_samsung::show_samsung_disable_updates(self, ui),
            Panel::SamsungAdb => panels_samsung::show_samsung_adb(self, ui),
            Panel::Watch => panels_frp::show_watch(self, ui),
            Panel::XiaomiDeviceInfo => panels_xiaomi::show_xiaomi_device_info(self, ui),
            Panel::XiaomiAnti => panels_xiaomi::show_xiaomi_anti(self, ui),
            Panel::XiaomiEdl => panels_xiaomi::show_xiaomi_edl(self, ui),
            Panel::MiAssistant => panels_miassistant::show_mi_assistant(self, ui),
            Panel::IphoneInfo => panels_iphone::show_iphone_info(self, ui),
            Panel::IphoneRecovery => panels_iphone::show_iphone_recovery(self, ui),
            Panel::IphoneRestore => panels_iphone::show_iphone_restore(self, ui),
            Panel::IphoneDfu => panels_iphone::show_iphone_dfu(self, ui),
            Panel::IphoneDiagnostics => panels_iphone::show_iphone_diagnostics(self, ui),
            Panel::IphoneApps => panels_iphone::show_iphone_apps(self, ui),
            Panel::IphoneSyslog => panels_iphone::show_iphone_syslog(self, ui),
            Panel::IphoneBackup => panels_iphone::show_iphone_backup(self, ui),
            Panel::IphoneFiles => panels_iphone::show_iphone_files(self, ui),
            Panel::IphoneReport => panels_iphone::show_iphone_report(self, ui),
            Panel::Huawei => panels_huawei::show_huawei(self, ui),
        }
    }

    /// Barra superior (tanda 5, lote 1): chip de contexto
    /// (puerto + equipo seleccionado con modo y USB), y
    /// trabajo en curso (busy + Spinner + Stop) o resumen
    /// breve del último trabajo terminado.
    ///
    /// El resumen del último trabajo lo calcula la propia
    /// barra: detecta el paso de ocupado a libre (con
    /// last_seen_busy) y resume la salida del panel que
    /// lanzó el trabajo, una sola vez. El contrato de
    /// trabajos no se toca: ni spawn_job, ni JobEvent::Done, ni
    /// drain_jobs, ni el envío de eventos por canal.
    fn show_top_bar(&mut self, ui: &mut egui::Ui) {
        if let Some(label) = &self.busy {
            if self.last_seen_busy.as_deref() != Some(label.as_str()) {
                self.last_seen_busy = Some(label.clone());
                // El destino se guarda AHORA: al terminar,
                // drain_jobs ya limpió job_output (JobEvent::Done).
                self.last_seen_busy_target = self.job_output;
            }
        } else if let Some(label) = self.last_seen_busy.take() {
            // La salida puede haberse vaciado entre medias
            // (otro trabajo del mismo panel): entonces el
            // resumen queda sin detalle ni destino. El
            // destino guardado manda; la marca es solo el
            // respaldo para trabajos lanzados antes de este
            // cambio o con la salida ya recortada.
            let target = self.last_seen_busy_target.take();
            let summary = match target {
                Some(target) => summarize_job_output(&label, Some(target), self.output_for(target)),
                None => match self.job_output_for_label(&label) {
                    Some((target, lines)) => summarize_job_output(&label, Some(target), lines),
                    None => summarize_job_output(&label, None, &[]),
                },
            };
            self.last_job_summary = Some(summary);
        }
        egui::Panel::top("top_bar").show(ui, |ui| {
            let dark_mode = ui.visuals().dark_mode;
            // Fila 1: chip de contexto (puerto + equipo
            // seleccionado). El desplegable se clona antes:
            // dentro del closure no se puede pedir prestado
            // `self.samsung_ports` mientras se escribe en
            // `self.port_selection`. Las filas del selector
            // se preparan antes por el mismo motivo.
            let ports = self.samsung_ports.clone();
            let selected_label = self.port_selection_label();
            let device = self.selected.and_then(|index| self.devices.get(index));
            let device_label = match device {
                Some(device) => {
                    let serial = device
                        .serial_number
                        .clone()
                        .map(|serial| format!(" · serie={serial}"))
                        .unwrap_or_default();
                    format!(
                        "{} · {} · USB {:04x}:{:04x}{}",
                        device.display_name(),
                        device.mode.label(),
                        device.vendor_id,
                        device.product_id,
                        serial
                    )
                }
                None => "Sin equipo seleccionado".to_string(),
            };
            let has_device = device.is_some();
            let device_rows: Vec<String> = self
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
            let chip_response = egui::Frame::group(ui.style())
                .show(ui, |ui| {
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
                        ui.separator();
                        // El chip del equipo es el ÚNICO
                        // selector: un botón con el equipo
                        // actual, o el aviso si no hay
                        // ninguno; el clic abre el
                        // desplegable con la lista,
                        // «Ninguno», el refresco, el
                        // auto-refresco y el contador.
                        let chip = if has_device {
                            egui::Button::new(egui::RichText::new(device_label).strong())
                        } else {
                            egui::Button::new(
                                egui::RichText::new("Sin equipo seleccionado")
                                    .strong()
                                    .color(ui.visuals().warn_fg_color),
                            )
                        };
                        ui.add(chip).on_hover_text(if has_device {
                            "Equipo seleccionado: clic para cambiarlo"
                        } else {
                            "Conecta un equipo y elígelo aquí"
                        })
                    })
                    .inner
                })
                .inner;
            // Desplegable del chip: la lista de equipos con
            // la misma memoria del antiguo ComboBox
            // (remember al elegir, forget en «Ninguno»), y
            // en el mismo sitio el refresco manual, el
            // auto-refresco y el contador: es el único sitio
            // donde viven los tres (la Portada ya no tiene
            // su propio «Refrescar USB»).
            // Popup::menu cierra al hacer clic dentro o
            // fuera, como un ComboBox.
            egui::Popup::menu(&chip_response).show(|ui| {
                if device_rows.is_empty() {
                    ui.label("No hay dispositivos conectados.");
                } else {
                    if ui
                        .selectable_value(&mut self.selected, None, "Ninguno")
                        .changed()
                    {
                        // Quitar la selección es explícito:
                        // olvidar la memoria para que el
                        // próximo refresco no la resucite.
                        self.selection_memory.forget();
                    }
                    for (index, row) in device_rows.iter().enumerate() {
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
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Refrescar").clicked() {
                        panels_devices::refresh_devices(self);
                        self.devices_state.last_refresh = Some(Instant::now());
                    }
                    ui.checkbox(&mut self.devices_state.auto_refresh, "Auto-refresco (2 s)");
                });
                ui.label(format!("{} dispositivos", self.devices.len()));
            });
            // Fila 2: pestañas de destino a la izquierda;
            // tema + trabajo en curso / último trabajo a la
            // derecha. El resumen se prepara antes: dentro
            // del layout de la derecha no se puede pedir
            // prestado `self.last_job_summary` mientras el
            // botón Stop escribe en el registro con
            // `self.log_line`.
            let busy = self.busy.clone();
            let last_job_line: Option<(String, Option<egui::Color32>)> =
                self.last_job_summary.as_ref().map(|summary| {
                    (
                        format!("Último: {} — {}", summary.label, summary.outcome.word()),
                        job_outcome_color(summary.outcome, dark_mode),
                    )
                });
            ui.horizontal(|ui| {
                // Pestañas de destino (los 8 de
                // NavDestination::ALL), a la izquierda: la
                // navegación de primer nivel vive en esta
                // fila, no en una columna. El activo es el
                // del panel actual; el clic conserva la
                // operación si ya se está en ese destino
                // (ver go_to_destination).
                for destination in NavDestination::ALL {
                    let active = self.panel.destination() == destination;
                    let hover = if active {
                        "Ya estás en este destino: se conserva la operación actual"
                    } else {
                        destination.entry_panel().title()
                    };
                    if nav_tab_button(ui, destination.tab_label(), active, hover).clicked() {
                        self.go_to_destination(destination);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Conmutador de tema (claro/oscuro): icono de
                    // sol/luna dibujado, cambia el tema al momento,
                    // sin reiniciar ni perder el estado de los
                    // paneles, y persiste la elección en
                    // aleja-settings.json. Es el primer elemento
                    // del layout de derecha a izquierda, así que
                    // queda en la esquina superior derecha.
                    if theme_toggle_button(ui, self.theme).clicked() {
                        self.theme = self.theme.toggled();
                        apply_theme(ui.ctx(), self.theme);
                        AppSettings {
                            theme: self.theme,
                            adb_enabled: self.adb_enabled,
                        }
                        .save();
                    }
                    // Interruptor global de ADB: apaga/enciende
                    // adb.exe en todo el programa (la puerta
                    // está en adb::cli::run). Con ADB apagado
                    // ALEJA no lanza ni kill-server, así que no
                    // interfiere con otros programas que usan
                    // ADB; los caminos USB directos (nusb, Mi
                    // Assistant) siguen funcionando. Sin
                    // confirmación: es reversible con otro clic,
                    // como el Stop. Persiste en
                    // aleja-settings.json junto con el tema.
                    let adb_label = if self.adb_enabled { "ADB: sí" } else { "ADB: no" };
                    if ui.button(adb_label).clicked() {
                        self.adb_enabled = !self.adb_enabled;
                        crate::adb::cli::set_adb_enabled(self.adb_enabled);
                        AppSettings {
                            theme: self.theme,
                            adb_enabled: self.adb_enabled,
                        }
                        .save();
                    }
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
                        None => match last_job_line {
                            Some((text, Some(color))) => {
                                ui.colored_label(color, text);
                            }
                            Some((text, None)) => {
                                ui.label(text);
                            }
                            None => {
                                ui.label("Sin trabajos en curso");
                            }
                        },
                    }
                });
            });
        });
    }

    /// Cambia al panel dado. Lo usan los enlaces (por
    /// ejemplo, el "Método" de un registro en Dispositivos
    /// probados, que lleva al panel del método) y la tira
    /// de pestañas del destino.
    pub fn go_to_panel(&mut self, panel: Panel) {
        // Al cambiar de destino la columna 2 cambia de
        // modelos: la selección anterior ya no vale.
        if self.panel.destination() != panel.destination() {
            self.selected_model = None;
        }
        self.panel = panel;
    }

    /// Cambia al destino dado: si el panel actual ya está en
    /// ese destino no hace nada (no saca al usuario del panel
    /// en el que está); si no, va al panel de entrada del
    /// destino. Lo usan las pestañas de la fila superior.
    pub fn go_to_destination(&mut self, destination: NavDestination) {
        if self.panel.destination() != destination {
            self.go_to_panel(destination.entry_panel());
        }
    }

    /// La columna de modelos está visible en este frame:
    /// solo manda el interruptor del usuario. No depende
    /// del destino: en Qualcomm (EDL), Spreadtrum y
    /// ADB/Fastboot no hay catálogo y la columna muestra la
    /// nota de que no hay modelos (ver models_column). Así
    /// el ancho de las columnas no salta al cambiar de
    /// destino (2026-12-09): la geometría solo depende de
    /// los interruptores y del tamaño de la ventana.
    pub(crate) fn col2_visible(&self) -> bool {
        self.models_column_open
    }

    /// La columna de salida está visible en este frame
    /// (interruptor del usuario).
    fn output_visible(&self) -> bool {
        self.output_column_open
    }

    /// Columna 3, cabecera: destino, modelo elegido,
    /// interruptores de las columnas plegables y la lista de
    /// operaciones del destino (botones uniformes de 28 px,
    /// con el título corto y el largo en el hover). Tiene su
    /// propio ScrollArea (id_salt("col_ops_header"), altura
    /// acotada al 40%): antes compartía el scroll con el
    /// panel y al volver a un panel con scroll profundo la
    /// lista de operaciones se perdía.
    fn show_operations_header(&mut self, ui: &mut egui::Ui) {
        let destination = self.panel.destination();
        ui.horizontal(|ui| {
            section_title(ui, destination.label());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Interruptor de la columna de salida.
                ui.toggle_value(&mut self.output_column_open, "Salida")
                    .on_hover_text("Mostrar u ocultar la columna de salida");
                // Interruptor de la columna de modelos: vale
                // en todos los destinos; donde no hay catálogo
                // la columna muestra la nota de que no hay
                // modelos en vez de desaparecer (así el ancho
                // de las columnas no salta al cambiar de
                // destino).
                ui.toggle_value(&mut self.models_column_open, "Modelos")
                    .on_hover_text("Mostrar u ocultar la columna de modelos");
            });
        });
        if let Some(line) = self.selected_model_line() {
            secondary_label(ui, &line);
        }
        ui.separator();
        for panel in destination.panels() {
            let active = self.panel == *panel;
            if nav_text_button(ui, panel.tab_title(), active, panel.title()).clicked() {
                self.go_to_panel(*panel);
            }
        }
    }

    /// Columna 3, cuerpo: el panel de la operación elegida,
    /// con su propio ScrollArea (id_salt(self.panel)): la
    /// memoria de scroll es por panel.
    fn show_operations_body(&mut self, ui: &mut egui::Ui) {
        self.show_current_panel(ui);
    }

    /// Línea de contexto del modelo elegido en la columna 2
    /// ("Modelo: SM-A125F · Galaxy A12 · MTK6765"), o None
    /// si no hay ninguno. Si el código ya no está en el
    /// catálogo, solo sale el código.
    fn selected_model_line(&self) -> Option<String> {
        let selected = self.selected_model.as_ref()?;
        let code = selected.code();
        let detail = match selected {
            SelectedModel::Tested(_) => self
                .tested_catalog
                .iter()
                .find(|device| device.model_code.eq_ignore_ascii_case(code))
                .map(|device| {
                    format!(
                        "{} · {} · {}",
                        device.model_code, device.model, device.chipset
                    )
                }),
            SelectedModel::Mtk(_) => self
                .mtk_catalog
                .iter()
                .find(|device| device.model_code.eq_ignore_ascii_case(code))
                .map(|device| device.detail()),
        };
        Some(format!(
            "Modelo: {}",
            detail.unwrap_or_else(|| code.to_string())
        ))
    }

    /// Columna de salida: la cola en memoria del trabajo
    /// actual (últimas 300 líneas; el archivo conserva el
    /// registro completo de la sesión). El ScrollArea se
    /// queda abajo (stick_to_bottom) para seguir el trabajo
    /// en curso. El resumen del último trabajo NO se repite
    /// aquí: ya está en la barra superior (y en la Portada,
    /// con su salida).
    fn show_output_column(&self, ui: &mut egui::Ui) {
        section_title(ui, "Salida");
        secondary_label(
            ui,
            "Registro de la sesión (el archivo completo queda en el log).",
        );
        ui.separator();
        let lines = crate::core::file_log::global_log_tail();
        if lines.is_empty() {
            ui.label("Sin salida todavía.");
            return;
        }
        for line in &lines {
            ui.monospace(line);
        }
    }
}

/// Botón de texto uniforme (28 px de alto, ancho completo,
/// pegado al margen): solo para las operaciones de la
/// columna 3, igual de alto que las pestañas de destino de
/// la fila superior (nav_tab_button, ancho intrínseco).
/// El activo se marca con el color de selección; el título
/// largo sale en el hover.
fn nav_text_button(ui: &mut egui::Ui, label: &str, active: bool, hover: &str) -> egui::Response {
    let text = if active {
        egui::RichText::new(label).strong()
    } else {
        egui::RichText::new(label)
    };
    let mut button = egui::Button::new(text);
    if active {
        button = button.fill(ui.visuals().selection.bg_fill);
    }
    ui.add_sized(egui::vec2(ui.available_width(), NAV_TAB_HEIGHT), button)
        .on_hover_text(hover)
}

/// Pestaña de destino de la fila superior (ancho
/// intrínseco, 28 px de alto): la misma altura que los
/// botones de operaciones de la columna 3 (ancho
/// completo). El activo se marca con el color de
/// selección y el texto en negrita; el título largo sale
/// en el hover.
fn nav_tab_button(ui: &mut egui::Ui, label: &str, active: bool, hover: &str) -> egui::Response {
    let text = if active {
        egui::RichText::new(label).strong()
    } else {
        egui::RichText::new(label)
    };
    let mut button = egui::Button::new(text);
    if active {
        button = button.fill(ui.visuals().selection.bg_fill);
    }
    ui.add(button.min_size(egui::vec2(0.0, NAV_TAB_HEIGHT)))
        .on_hover_text(hover)
}

/// Ancho de la columna de operaciones: lo que queda del
/// ancho disponible tras restar las columnas visibles y el
/// hueco de los separadores. Cada separador consume su
/// línea (SEPARATOR_SPACING) más el item_spacing a cada
/// lado. Pura para poder probarla sin GUI.
fn operations_width(
    available_x: f32,
    models_visible: bool,
    output_visible: bool,
    item_spacing_x: f32,
) -> f32 {
    let mut taken = 0.0;
    let mut separators = 0;
    if models_visible {
        taken += MODELS_COL_W;
        separators += 1;
    }
    if output_visible {
        taken += OUTPUT_COL_W;
        separators += 1;
    }
    // Un separador entre cada par de columnas visibles
    // (modelos|operaciones y operaciones|salida).
    taken += separators as f32 * (2.0 * item_spacing_x + SEPARATOR_SPACING);
    available_x - taken
}

/// Altura uniforme de los botones internos de los paneles
/// (40 px): la auditoría de botones de 2026-12-02 unificó
/// todos los botones de acción de los paneles a esta altura.
/// Los botones de navegación y operaciones bajaron a 28 px
/// en 2026-12-09 (la lista de operaciones ocupaba demasiado);
/// los de acción de los paneles siguen a 40 px. Solo
/// presentación: ningún helper cambia texto, acción ni lógica.
pub(crate) const PANEL_BUTTON_HEIGHT: f32 = 40.0;

/// Altura de las pestañas de destino de la fila superior y
/// de los botones de operaciones: 28 px, compactos frente
/// a los 40 px de los botones de acción de los paneles.
pub(crate) const NAV_TAB_HEIGHT: f32 = 28.0;

/// Anchos de las columnas del layout (ver GuiApp::ui):
/// modelos 220, salida 300, operaciones mínimo 360.
pub(crate) const MODELS_COL_W: f32 = 220.0;
pub(crate) const OUTPUT_COL_W: f32 = 300.0;
pub(crate) const OPS_COL_MIN_W: f32 = 360.0;

/// Fracción máxima de la altura para la cabecera de
/// operaciones (el resto es para el panel).
const OPS_HEADER_MAX_HEIGHT_FRACTION: f32 = 0.4;

/// Ancho que consume un separador vertical en el layout
/// horizontal: el spacing por defecto de egui para el
/// separador (theme::DefaultStyle: SeparatorStyle.spacing
/// = 6.0).
const SEPARATOR_SPACING: f32 = 6.0;

/// Botón de acción principal de un panel, solo en su fila:
/// 40 px de alto y ancho completo, pegado al margen. Más
/// alto que los botones de operaciones (28 px, ver
/// `nav_text_button`): es la acción principal del panel.
pub(crate) fn panel_button(
    ui: &mut egui::Ui,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    ui.add_sized(
        egui::vec2(ui.available_width(), PANEL_BUTTON_HEIGHT),
        egui::Button::new(label),
    )
}

/// Como [`panel_button`], con el botón desactivado (gris y
/// sin acción) cuando `enabled` es falso. `add_sized` no
/// tiene variante con `enabled`, así que el ancho y la
/// altura van por `min_size` del botón.
pub(crate) fn panel_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(label).min_size(egui::vec2(ui.available_width(), PANEL_BUTTON_HEIGHT)),
    )
}

/// Botón dentro de una fila horizontal (`ui.horizontal`):
/// 40 px de alto y ancho natural — el ancho completo no
/// encaja porque comparte la fila con otros botones o con
/// etiquetas (p. ej. los modos de reboot, los pares de
/// confirmación "X for real"/"Cancel" o las marcas de paso
/// "[x] done"/"[!] failed"/"[-] skip").
pub(crate) fn row_button(ui: &mut egui::Ui, label: impl Into<egui::WidgetText>) -> egui::Response {
    ui.add(egui::Button::new(label).min_size(egui::vec2(0.0, PANEL_BUTTON_HEIGHT)))
}

/// Como [`row_button`], con el botón desactivado cuando
/// `enabled` es falso.
pub(crate) fn row_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(label).min_size(egui::vec2(0.0, PANEL_BUTTON_HEIGHT)),
    )
}

impl eframe::App for GuiApp {
    /// Trabajo por frame sin pintar: vaciar el canal de
    /// trabajos (eventos al registro, JobEvent::Done limpia busy) y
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

    /// Layout: barra superior encima (chip del equipo +
    /// pestañas de destino) y 3 columnas debajo, cada una
    /// con su propio ScrollArea vertical:
    /// 1) modelos del destino (o equipos conectados en la
    /// Portada), plegable con el interruptor (en destinos
    /// sin catálogo muestra la nota de que no hay modelos,
    /// no desaparece: así el ancho no salta al cambiar de
    /// destino); 2) operaciones del destino (cabecera con
    /// sus botones + el panel de la operación elegida, cada
    /// uno con su ScrollArea); 3) salida (registro),
    /// plegable. La columna de operaciones manda: mínimo
    /// 360 px; si no cabe, se sacrifica primero modelos y
    /// luego salida. Cada columna recuerda su posición al
    /// volver a ella; el cuerpo de operaciones además
    /// recuerda la posición por panel (Id de scroll por
    /// panel).
    ///
    /// Los ScrollArea internos de algunos paneles (salida
    /// de jobs con max_height 220, registro de Vigilar)
    /// siguen funcionando dentro del scroll de la columna:
    /// el contenido de un ScrollArea tiene altura finita
    /// (la del viewport), así que el interno toma como
    /// mucho esa altura y desplaza por su cuenta.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show_top_bar(ui);
        egui::CentralPanel::default().show(ui, |ui| {
            let available = ui.available_size();
            let item_spacing_x = ui.spacing().item_spacing.x;
            // Visibilidad efectiva en este frame: si la
            // columna de operaciones quedara por debajo de
            // su mínimo, se sacrifica primero modelos y
            // luego salida (el interruptor del usuario no
            // cambia: solo se esconde por falta de ancho).
            let mut models_visible = self.col2_visible();
            let mut output_visible = self.output_visible();
            let mut ops_w =
                operations_width(available.x, models_visible, output_visible, item_spacing_x);
            if ops_w < OPS_COL_MIN_W {
                models_visible = false;
                ops_w =
                    operations_width(available.x, models_visible, output_visible, item_spacing_x);
            }
            if ops_w < OPS_COL_MIN_W {
                output_visible = false;
                ops_w =
                    operations_width(available.x, models_visible, output_visible, item_spacing_x);
            }
            let ops_w = ops_w.max(OPS_COL_MIN_W);
            ui.horizontal_top(|ui| {
                if models_visible {
                    ui.allocate_ui_with_layout(
                        egui::vec2(MODELS_COL_W, available.y),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("col_models")
                                .auto_shrink([false, false])
                                .show(ui, |ui| models_column::show_models_column(self, ui));
                        },
                    );
                    ui.separator();
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(ops_w, available.y),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("col_ops_header")
                            .auto_shrink([false, true])
                            .max_height(available.y * OPS_HEADER_MAX_HEIGHT_FRACTION)
                            .show(ui, |ui| self.show_operations_header(ui));
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .id_salt(self.panel)
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.show_operations_body(ui));
                    },
                );
                if output_visible {
                    ui.separator();
                    ui.allocate_ui_with_layout(
                        egui::vec2(OUTPUT_COL_W, available.y),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("col_output")
                                .auto_shrink([false, false])
                                .stick_to_bottom(true)
                                .show(ui, |ui| self.show_output_column(ui));
                        },
                    );
                }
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

/// Guarda que manda JobEvent::Done por el canal al salir del hilo
/// del trabajo (también si el trabajo entra en pánico).
struct DoneGuard {
    tx: Sender<JobEvent>,
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(JobEvent::Done);
    }
}

/// Bytes del icono de la ventana (assets/aleja-icon.ico,
/// el mismo que build.rs incrusta en el .exe con winres
/// para el Explorador).
const WINDOW_ICON_ICO: &[u8] = include_bytes!("../../assets/aleja-icon.ico");

/// Icono de la ventana principal, o None si no se pudo
/// cargar (fail-soft: la ventana abre igual, sin icono).
/// El Explorador ve el icono porque build.rs lo incrusta
/// en el .exe con winres, pero eframe no lo hereda: hay
/// que pasarlo al viewport con with_icon (ver run_gui).
///
/// El .ico trae 4 entradas DIB de 32bpp (16/32/48/256);
/// NINGUNA es PNG (la de 256 es BITMAPINFOHEADER + BGRA
/// + máscara AND, no PNG): se toma la mayor y se
/// decodifica como DIB a mano. Si una entrada futura
/// fuera PNG, image::load_from_memory la resuelve antes.
pub(crate) fn load_window_icon() -> Option<egui::IconData> {
    match decode_ico_largest(WINDOW_ICON_ICO) {
        Some(icon) => Some(icon),
        None => {
            let message =
                "No se pudo cargar el icono de la ventana (aleja-icon.ico): se abre sin icono.";
            crate::core::file_log::write_global_line(message);
            eprintln!("{message}");
            None
        }
    }
}

/// Decodifica la entrada mayor de un .ico a RGBA8: PNG
/// (o WebP) con el crate image, o DIB de 32bpp a mano.
/// None si la cabecera no es ICO, no hay entradas
/// válidas o la mayor no es ni PNG ni DIB 32bpp.
fn decode_ico_largest(ico: &[u8]) -> Option<egui::IconData> {
    if ico.len() < 6 || ico[0] != 0 || ico[1] != 0 || u16::from_le_bytes([ico[2], ico[3]]) != 1 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }
    let mut best: Option<(u32, u32, usize, usize)> = None;
    for index in 0..count {
        let entry = &ico[6 + index * 16..6 + (index + 1) * 16];
        let width = if entry[0] == 0 { 256 } else { entry[0] as u32 };
        let height = if entry[1] == 0 { 256 } else { entry[1] as u32 };
        let size = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
        if offset.checked_add(size)? > ico.len() {
            continue;
        }
        let area = width * height;
        if best.map_or(true, |(best_w, best_h, _, _)| area > best_w * best_h) {
            best = Some((width, height, size, offset));
        }
    }
    let (width, height, size, offset) = best?;
    let bytes = &ico[offset..offset + size];
    // PNG (o WebP): lo decodifica el crate image.
    if let Ok(image) = image::load_from_memory(bytes) {
        let rgba = image.to_rgba8();
        let (width, height) = (rgba.width(), rgba.height());
        return Some(egui::IconData {
            rgba: rgba.into_raw(),
            width,
            height,
        });
    }
    decode_ico_dib(bytes, width, height)
}

/// Decodifica una entrada DIB de 32bpp sin comprimir
/// (BITMAPINFOHEADER + píxeles BGRA + máscara AND) a
/// RGBA8. La altura del DIB es el doble (imagen XOR +
/// máscara AND); las filas van de abajo arriba; la
/// máscara AND se ignora porque el alfa ya viene en el
/// BGRA. None si no es un DIB 32bpp válido.
fn decode_ico_dib(bytes: &[u8], width: u32, height: u32) -> Option<egui::IconData> {
    if bytes.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    let dib_width = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let dib_height = i32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let planes = u16::from_le_bytes(bytes[12..14].try_into().ok()?);
    let bpp = u16::from_le_bytes(bytes[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
    if header_size != 40
        || dib_width <= 0
        || dib_height <= 0
        || planes != 1
        || bpp != 32
        || compression != 0
        || dib_width as u32 != width
        || dib_height / 2 != height as i32
    {
        return None;
    }
    let (width, height) = (width as usize, height as usize);
    let pixels_len = width.checked_mul(height)?.checked_mul(4)?;
    if bytes.len() < 40 + pixels_len {
        return None;
    }
    let pixels = &bytes[40..40 + pixels_len];
    let mut rgba = vec![0u8; pixels_len];
    for y in 0..height {
        let src_row = (height - 1 - y) * width * 4;
        let dst_row = y * width * 4;
        for x in 0..width {
            let src = src_row + x * 4;
            let dst = dst_row + x * 4;
            rgba[dst] = pixels[src + 2];
            rgba[dst + 1] = pixels[src + 1];
            rgba[dst + 2] = pixels[src];
            rgba[dst + 3] = pixels[src + 3];
        }
    }
    Some(egui::IconData {
        rgba,
        width: width as u32,
        height: height as u32,
    })
}

/// Abre la ventana principal (1100x700, mínimo 820x600,
/// renderer glow) y no vuelve hasta que se cierra.
pub fn run_gui() {
    // El icono de la ventana NO viene del .exe (winres solo
    // lo pone para el Explorador): se carga del .ico
    // embebido y se pasa al viewport. Si falla, la ventana
    // abre igual sin icono (ver load_window_icon).
    // Mínimo 820x600: por debajo la columna de operaciones
    // (mínimo 360) no cabe con modelos y salida, y el
    // layout sacrifica primero modelos y luego salida.
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("ALEJA Tool")
        .with_inner_size([1100.0, 700.0])
        .with_min_inner_size([820.0, 600.0]);
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    if let Err(error) = eframe::run_native(
        "ALEJA Tool",
        options,
        Box::new(|cc| {
            // El tema guardado (aleja-settings.json; por
            // defecto, oscuro) se aplica antes del primer
            // frame; GuiApp guarda el mismo valor para el
            // conmutador de la barra superior. Igual con el
            // interruptor global de ADB: el flag se inicializa
            // con el valor guardado (por defecto, activado).
            let settings = AppSettings::load();
            apply_theme(&cc.egui_ctx, settings.theme);
            // Fuente del sistema (Segoe UI Variable en
            // Windows 11) si está disponible; si no, queda
            // la fuente por defecto de egui.
            install_system_font(&cc.egui_ctx);
            let mut app = GuiApp::new();
            app.theme = settings.theme;
            app.adb_enabled = settings.adb_enabled;
            crate::adb::cli::set_adb_enabled(settings.adb_enabled);
            Ok(Box::new(app))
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

    /// Todos los paneles, en el orden de los destinos
    /// (NavDestination::ALL): la lista ya no vive en Panel
    /// (tanda 5, lote 2), sino en los destinos.
    fn all_panels() -> Vec<Panel> {
        super::NavDestination::ALL
            .iter()
            .flat_map(|destination| destination.panels())
            .copied()
            .collect()
    }

    /// Paneles por sección, en el orden de los destinos.
    fn panels_in(section: Section) -> Vec<Panel> {
        all_panels()
            .into_iter()
            .filter(|panel| panel.section() == section)
            .collect()
    }

    #[test]
    fn panel_titles_are_unique() {
        let panels = all_panels();
        let titles: HashSet<&str> = panels.iter().map(|panel| panel.title()).collect();
        assert_eq!(titles.len(), panels.len());
    }

    #[test]
    fn panel_distribution_matches_sections() {
        // General 4, ADB/Fastboot 4, Samsung 10, Qualcomm 6,
        // Spreadtrum 6, MTK 6, Xiaomi 4 = 40.
        assert_eq!(panels_in(Section::General).len(), 4);
        assert_eq!(panels_in(Section::AdbFastboot).len(), 4);
        assert_eq!(panels_in(Section::Samsung).len(), 10);
        assert_eq!(panels_in(Section::QualcommEdl).len(), 6);
        assert_eq!(panels_in(Section::Spreadtrum).len(), 6);
        assert_eq!(panels_in(Section::Mtk).len(), 6);
        assert_eq!(panels_in(Section::Xiaomi).len(), 4);
    }

    #[test]
    fn adb_fastboot_section_holds_its_panels() {
        assert_eq!(
            panels_in(Section::AdbFastboot),
            vec![
                Panel::AdbReboot,
                Panel::FastbootReboot,
                Panel::ApkManager,
                Panel::DeviceApps,
            ]
        );
    }

    #[test]
    fn info_stays_in_general_sections() {
        // El panel Info queda en las secciones generales,
        // aunque por dentro lea por módem AT en Samsung MTP.
        assert_eq!(Panel::Info.section(), Section::General);
        assert_eq!(panels_in(Section::General).len(), 4);
        assert!(panels_in(Section::General).contains(&Panel::Portada));
        assert!(panels_in(Section::General).contains(&Panel::TestedDevices));
        assert!(panels_in(Section::General).contains(&Panel::Info));
        assert!(panels_in(Section::General).contains(&Panel::Watch));
    }

    #[test]
    fn portada_is_the_initial_panel() {
        // La Portada es la vista inicial al arrancar (tanda
        // 5, lote 1): Panel::default() y GuiApp::new() van
        // a ella, y es la primera de la sección General y
        // del primer destino.
        assert_eq!(Panel::default(), Panel::Portada);
        assert_eq!(super::GuiApp::new().panel, Panel::Portada);
        assert_eq!(super::NavDestination::Portada.panels()[0], Panel::Portada);
        assert_eq!(panels_in(Section::General)[0], Panel::Portada);
    }

    #[test]
    fn xiaomi_panels_are_in_the_xiaomi_section() {
        let xiaomi = panels_in(Section::Xiaomi);
        assert_eq!(
            xiaomi,
            vec![
                Panel::XiaomiDeviceInfo,
                Panel::XiaomiAnti,
                Panel::XiaomiEdl,
                Panel::MiAssistant,
            ]
        );
    }

    #[test]
    fn iphone_panels_are_in_the_iphone_section() {
        let iphone = panels_in(Section::Iphone);
        assert_eq!(
            iphone,
            vec![
                Panel::IphoneInfo,
                Panel::IphoneRecovery,
                Panel::IphoneRestore,
                Panel::IphoneDfu,
                Panel::IphoneDiagnostics,
                Panel::IphoneApps,
                Panel::IphoneSyslog,
                Panel::IphoneBackup,
                Panel::IphoneFiles,
                Panel::IphoneReport,
            ]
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
        assert!(samsung.contains(&Panel::OdinPitAlias));
        assert!(samsung.contains(&Panel::OdinZeroPartitions));
        assert!(samsung.contains(&Panel::Frp14));
        assert!(samsung.contains(&Panel::SamsungDisableUpdates));
        assert!(samsung.contains(&Panel::SamsungAdb));
    }

    /// Los 10 destinos cubren los 51 paneles, cada uno en un
    /// solo destino; el panel de entrada pertenece a su
    /// destino y su destino es ese.
    #[test]
    fn destinations_cover_every_panel_once() {
        assert_eq!(super::NavDestination::ALL.len(), 10);
        let mut seen: HashSet<Panel> = HashSet::new();
        let mut total = 0;
        for destination in super::NavDestination::ALL {
            for panel in destination.panels() {
                assert!(
                    seen.insert(*panel),
                    "el panel {} está en dos destinos",
                    panel.title()
                );
                total += 1;
            }
            assert!(destination.panels().contains(&destination.entry_panel()));
            assert_eq!(destination.entry_panel().destination(), destination);
        }
        // Total de paneles: 38 antes del módulo iPhone + 4 del
        // iPhone (info, Recovery, restore, DFU) = 42, + 1 del
        // panel rawprogram (EDL) = 43, + 1 del panel Mi
        // Assistant (fase 4) = 44, + 6 paneles iPhone
        // posteriores = 50, + 1 panel Huawei = 51.
        assert_eq!(total, 51);
    }

    /// El destino de cada panel es el destino que lo lista:
    /// si un panel nuevo cae en General sin actualizar
    /// destination(), este test lo caza (en vez de un
    /// unreachable!() en producción, que tiraría la GUI en
    /// cada frame al pintar la fila superior).
    #[test]
    fn destination_matches_the_destination_listing_each_panel() {
        for destination in super::NavDestination::ALL {
            for panel in destination.panels() {
                assert_eq!(
                    panel.destination(),
                    destination,
                    "el panel {} se lista en {}, pero destination() dice {:?}",
                    panel.title(),
                    destination.label(),
                    panel.destination()
                );
            }
        }
    }

    /// Reparto de paneles por destino: Portada 3,
    /// Probados 1, ADB/Fastboot 4, Samsung 10, Qualcomm 6,
    /// Spreadtrum 6, MTK 6, Xiaomi 4, iPhone 10, Huawei 1 = 51.
    #[test]
    fn destination_distribution_matches_panels() {
        let count = |destination: super::NavDestination| destination.panels().len();
        assert_eq!(count(super::NavDestination::Portada), 3);
        assert_eq!(count(super::NavDestination::TestedDevices), 1);
        assert_eq!(count(super::NavDestination::AdbFastboot), 4);
        assert_eq!(count(super::NavDestination::Samsung), 10);
        assert_eq!(count(super::NavDestination::QualcommEdl), 6);
        assert_eq!(count(super::NavDestination::Spreadtrum), 6);
        assert_eq!(count(super::NavDestination::Mtk), 6);
        assert_eq!(count(super::NavDestination::Xiaomi), 4);
        assert_eq!(count(super::NavDestination::Iphone), 10);
        assert_eq!(count(super::NavDestination::Huawei), 1);
    }

    /// Las etiquetas de los destinos son únicas (la fila
    /// superior no puede tener dos entradas iguales).
    #[test]
    fn destination_labels_are_unique() {
        let labels: HashSet<&str> = super::NavDestination::ALL
            .iter()
            .map(|destination| destination.label())
            .collect();
        assert_eq!(labels.len(), super::NavDestination::ALL.len());
    }

    /// Las etiquetas cortas de las pestañas también son
    /// únicas (mismo criterio que las largas).
    #[test]
    fn tab_labels_are_unique() {
        let labels: HashSet<&str> = super::NavDestination::ALL
            .iter()
            .map(|destination| destination.tab_label())
            .collect();
        assert_eq!(labels.len(), super::NavDestination::ALL.len());
    }

    /// La columna de modelos ya no depende del destino:
    /// visible en todos ellos mientras el interruptor esté
    /// abierto (en los sin catálogo muestra la nota de que
    /// no hay modelos); plegada a mano, oculta en
    /// cualquier destino. Así el ancho de las columnas no
    /// salta al cambiar de selección.
    #[test]
    fn models_column_visible_in_every_destination_while_open() {
        let mut app = super::GuiApp::new();
        for destination in super::NavDestination::ALL {
            app.go_to_destination(destination);
            assert!(
                app.col2_visible(),
                "{destination:?} debería mostrar la columna de modelos mientras esté abierta"
            );
        }
        app.models_column_open = false;
        app.go_to_destination(super::NavDestination::Samsung);
        assert!(!app.col2_visible());
    }

    /// El ancho de operaciones resta solo las columnas
    /// visibles y el hueco de los separadores (cada uno su
    /// línea de 6.0 más el item_spacing a cada lado).
    #[test]
    fn operations_width_subtracts_only_visible_columns() {
        // 1100 de ancho, item_spacing 8: con las dos
        // visibles, 1100 - 220 - 300 - 2*(16+6) = 536.
        assert_eq!(super::operations_width(1100.0, true, true, 8.0), 536.0);
        // Solo modelos: 1100 - 220 - 22 = 858.
        assert_eq!(super::operations_width(1100.0, true, false, 8.0), 858.0);
        // Solo salida: 1100 - 300 - 22 = 778.
        assert_eq!(super::operations_width(1100.0, false, true, 8.0), 778.0);
        // Ninguna: todo el ancho.
        assert_eq!(super::operations_width(1100.0, false, false, 8.0), 1100.0);
    }

    /// Portada agrupa Portada, Información y Vigilar; el
    /// resto de General se parte en Dispositivos probados.
    /// Los paneles de plataforma caen en su destino por su
    /// sección.
    #[test]
    fn portada_destination_groups_info_and_watch() {
        assert_eq!(
            super::NavDestination::Portada.panels(),
            &[Panel::Portada, Panel::Info, Panel::Watch]
        );
        assert_eq!(Panel::Info.destination(), super::NavDestination::Portada);
        assert_eq!(Panel::Watch.destination(), super::NavDestination::Portada);
        assert_eq!(Panel::Portada.destination(), super::NavDestination::Portada);
        assert_eq!(
            Panel::TestedDevices.destination(),
            super::NavDestination::TestedDevices
        );
        assert_eq!(Panel::MtkDa.destination(), super::NavDestination::Mtk);
        assert_eq!(
            Panel::EdlSahara.destination(),
            super::NavDestination::QualcommEdl
        );
        assert_eq!(
            Panel::SpdWrite.destination(),
            super::NavDestination::Spreadtrum
        );
        assert_eq!(
            Panel::XiaomiAnti.destination(),
            super::NavDestination::Xiaomi
        );
        assert_eq!(
            Panel::ApkManager.destination(),
            super::NavDestination::AdbFastboot
        );
    }

    /// Los títulos cortos son únicos dentro de cada destino
    /// (la columna de operaciones no puede tener dos iguales).
    #[test]
    fn tab_titles_are_unique_within_each_destination() {
        for destination in super::NavDestination::ALL {
            let titles: HashSet<&str> = destination
                .panels()
                .iter()
                .map(|panel| panel.tab_title())
                .collect();
            assert_eq!(
                titles.len(),
                destination.panels().len(),
                "títulos de pestaña repetidos en {}",
                destination.label()
            );
        }
    }

    /// Ir a un destino abre su panel de entrada, salvo que
    /// el panel actual ya esté en ese destino: entonces no
    /// se mueve (no saca al usuario del panel en el que
    /// está).
    #[test]
    fn go_to_destination_opens_the_entry_panel() {
        let mut app = super::GuiApp::new();
        app.go_to_destination(super::NavDestination::Mtk);
        assert_eq!(app.panel, Panel::MtkProcedures);
        // Ya en MTK: ir a MTK no saca de la DA.
        app.go_to_panel(Panel::MtkDa);
        app.go_to_destination(super::NavDestination::Mtk);
        assert_eq!(app.panel, Panel::MtkDa);
        // A Samsung: entra por MTP.
        app.go_to_destination(super::NavDestination::Samsung);
        assert_eq!(app.panel, Panel::Mtp);
        // A Portada: entra por Portada.
        app.go_to_destination(super::NavDestination::Portada);
        assert_eq!(app.panel, Panel::Portada);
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

    /// JobOutput::ALL enumera cada destino una sola vez.
    #[test]
    fn job_output_all_lists_every_target_once() {
        let unique: HashSet<super::JobOutput> = super::JobOutput::ALL.iter().copied().collect();
        assert_eq!(unique.len(), super::JobOutput::ALL.len());
        assert_eq!(super::JobOutput::ALL.len(), 53);
    }

    /// output_for (lectura) y output_for_mut (escritura)
    /// apuntan al mismo buffer de cada destino: si se
    /// desincronizan, la barra superior y la Portada leen
    /// la salida de otro panel. La comparación es por
    /// contenido, no por igualdad del buffer entero: los
    /// tres destinos de seccfg comparten un solo buffer
    /// (ver seccfg_job_outputs_share_one_buffer).
    #[test]
    fn output_for_matches_output_for_mut() {
        let mut app = super::GuiApp::new();
        for (index, target) in super::JobOutput::ALL.iter().enumerate() {
            app.output_for_mut(*target)
                .push(format!("sentinel {index}"));
        }
        for (index, target) in super::JobOutput::ALL.iter().enumerate() {
            assert!(
                app.output_for(*target)
                    .contains(&format!("sentinel {index}")),
                "output_for({target:?}) no contiene su centinela"
            );
        }
    }

    /// Los tres destinos de seccfg (lectura, copia y
    /// escritura) comparten el único buffer seccfg_output:
    /// es lo que hace que el panel muestre un solo "Output:".
    #[test]
    fn seccfg_job_outputs_share_one_buffer() {
        let mut app = super::GuiApp::new();
        app.output_for_mut(super::JobOutput::MtkSeccfgRead)
            .push("sentinel".to_string());
        assert_eq!(
            app.output_for(super::JobOutput::MtkSeccfgWrite),
            &vec!["sentinel".to_string()]
        );
        assert_eq!(
            app.output_for(super::JobOutput::MtkSeccfgBackup),
            &vec!["sentinel".to_string()]
        );
    }

    /// La salida de un trabajo se localiza por su marca
    /// ">>> etiqueta" (primera línea que deja spawn_job).
    #[test]
    fn job_output_for_label_finds_the_panel_by_marker() {
        let mut app = super::GuiApp::new();
        app.output_for_mut(super::JobOutput::Info)
            .push(">>> Device info".to_string());
        app.output_for_mut(super::JobOutput::Info)
            .push("Flash OK.".to_string());
        let found = app.job_output_for_label("Device info");
        assert!(found.is_some());
        let Some((target, lines)) = found else {
            panic!("la marca >>> Device info debería localizar el panel Info");
        };
        assert_eq!(target, super::JobOutput::Info);
        assert_eq!(lines.len(), 2);
        assert_eq!(app.job_output_for_label("No existe"), None);
    }

    fn summary_lines(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    /// El resumen del último trabajo: la última línea
    /// decisiva manda, la marca no decide y el detalle es
    /// la última línea con contenido.
    #[test]
    fn summarize_job_output_classifies_from_the_end() {
        let ok = super::summarize_job_output(
            "Device info",
            Some(super::JobOutput::Info),
            &summary_lines(&[">>> Device info", "Fabricante: Samsung", "Flash OK."]),
        );
        assert_eq!(ok.outcome, super::JobOutcome::Ok);
        assert_eq!(ok.detail, "Flash OK.");
        assert_eq!(ok.target, Some(super::JobOutput::Info));
        assert_eq!(ok.outcome.word(), "OK");

        // Un fallo tardío pesa más que un éxito anterior.
        let error = super::summarize_job_output(
            "Odin flash firmware .tar",
            Some(super::JobOutput::OdinTar),
            &summary_lines(&[
                ">>> Odin flash firmware .tar",
                "boot.img: Flash OK",
                "Flash OK, but the reboot order failed",
            ]),
        );
        assert_eq!(error.outcome, super::JobOutcome::Error);
        assert_eq!(error.detail, "Flash OK, but the reboot order failed");
        assert_eq!(error.outcome.word(), "error");

        // Stop del usuario: "Stopped by user" es aviso para
        // el clasificador, pero cancelación para el resumen.
        let cancelled = super::summarize_job_output(
            "Odin flash firmware .tar",
            Some(super::JobOutput::OdinTar),
            &summary_lines(&[
                ">>> Odin flash firmware .tar",
                "boot.img: Flash OK",
                "Stopped by user: the flash was interrupted.",
            ]),
        );
        assert_eq!(cancelled.outcome, super::JobOutcome::Cancelled);
        assert_eq!(cancelled.outcome.word(), "cancelado");

        // "failed: cancelled by user" también es cancelación,
        // no error (la cancelación se comprueba antes).
        let cancelled_error = super::summarize_job_output(
            "Odin erase userdata",
            Some(super::JobOutput::OdinErase),
            &summary_lines(&[">>> Odin erase userdata", "Erase failed: cancelled by user"]),
        );
        assert_eq!(cancelled_error.outcome, super::JobOutcome::Cancelled);

        // Solo la marca, o solo líneas informativas: sin
        // resultado y sin detalle (o con el detalle plano).
        let marker_only = super::summarize_job_output(
            "Device info",
            Some(super::JobOutput::Info),
            &summary_lines(&[">>> Device info"]),
        );
        assert_eq!(marker_only.outcome, super::JobOutcome::Unknown);
        assert_eq!(marker_only.detail, "");
        assert_eq!(marker_only.outcome.word(), "terminado");
        let plain = super::summarize_job_output(
            "Device info",
            Some(super::JobOutput::Info),
            &summary_lines(&[">>> Device info", "Modelo: SM-A125U1"]),
        );
        assert_eq!(plain.outcome, super::JobOutcome::Unknown);
        assert_eq!(plain.detail, "Modelo: SM-A125U1");

        // Las formas en cero no deciden (clasificador).
        let zero = super::summarize_job_output(
            "Device info",
            Some(super::JobOutput::Info),
            &summary_lines(&[">>> Device info", "Check completed: 0 errors"]),
        );
        assert_eq!(zero.outcome, super::JobOutcome::Unknown);
    }

    /// El detalle del resumen se recorta a 120 caracteres
    /// con "…" (no se parte por la mitad una línea larga
    /// en la barra superior).
    #[test]
    fn summarize_job_output_truncates_long_detail() {
        let long = "x".repeat(200);
        let summary = super::summarize_job_output(
            "Device info",
            None,
            &summary_lines(&[">>> Device info", long.as_str()]),
        );
        assert_eq!(summary.detail.chars().count(), 121);
        assert!(summary.detail.ends_with('…'));
        assert_eq!(summary.target, None);
    }

    /// Los eventos estructurados actualizan el estado del
    /// panel (P1-4): la lista PIT se vacía y se rellena, la
    /// lista de particiones MTK se guarda y la copia y el
    /// estado actual del seccfg quedan en el estado.
    #[test]
    fn job_events_update_panel_state() {
        use super::JobEvent;
        use crate::gui::panels_mtk::{SeccfgBackupRecord, SeccfgCurrentInfo};
        use crate::mtk::da_chain::MtkTableKind;
        let mut app = super::GuiApp::new();

        // PIT: begin vacía la lista (un reintento no duplica)
        // y cada partición se añade con su checkbox en false.
        app.samsung_state
            .pit_partitions
            .push(pit_entry_for_test("old"));
        app.apply_job_event(
            super::JobOutput::OdinZeroPartitions,
            &JobEvent::PitPartitionsBegin,
        );
        assert!(app.samsung_state.pit_partitions.is_empty());
        assert!(app.samsung_state.pit_selected.is_empty());
        app.apply_job_event(
            super::JobOutput::OdinZeroPartitions,
            &JobEvent::PitPartition(pit_entry_for_test("frp")),
        );
        assert_eq!(app.samsung_state.pit_partitions.len(), 1);
        assert_eq!(app.samsung_state.pit_partitions[0].name, "frp");
        assert_eq!(app.samsung_state.pit_selected, vec![false]);

        // MTK: los nombres de la tabla van al desplegable.
        app.apply_job_event(
            super::JobOutput::MtkDa,
            &JobEvent::MtkPartitions {
                kind: MtkTableKind::Gpt,
                names: vec!["boot".to_string(), "system".to_string()],
            },
        );
        assert_eq!(
            app.mtk_state.gpt_partition_names,
            vec!["boot".to_string(), "system".to_string()]
        );

        // Seccfg: copia y estado actual quedan en el estado.
        app.apply_job_event(
            super::JobOutput::MtkSeccfgRead,
            &JobEvent::SeccfgBackup(SeccfgBackupRecord {
                path: "seccfg.bin".to_string(),
                sha256: "aa".to_string(),
                format: "SecCfg V4".to_string(),
                lock: "unlock".to_string(),
                address: 0x1000,
            }),
        );
        assert_eq!(
            app.mtk_state
                .seccfg_backup
                .as_ref()
                .map(|record| record.path.as_str()),
            Some("seccfg.bin")
        );
        app.apply_job_event(
            super::JobOutput::MtkSeccfgRead,
            &JobEvent::SeccfgCurrent(SeccfgCurrentInfo {
                format: "SecCfg V4".to_string(),
                lock: "unlock".to_string(),
                algo: "Hw".to_string(),
                address: 0x1000,
            }),
        );
        assert_eq!(
            app.mtk_state
                .seccfg_current
                .as_ref()
                .map(|info| info.lock.as_str()),
            Some("unlock")
        );

        // Apps del equipo: el listado sustituye al anterior.
        use crate::adb::device_apps::DeviceApp;
        app.apply_job_event(
            super::JobOutput::DeviceApps,
            &JobEvent::DeviceApps(vec![DeviceApp {
                package: "com.example.app".to_string(),
                apk_paths: vec!["/data/app/com.example.app-1/base.apk".to_string()],
                system: false,
            }]),
        );
        assert_eq!(app.device_apps_state.apps.len(), 1);
        assert_eq!(app.device_apps_state.apps[0].package, "com.example.app");

        // PIT alias FRP (7.6): la ruta del respaldo queda en
        // el estado del panel, para la verificación posterior.
        app.apply_job_event(
            super::JobOutput::OdinPitAlias,
            &JobEvent::PitAliasBackup(std::path::PathBuf::from("pit-backup.bin")),
        );
        assert_eq!(
            app.samsung_state.pit_alias_backup,
            Some(std::path::PathBuf::from("pit-backup.bin"))
        );

        // Comando AT manual (panel MTP): el intercambio queda
        // en el historial del panel, para verlo en la sesión.
        app.apply_job_event(
            super::JobOutput::Mtp,
            &JobEvent::AtManualReply {
                command: "AT+CGMM".to_string(),
                reply: "AT+CGMM\r\nSM-A156U\r\n\r\nOK\r\n".to_string(),
            },
        );
        assert_eq!(app.samsung_state.at_manual_history.len(), 1);
        assert_eq!(app.samsung_state.at_manual_history[0].command, "AT+CGMM");
        assert!(app.samsung_state.at_manual_history[0]
            .reply
            .contains("SM-A156U"));
    }

    /// Un evento fuera de su panel no toca el estado: la
    /// partición PIT de un job MTK no entra en la lista de
    /// limpieza, y los nombres MTK de un job Samsung no van
    /// al desplegable. Es el mismo blindaje por destino que
    /// tenían los `note_*_line` (P1-4).
    #[test]
    fn job_events_ignore_other_panels() {
        use super::JobEvent;
        use crate::mtk::da_chain::MtkTableKind;
        let mut app = super::GuiApp::new();
        app.apply_job_event(
            super::JobOutput::MtkDa,
            &JobEvent::PitPartition(pit_entry_for_test("frp")),
        );
        assert!(app.samsung_state.pit_partitions.is_empty());
        app.apply_job_event(
            super::JobOutput::OdinTar,
            &JobEvent::MtkPartitions {
                kind: MtkTableKind::Gpt,
                names: vec!["boot".to_string()],
            },
        );
        assert!(app.mtk_state.gpt_partition_names.is_empty());
        // Una lista vacía no borra la anterior.
        app.mtk_state.gpt_partition_names = vec!["kept".to_string()];
        app.apply_job_event(
            super::JobOutput::MtkDa,
            &JobEvent::MtkPartitions {
                kind: MtkTableKind::Pmt,
                names: vec![],
            },
        );
        assert_eq!(app.mtk_state.gpt_partition_names, vec!["kept".to_string()]);
    }

    /// Las líneas de registro que renderiza cada evento son
    /// las mismas que el job mandaba antes como centinela de
    /// texto: el log no cambia al migrar a eventos (P1-4).
    #[test]
    fn job_event_log_lines_match_the_old_sentinels() {
        use super::JobEvent;
        use crate::gui::panels_mtk::{SeccfgBackupRecord, SeccfgCurrentInfo};
        assert_eq!(
            JobEvent::PitPartitionsBegin.log_line().as_deref(),
            Some("[pit-partitions-begin]")
        );
        assert_eq!(
            JobEvent::PitPartition(pit_entry_for_test("frp"))
                .log_line()
                .as_deref(),
            Some("[pit-partition]\tfrp\t0\t2\t24\t0\t2048")
        );
        assert_eq!(
            JobEvent::SeccfgBackup(SeccfgBackupRecord {
                path: "seccfg.bin".to_string(),
                sha256: "aa".to_string(),
                format: "SecCfg V4".to_string(),
                lock: "unlock".to_string(),
                address: 0x1000,
            })
            .log_line()
            .as_deref(),
            Some("SECCFG-BACKUP: seccfg.bin | sha256=aa | SecCfg V4 | lock=unlock | at=0x1000")
        );
        assert_eq!(
            JobEvent::SeccfgCurrent(SeccfgCurrentInfo {
                format: "SecCfg V4".to_string(),
                lock: "unlock".to_string(),
                algo: "Hw".to_string(),
                address: 0x1000,
            })
            .log_line()
            .as_deref(),
            Some("SECCFG-CURRENT: SecCfg V4 | lock=unlock | algo=Hw | at=0x1000")
        );
        assert_eq!(
            JobEvent::Log("hello".to_string()).log_line().as_deref(),
            Some("hello")
        );
        assert_eq!(JobEvent::Done.log_line(), None);
        // Las particiones MTK no dejan línea (la emite la
        // cadena por el sumidero de log), pero el evento
        // lleva la tabla y los nombres.
        let tables = JobEvent::MtkPartitions {
            kind: crate::mtk::da_chain::MtkTableKind::Gpt,
            names: vec!["boot".to_string()],
        };
        assert_eq!(tables.log_line(), None);
        let JobEvent::MtkPartitions { kind, names } = &tables else {
            panic!("expected MtkPartitions, got {tables:?}");
        };
        assert_eq!(*kind, crate::mtk::da_chain::MtkTableKind::Gpt);
        assert_eq!(names, &["boot".to_string()]);
        // El listado de apps tampoco deja línea (el job
        // registra el conteo por el sumidero de log).
        assert_eq!(JobEvent::DeviceApps(vec![]).log_line(), None);
    }

    fn pit_entry_for_test(name: &str) -> crate::samsung::PitEntry {
        crate::samsung::PitEntry {
            binary_type: 0,
            device_type: 2,
            partition_id: 24,
            attributes: 0,
            update_attributes: 0,
            block_size: 0,
            block_count: 2048,
            name: name.to_string(),
            flash_filename: String::new(),
            fota_filename: String::new(),
        }
    }

    #[test]
    fn window_icon_decodes_to_256x256_rgba() {
        // El .ico embebido trae 4 entradas DIB de 32bpp; la
        // mayor (256x256) debe decodificar a RGBA8 256x256.
        let icon = super::load_window_icon().expect("el icono embebido debe decodificar");
        assert_eq!(icon.width, 256);
        assert_eq!(icon.height, 256);
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        // El icono tiene contenido (no es todo transparente).
        assert!(icon.rgba.chunks_exact(4).any(|pixel| pixel[3] > 0));
    }

    #[test]
    fn ico_decoder_rejects_garbage_and_prefers_png() {
        // Ni ICO ni PNG ni DIB: nada que decodificar.
        assert!(super::decode_ico_largest(&[]).is_none());
        assert!(super::decode_ico_largest(b"not an icon").is_none());
        // Cabecera ICO con 0 entradas.
        assert!(super::decode_ico_largest(&[0, 0, 1, 0, 0, 0]).is_none());
    }
}
