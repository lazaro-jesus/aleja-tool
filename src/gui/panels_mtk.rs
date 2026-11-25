// Paneles MTK de la GUI (egui): BROM por USB y por serie,
// subida de la DA con flash info y DRAM. El seccfg vive en
// panels_mtk_seccfg.rs, que reutiliza run_da_chain de aquí.
//
// Espejo de menu.rs (mtk_brom_info, mtk_brom_serial_info,
// mtk_list_partitions) y de main.rs::probe_da: llaman a las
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
use crate::core::format::human_size;
use crate::core::gpt::{read_gpt_table_with_reader, GptReadEvent, GptTable};
use crate::core::pmt::{read_pmt_table_with_reader, PmtReadEvent, PmtTable};
use crate::core::port_wait::PortAppearance;
use crate::core::usb_monitor::{find_device_info, DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobOutput, Panel};
use crate::gui::pickers;
use crate::mtk::da::assets::{
    DefaultAssetPath, default_da_path, default_da_status, default_da_x_path,
    default_da_x_status, default_da_xml_path, default_da_xml_status,
};
use crate::mtk::da::extensions::{validate_extension_file, ExtensionKind};
use crate::mtk::da::{
    chip_for_brom_hw_code, damode_for_brom_hw_code, extract_emi,
    select_da_for_hw_code, xf_user_area_params, BackupInspection, DaBootMode, DaMode,
    DaSession, FlashKind, LegacyFlashType, SecCfgFormat, SeccfgLockState, XFlashSession,
    XmlSession,
};
use crate::mtk::devices::{embedded_devices, MtkDevice};
use crate::mtk::procedures::{MtkEraseMode, MtkProcedure, ProcedureFiles};
use crate::mtk::{
    da_file_kind, find_mtk_serial_port, open_mtk_brom, wait_for_mtk_port, BromSerialSession,
    DaKind, MtkBromSession, MTK_PORT_WAIT_TIMEOUT,
};

use super::panels_adb::{send_block, send_line};
use super::panels_mtk_erase::mtk_erase_modes_clicked;
use super::panels_devices::{selected_device_in_modes, selected_device_line, show_output};
use super::stepper;

/// Etiqueta del job de la cadena DA (la compara el stepper
/// con app.busy; mismo literal que usa show_mtk_da al lanzar).
const MTK_DA_JOB_LABEL: &str = "MTK upload DA";

/// Estado propio de los paneles MTK. Vive en GuiApp::mtk_state.
pub struct MtkState {
    /// Ruta del fichero DA (MTK_AllInOne_DA.bin y compañía).
    pub da_path: String,
    /// Ruta del preloader (opcional): de él se extrae el blob
    /// EMI si la DA pide configuración DRAM (errorcode 0xBC3).
    pub preloader_path: String,
    /// Ruta de la extensión XFlash (da_x.bin, opcional): solo
    /// se valida en el host cuando corre el job del panel DA
    /// (tabla PTRT al final); ningún job la usa todavía.
    pub da_x_path: String,
    /// Ruta de la extensión XML (da_xml.bin, opcional): solo
    /// se valida en el host cuando corre el job del panel DA
    /// (contenedor v6 con variantes ARM y ARM64); ningún job
    /// la usa todavía.
    pub da_xml_path: String,
    /// Ruta del fichero de autenticación (.auth, opcional): se
    /// envía con SEND_AUTH antes de la DA cuando el BROM tiene
    /// DAA activo; sin él, la DA se rechaza con 0x7017.
    pub auth_path: String,
    /// Puerto serie a mano para el BROM por COM (p. ej. COM3);
    /// vacío = solo auto-detección.
    pub serial_port: String,
    /// Dispositivo del catálogo elegido en el panel de
    /// procedimientos (None = sin dispositivo: DA por
    /// defecto). Al elegirlo, sus ficheros (DA/preloader)
    /// pre-rellenan los campos de abajo y su conjunto "Wipe
    /// data" es el que usan los modos de borrado.
    pub catalog_device: Option<MtkDevice>,
    /// Salida propia del último job del panel de
    /// procedimientos (vacía = aún no se ha corrido nada).
    pub procedures_output: Vec<String>,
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
    /// Última copia de seguridad de seccfg tomada en esta
    /// sesión de la GUI (ruta, SHA-256, formato, estado y
    /// dirección): la escritura exige una copia, salvo
    /// anulación explícita.
    pub seccfg_backup: Option<SeccfgBackupRecord>,
    /// Último estado actual leído del seccfg (para la ventana
    /// de confirmación: muestra el estado actual junto al
    /// objetivo).
    pub seccfg_current: Option<SeccfgCurrentInfo>,
    /// Salida propia del último job de copia de seccfg.
    pub seccfg_backup_output: Vec<String>,
    /// Anulación explícita: escribir sin copia de seguridad
    /// tomada en esta sesión. Por defecto false.
    pub seccfg_backup_override: bool,
    /// Ruta del fichero de backup de seccfg para restaurar.
    pub seccfg_restore_path: String,
    /// Petición de restauración de seccfg ya validada (con el
    /// backup cargado y verificado en el host), esperando
    /// confirmación.
    pub seccfg_restore_pending: Option<MtkSeccfgRestoreRequest>,
    /// True mientras la ventana de confirmación de restauración
    /// de seccfg está abierta.
    pub confirm_seccfg_restore: bool,
    /// Nombre de la partición a borrar en el panel de borrado
    /// MTK (por defecto "frp"; la lista GPT del panel de DA lo
    /// rellena con los nombres del equipo).
    pub erase_partition_name: String,
    /// Backup sparse de userdata en el panel de borrado MTK
    /// (opcional, por defecto false): si está marcado y la
    /// partición a borrar es userdata, se guarda primero una
    /// copia sparse (solo bloques con datos); sin marcar,
    /// userdata se borra sin copia.
    pub erase_backup_userdata_sparse: bool,
    /// Salida propia del último job de borrado MTK.
    pub erase_output: Vec<String>,
    /// Error de validación del formulario de borrado MTK.
    pub erase_error: String,
    /// True mientras la ventana de confirmación de borrado MTK
    /// está abierta.
    pub confirm_mtk_erase: bool,
    /// Petición de borrado MTK ya validada, esperando
    /// confirmación.
    pub erase_pending: Option<MtkEraseRequest>,
    /// Petición de borrado MTK por modos (Wipe FRP / Wipe
    /// data / Wipe FRP and data) ya validada, esperando
    /// confirmación. La ventana vive en el panel de borrado.
    pub erase_modes_pending: Option<MtkEraseModesRequest>,
    /// True mientras la ventana de confirmación de borrado
    /// por modos está abierta.
    pub confirm_mtk_erase_modes: bool,
    /// Ruta del fichero de copia (.bin raw o sparse) para
    /// restaurar una partición en el panel de borrado MTK.
    pub restore_backup_path: String,
    /// Salida propia del último job de restauración MTK.
    pub restore_output: Vec<String>,
    /// Error de validación del formulario de restauración MTK.
    pub restore_error: String,
    /// True mientras la ventana de confirmación de
    /// restauración MTK está abierta.
    pub confirm_mtk_restore: bool,
    /// Petición de restauración MTK ya validada, esperando
    /// confirmación.
    pub restore_pending: Option<MtkRestoreRequest>,
    /// Inspección de la copia a restaurar (sidecar + formato
    /// + tamaño + SHA-256), leída al pulsar el botón: la
    /// ventana de confirmación la muestra.
    pub restore_inspection: Option<BackupInspection>,
    /// Nombres de partición de la última GPT/PMT leída por la
    /// cadena DA (centinelas MTK-GPT/MTK-PMT del log): el
    /// desplegable del panel de borrado los ofrece para no
    /// tener que escribir el nombre a mano.
    pub gpt_partition_names: Vec<String>,
}

impl Default for MtkState {
    fn default() -> Self {
        Self {
            // DA por defecto: la AllInOne de Oppo en disco
            // (mtk-da/ junto al .exe o assets/mtk-da/ del
            // repo; o el nombre histórico si no se encuentra).
            da_path: default_da_path(),
            da_x_path: default_da_x_path(),
            da_xml_path: default_da_xml_path(),
            preloader_path: String::new(),
            auth_path: String::new(),
            serial_port: String::new(),
            catalog_device: None,
            procedures_output: Vec::new(),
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
            seccfg_backup: None,
            seccfg_current: None,
            seccfg_backup_output: Vec::new(),
            seccfg_backup_override: false,
            seccfg_restore_path: String::new(),
            seccfg_restore_pending: None,
            confirm_seccfg_restore: false,
            erase_partition_name: "frp".to_string(),
            erase_backup_userdata_sparse: false,
            erase_output: Vec::new(),
            erase_error: String::new(),
            confirm_mtk_erase: false,
            erase_pending: None,
            erase_modes_pending: None,
            confirm_mtk_erase_modes: false,
            restore_backup_path: String::new(),
            restore_output: Vec::new(),
            restore_error: String::new(),
            confirm_mtk_restore: false,
            restore_pending: None,
            restore_inspection: None,
            gpt_partition_names: Vec::new(),
        }
    }
}

/// Una copia de seguridad de seccfg guardada en disco: lo que
/// la ventana de confirmación y el botón Write necesitan saber
/// de ella. La rellenan los centinelas SECCFG-BACKUP del log
/// (véase panels_mtk_seccfg::note_seccfg_line).
#[derive(Debug, Clone)]
pub struct SeccfgBackupRecord {
    /// Ruta completa del .bin guardado.
    pub path: String,
    /// SHA-256 de los bytes guardados (hex).
    pub sha256: String,
    /// Formato del backup ("V3" / "V4").
    pub format: String,
    /// Estado de bloqueo leído (p. ej. "default (locked)").
    pub lock: String,
    /// Dirección en flash donde estaba el seccfg.
    pub address: u64,
}

impl SeccfgBackupRecord {
    /// Resumen en una línea (para el panel y el log).
    pub fn display(&self) -> String {
        format!(
            "{} ({} sha256={}..., lock {}, at 0x{:x})",
            self.path,
            self.format,
            &self.sha256[..self.sha256.len().min(12)],
            self.lock,
            self.address
        )
    }
}

/// Estado actual del seccfg leído del equipo: lo que la
/// ventana de confirmación muestra junto al estado objetivo.
/// Lo rellenan los centinelas SECCFG-CURRENT del log (véase
/// panels_mtk_seccfg::note_seccfg_line).
#[derive(Debug, Clone)]
pub struct SeccfgCurrentInfo {
    /// Formato leído ("V3" / "V4").
    pub format: String,
    /// Estado de bloqueo actual (p. ej. "unlock").
    pub lock: String,
    /// Algoritmo con el que verificó el hash (Sha, SW, Hw...).
    pub algo: String,
    /// Dirección en flash donde está el seccfg.
    pub address: u64,
}

impl SeccfgCurrentInfo {
    /// Resumen en una línea (para el panel y la ventana de
    /// confirmación).
    pub fn display(&self) -> String {
        format!(
            "{} lock={} algo={} at 0x{:x}",
            self.format, self.lock, self.algo, self.address
        )
    }
}

/// Una petición de borrado MTK ya validada en el hilo de UI:
/// lo que necesita el job de borrado además de la cadena DA
/// (que se repite dentro de cada job).
#[derive(Debug, Clone)]
pub struct MtkEraseRequest {
    /// Ruta del fichero DA.
    pub da_path: String,
    /// Ruta del preloader (opcional, para el EMI/DRAM).
    pub preloader_path: String,
    /// Nombre de la partición a borrar ("frp", "userdata", ...).
    pub partition_name: String,
    /// Backup sparse de userdata antes de borrar (solo
    /// aplica si la partición es userdata; opcional).
    pub backup_userdata_sparse: bool,
}

/// Una petición de borrado MTK por modos (Wipe FRP / Wipe
/// data / Wipe FRP and data) ya validada en el hilo de UI:
/// el job resuelve el plan (modo + conjunto del modelo +
/// tabla del equipo) y borra en dos fases (copias primero,
/// borrado después) en una sola sesión.
#[derive(Debug, Clone)]
pub struct MtkEraseModesRequest {
    /// Ruta del fichero DA.
    pub da_path: String,
    /// Ruta del preloader (opcional, para el EMI/DRAM).
    pub preloader_path: String,
    /// Modo de borrado elegido.
    pub mode: MtkEraseMode,
    /// Conjunto "Wipe data" del modelo del catálogo (None =
    /// valor por defecto: solo userdata). Solo aplica a los
    /// modos con datos (Wipe data y Wipe FRP and data).
    pub catalog_set: Option<Vec<String>>,
    /// Etiqueta del dispositivo del catálogo (vacía = sin
    /// dispositivo elegido).
    pub device_label: String,
    /// Backup sparse de userdata antes de borrar (solo
    /// aplica si userdata está en el plan; opcional).
    pub backup_userdata_sparse: bool,
}

/// Petición de restauración de partición MTK (panel de
/// borrado): copia .bin (raw o sparse) ya inspeccionada.
/// La partición destino sale del sidecar de la copia; si la
/// copia no tiene sidecar, se usa el nombre del panel.
#[derive(Clone)]
pub struct MtkRestoreRequest {
    /// Ruta del fichero DA.
    pub da_path: String,
    /// Ruta del preloader (opcional, para el EMI/DRAM).
    pub preloader_path: String,
    /// Ruta de la copia .bin a restaurar.
    pub backup_path: String,
    /// Nombre de la partición destino (vacío = del sidecar).
    pub partition_name: String,
}

/// Centinela del job al log: nombres de la GPT leída.
/// Formato: `MTK-GPT: <nombre>, <nombre>, ...`. Lo parsea
/// note_mtk_da_line (llamada desde GuiApp::log_job_line) para
/// guardar la lista en MtkState::gpt_partition_names: el
/// desplegable del panel de borrado la ofrece para no tener
/// que escribir el nombre a mano.
pub(crate) const MTK_GPT_SENTINEL: &str = "MTK-GPT:";
/// Centinela del job al log: nombres de la PMT leída (NAND).
/// Formato: `MTK-PMT: <nombre>, <nombre>, ...`. Igual que
/// MTK-GPT, pero para la tabla PMT.
pub(crate) const MTK_PMT_SENTINEL: &str = "MTK-PMT:";

/// Registra una línea de un job MTK con cadena DA: si es un
/// centinela de tabla de particiones, actualiza la lista de
/// nombres del panel de borrado. La llama GuiApp al recibir la
/// línea por el canal, antes de cualquier truncado. Las líneas
/// que no son centinelas se ignoran.
pub(crate) fn note_mtk_da_line(state: &mut MtkState, line: &str) {
    for sentinel in [MTK_GPT_SENTINEL, MTK_PMT_SENTINEL] {
        if let Some(rest) = line.strip_prefix(sentinel) {
            let names: Vec<String> = rest
                .split(',')
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect();
            if !names.is_empty() {
                state.gpt_partition_names = names;
            }
            return;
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
    /// true si el operador anuló explícitamente la copia de
    /// seguridad: el job de escritura escribe sin tomar copia
    /// antes. Por defecto false: el job toma una copia fresca
    /// y cancela la escritura si la copia falla.
    pub skip_backup: bool,
}

/// Una petición de restauración de seccfg ya validada en el
/// hilo de UI: el backup se carga y se verifica en el host
/// antes de abrir la ventana de confirmación, así que el job
/// solo tiene que correr la cadena DA y restaurar (que
/// vuelve a verificar con la sesión, por si el hash es HW).
#[derive(Debug, Clone)]
pub struct MtkSeccfgRestoreRequest {
    /// Ruta del fichero DA.
    pub da_path: String,
    /// Ruta del preloader (opcional, para el EMI/DRAM).
    pub preloader_path: String,
    /// Dirección explícita del seccfg, si se dio.
    pub explicit_address: Option<u64>,
    /// Ruta del fichero .bin del backup (para el log).
    pub backup_path: String,
    /// SHA-256 de los bytes del backup (del load, para la
    /// ventana de confirmación).
    pub backup_sha256: String,
    /// Bytes del backup, ya verificados en el host.
    pub backup_bytes: Vec<u8>,
    /// Formato del backup (V3 o V4).
    pub format: SecCfgFormat,
    /// Estado de bloqueo del backup (del sidecar).
    pub target_lock: String,
    /// Algoritmo del backup (del sidecar).
    pub target_algo: String,
    /// Dirección del backup (del sidecar), si la había.
    pub target_address: Option<u64>,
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
/// MTK: procedimientos — el punto de entrada del módulo
/// MTK. Selector de dispositivo del catálogo (sus ficheros
/// pre-rellenan DA/preloader; su conjunto "Wipe data" es el
/// que usan los modos de borrado), campos de DA/preloader/
/// extensiones compartidos con el panel de DA, y la lista de
/// procedimientos: Read Info y Read partitions corren su job
/// aquí mismo (salida en este panel); Partition manager
/// cambia al panel de borrado/restauración; los tres modos
/// de borrado preparan su petición y cambian al panel de
/// borrado, donde vive la ventana de confirmación y la
/// salida del borrado.
pub fn show_mtk_procedures(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTK: procedimientos");
    ui.label("Pick the device, then run a procedure. Read-only procedures run here; the erasing ones ask for confirmation in the Partition manager panel.");
    let devices = embedded_devices();
    let selected_label = match &app.mtk_state.catalog_device {
        Some(device) => device.display(),
        None => "(sin dispositivo: DA por defecto)".to_string(),
    };
    ui.label("Dispositivo del catálogo:");
    egui::ComboBox::from_label("Model")
        .selected_text(selected_label)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(
                    app.mtk_state.catalog_device.is_none(),
                    "(sin dispositivo: DA por defecto)",
                )
                .clicked()
            {
                app.mtk_state.catalog_device = None;
            }
            for device in &devices {
                let selected = app.mtk_state.catalog_device.as_ref().is_some_and(
                    |current| current.model_code == device.model_code,
                );
                if ui.selectable_label(selected, device.display()).clicked() {
                    // Pre-rellenar los ficheros que el
                    // catálogo sí conoce; lo que no conoce
                    // (preloader) deja el campo como estaba.
                    let files = ProcedureFiles::resolve(Some(device));
                    if device.da_path().is_some() {
                        app.mtk_state.da_path = files.da_path;
                    }
                    if device.preloader.is_some() {
                        app.mtk_state.preloader_path = files.preloader_path;
                    } else if let Some(previous) = &app.mtk_state.catalog_device {
                        // El modelo anterior sí traía preloader
                        // en el catálogo y la ruta actual es esa
                        // misma: venía del catálogo, no la
                        // escribió el usuario; limpiarla para no
                        // inyectar el EMI de otro modelo cuando
                        // la DA pida la configuración DRAM.
                        if let Some(previous_preloader) = &previous.preloader {
                            if app.mtk_state.preloader_path == *previous_preloader {
                                app.mtk_state.preloader_path.clear();
                            }
                        }
                    }
                    app.mtk_state.catalog_device = Some(device.clone());
                }
            }
        });
    if let Some(device) = &app.mtk_state.catalog_device {
        ui.label(device.detail());
        match &device.wipe_data_partitions {
            Some(set) => {
                let source = device
                    .wipe_data_source
                    .as_deref()
                    .unwrap_or("recovery del modelo");
                ui.label(format!(
                    "Wipe data: {} (confirmado por: {})",
                    set.join(", "),
                    source
                ));
            }
            None => {
                ui.label("Wipe data: userdata (valor por defecto; conjunto sin confirmar por el recovery de este modelo).");
            }
        }
        if device.da.is_none() {
            ui.label("DA: sin DA catalogado para este modelo (se usa el DA por defecto).");
        }
        if device.preloader.is_none() {
            ui.label("Preloader/EMI: pendiente (sale del firmware del equipo).");
        }
    } else if devices.is_empty() {
        ui.label("Catálogo vacío: no se pudo cargar assets/mtk-devices.json.");
    }
    ui.label("DA file:");
    pickers::da_file_field(ui, &mut app.mtk_state.da_path);
    if let DefaultAssetPath::Missing(name) = default_da_status() {
        ui.label(format!(
            "DA por defecto no encontrado en disco ({name}): pon la ruta con Browse…"
        ));
    }
    ui.label("Preloader file (optional, for the EMI blob if the DA needs DRAM config):");
    pickers::open_file_field(
        ui,
        &mut app.mtk_state.preloader_path,
        pickers::BIN_FILTERS,
        None,
    );
    ui.label("EMI: se extrae del preloader cuando la DA pide configuración DRAM (errorcode 0xBC3); no es un fichero aparte.");
    ui.label("Auth file (optional, for DAA — sent with SEND_AUTH before the DA):");
    pickers::open_file_field(
        ui,
        &mut app.mtk_state.auth_path,
        pickers::AUTH_FILTERS,
        None,
    );
    ui.label("DA extension for XFlash (da_x.bin, optional — checked on the host when the job runs; no job uses it yet):");
    pickers::da_x_file_field(ui, &mut app.mtk_state.da_x_path);
    ui.label("DA extension for XML (da_xml.bin, optional — checked on the host when the job runs; no job uses it yet):");
    pickers::da_xml_file_field(ui, &mut app.mtk_state.da_xml_path);
    ui.separator();
    ui.label("Procedimientos:");
    let busy = app.is_busy();
    for procedure in MtkProcedure::ALL {
        ui.horizontal(|ui| {
            ui.label(procedure.label());
            ui.label(procedure.description());
            if ui
                .add_enabled(!busy, egui::Button::new("Run"))
                .clicked()
            {
                run_procedure_from_hub(app, procedure);
            }
        });
    }
    show_output(ui, &app.mtk_state.procedures_output, app.is_busy());
}

/// Lanza un procedimiento desde el panel de procedimientos
/// (hilo de UI, nunca USB): los de solo lectura lanzan su
/// job con salida en este panel; Partition manager cambia
/// de panel; los modos de borrado validan, preparan la
/// petición y cambian al panel de borrado (donde vive la
/// ventana de confirmación y la salida del borrado).
fn run_procedure_from_hub(app: &mut GuiApp, procedure: MtkProcedure) {
    match procedure {
        MtkProcedure::ReadInfo => {
            // Sin equipo seleccionado no se falla: el job
            // espera a que aparezca el puerto MTK (ver
            // resolve_mtk_brom_session).
            let selected =
                selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
            app.spawn_job("MTK Read Info", JobOutput::MtkProcedures, move |tx| {
                mtk_brom_job(&tx, selected);
            });
        }
        MtkProcedure::ReadPartitions => {
            let selected =
                selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
            let da_path = app.mtk_state.da_path.trim().to_string();
            // Vacío vale: run_da_chain elige solo el DA por el
            // chip del equipo (ver select_da_for_hw_code).
            let preloader_path = app.mtk_state.preloader_path.trim().to_string();
            let da_x_path = app.mtk_state.da_x_path.trim().to_string();
            let da_xml_path = app.mtk_state.da_xml_path.trim().to_string();
            let auth_path = app.mtk_state.auth_path.trim().to_string();
            app.spawn_job(
                "MTK Read partitions",
                JobOutput::MtkProcedures,
                move |tx| {
                    let Some(session) = resolve_mtk_brom_session(&tx, selected) else {
                        return;
                    };
                    let Some(mut chain) = run_da_chain(
                        &tx,
                        session,
                        &da_path,
                        &preloader_path,
                        &da_x_path,
                        &da_xml_path,
                        &auth_path,
                    ) else {
                        return;
                    };
                    match chain.session.finish() {
                        Ok(()) => send_line(&tx, "DA finished"),
                        Err(error) => send_line(&tx, &format!("DA finish failed: {error}")),
                    }
                },
            );
        }
        MtkProcedure::PartitionManager => {
            app.panel = Panel::MtkErase;
        }
        MtkProcedure::WipeFrp | MtkProcedure::WipeData | MtkProcedure::WipeFrpAndUserdata => {
            let Some(mode) = procedure.erase_mode() else {
                return;
            };
            mtk_erase_modes_clicked(app, mode);
            // La salida del borrado (y su ventana de
            // confirmación) vive en el panel de borrado.
            app.panel = Panel::MtkErase;
        }
    }
}

pub fn show_mtk_brom(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTK: BROM handshake + chip info");
    ui.label(selected_device_line(app));
    ui.label(
        "Handshake with the BROM/Preloader, then chip info, target config, ME ID and device info.",
    );
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("BROM handshake + chip info"))
        .clicked()
    {
        // Sin equipo seleccionado no se falla: el job espera a
        // que aparezca el puerto MTK (ver resolve_mtk_brom_session).
        let selected =
            selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
        app.spawn_job("MTK BROM info", JobOutput::MtkBrom, move |tx| {
            mtk_brom_job(&tx, selected);
        });
    }
    show_output(ui, &app.mtk_state.brom_output, app.is_busy());
}

/// Espera a que aparezca el puerto MTK y dice cómo apareció
/// (USB o serie), sin decidir qué hacer con él. Núcleo común de
/// resolve_mtk_brom_session (abre la sesión por el transporte
/// que apareció) y de mtk_brom_job (Read Info). Hilo de trabajo,
/// nunca UI.
fn wait_for_mtk_device(
    tx: &Sender<String>,
    selected: Option<UsbDevice>,
) -> Option<PortAppearance> {
    if let Some(device) = selected {
        if find_device_info(device.id).is_some() {
            return Some(PortAppearance::Usb(device));
        }
        send_line(
            tx,
            "The selected device disconnected; waiting for the MTK port to appear...",
        );
    } else {
        send_line(
            tx,
            "No MTK device in BROM/Preloader is selected. Waiting for the MTK port to appear (connect or power on the phone in BROM/Preloader mode; press Stop to cancel)...",
        );
    }
    match wait_for_mtk_port(MTK_PORT_WAIT_TIMEOUT) {
        Some(PortAppearance::Usb(device)) => {
            send_line(tx, &format!("MTK port appeared: {}", device.display()));
            Some(PortAppearance::Usb(device))
        }
        Some(PortAppearance::Serial(port)) => Some(PortAppearance::Serial(port)),
        None => {
            if let Some(port) = find_mtk_serial_port() {
                send_line(
                    tx,
                    &format!(
                        "No MTK port appeared within 120 s. There is an MTK serial port ({port}): use the 'MTK BROM over COM' panel."
                    ),
                );
            } else {
                send_line(tx, "No MTK port appeared within 120 s.");
            }
            None
        }
    }
}

/// Resuelve la sesión BROM de un job MTK (hilo de trabajo, nunca
/// UI). Si el panel tenía un equipo seleccionado y sigue presente,
/// es ese; si no, NO falla con "No device selected": espera a que
/// aparezca el puerto MTK (el usuario conecta o enciende el
/// teléfono en modo BROM/Preloader; botón Stop para cancelar) y
/// solo entonces sigue. El puerto puede aparecer por USB o por
/// serie (driver VCOM): la sesión se abre por el transporte que
/// apareció. La comparten los jobs de DA, borrado, restauración,
/// seccfg y Read Info.
pub(crate) fn resolve_mtk_brom_session(
    tx: &Sender<String>,
    selected: Option<UsbDevice>,
) -> Option<MtkBromSession> {
    let appearance = wait_for_mtk_device(tx, selected)?;
    if let PortAppearance::Serial(port) = &appearance {
        send_line(
            tx,
            &format!(
                "The MTK port appeared as {port} (VCOM driver): using the serial connection."
            ),
        );
    }
    match open_mtk_brom(appearance) {
        Ok(session) => Some(session),
        Err(error) => {
            send_line(tx, &format!("Could not open BROM: {error}"));
            None
        }
    }
}

/// Trabajo del job del BROM (hilo de trabajo, nunca UI).
/// pub(crate): lo comparte el panel de BROM y el panel de
/// procedimientos (Read Info corre este mismo job). La sesión se
/// abre por el transporte que apareció (USB o serie, ver
/// resolve_mtk_brom_session): la información se lee igual por los
/// dos (handshake + chip info + target config + ME ID + el bloque
/// DeviceInfo de read_mtk_info).
pub(crate) fn mtk_brom_job(tx: &Sender<String>, selected: Option<UsbDevice>) {
    let Some(mut session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    print_mtk_brom_info(tx, &mut session);
}

/// Imprime el bloque de info BROM por la sesión ya abierta
/// (handshake + chip info + target config + ME ID + DeviceInfo):
/// lo mismo por USB que por serie, con las mismas líneas. La
/// comparten el Read Info y el panel BROM por COM.
fn print_mtk_brom_info(tx: &Sender<String>, session: &mut MtkBromSession) {
    send_line(tx, &format!("MTK: BROM handshake on {}", session.display()));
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
    match read_mtk_info(session) {
        Ok(info) => send_block(tx, &info.display()),
        Err(error) => send_line(tx, &format!("Device info failed: {error}")),
    }
}

/// MTK: handshake BROM por puerto serie COM, como
/// menu.rs::mtk_brom_serial_info. Para equipos que no enumeran
/// por USB o van con el driver VCOM. Conecta el equipo
/// apagado: el puerto aparece al enchufarlo. 115200 8N1, sin
/// tocar RTS/DTR. Al final lee el bloque DeviceInfo con
/// read_mtk_info, igual que el flujo por USB.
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
    let session = match BromSerialSession::open() {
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
    let mut session = MtkBromSession::Serial(session);
    print_mtk_brom_info(tx, &mut session);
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
    let table = read_gpt_table_with_reader(
        total_size_bytes,
        &mut |bytes_needed| da.read_flash(0, bytes_needed),
        &mut |event| match event {
            GptReadEvent::Found {
                partition_count,
                sector_size,
            } => {
                send_line(
                    tx,
                    &format!(
                        "GPT ({} partitions, sector {}):",
                        partition_count, sector_size
                    ),
                );
            }
            GptReadEvent::Partition(display) => {
                send_line(tx, &format!("  {display}"));
            }
            GptReadEvent::ParseFailed { sector_size, error } => {
                send_line(
                    tx,
                    &format!("GPT parse failed (sector {sector_size}): {error}"),
                );
            }
            GptReadEvent::ReadFailed { sector_size, error } => {
                send_line(
                    tx,
                    &format!("GPT read failed (sector {sector_size}): {error}"),
                );
            }
        },
    );
    if let Some(table) = &table {
        // Centinela con los nombres, para el desplegable del
        // panel de borrado.
        let names: Vec<String> = table
            .partitions
            .iter()
            .map(|partition| partition.name.clone())
            .collect();
        send_line(tx, &format!("MTK-GPT: {}", names.join(", ")));
    }
    table
}

/// Lee la GPT por la DA XFlash (espejo de read_gpt_table):
/// primeros 34 sectores por lectura cruda del área de
/// usuario, con sector de 512 primero y 4096 si no hay GPT.
/// Solo se llama con el tamaño del flash ya conocido.
fn read_gpt_table_xflash(
    tx: &Sender<String>,
    xf: &mut XFlashSession,
    total_size_bytes: u64,
    kind: FlashKind,
) -> Option<GptTable> {
    let Ok((storage, parttype)) = xf_user_area_params(kind) else {
        send_line(tx, "XFlash GPT: unknown flash kind, no user-area params");
        return None;
    };
    let table = read_gpt_table_with_reader(
        total_size_bytes,
        &mut |bytes_needed| xf.read_data(storage, parttype, 0, bytes_needed as u64),
        &mut |event| match event {
            GptReadEvent::Found {
                partition_count,
                sector_size,
            } => {
                send_line(
                    tx,
                    &format!(
                        "GPT ({} partitions, sector {}):",
                        partition_count, sector_size
                    ),
                );
            }
            GptReadEvent::Partition(display) => {
                send_line(tx, &format!("  {display}"));
            }
            GptReadEvent::ParseFailed { sector_size, error } => {
                send_line(
                    tx,
                    &format!("GPT parse failed (sector {sector_size}): {error}"),
                );
            }
            GptReadEvent::ReadFailed { sector_size, error } => {
                send_line(
                    tx,
                    &format!("GPT read failed (sector {sector_size}): {error}"),
                );
            }
        },
    );
    if let Some(table) = &table {
        // Centinela con los nombres, para el desplegable del
        // panel de borrado (igual que la GPT legacy).
        let names: Vec<String> = table
            .partitions
            .iter()
            .map(|partition| partition.name.clone())
            .collect();
        send_line(tx, &format!("MTK-GPT: {}", names.join(", ")));
    }
    table
}

/// Valida los ficheros de extensión (da_x.bin / da_xml.bin)
/// en el host y deja el resultado en el log del job
/// ("da_x.bin OK, PTRT presente" o el motivo claro del
/// fallo). Nunca bloquea la cadena: un fichero inválido solo
/// se reporta, y un campo vacío (extensión no configurada)
/// no se valida.
fn validate_extension_paths(tx: &Sender<String>, da_x_path: &str, da_xml_path: &str) {
    for (kind, path) in [
        (ExtensionKind::XFlash, da_x_path),
        (ExtensionKind::Xml, da_xml_path),
    ] {
        let path = path.trim();
        if path.is_empty() {
            continue;
        }
        match validate_extension_file(kind, path) {
            Ok(summary) => send_line(tx, &summary),
            Err(error) => send_line(tx, &format!("{error}")),
        }
    }
}

/// Cadena BROM -> DA1 -> setup -> DA2 (hilo de trabajo, nunca
/// UI): espejo de main.rs::probe_da, con una diferencia: el
/// setup va por send_setup_with_dram, que cubre el caso sin
/// DRAM (devuelve None) y el flujo 0xBC3 con el blob EMI del
/// preloader que se le pase. Devuelve la sesión DA2 en marcha
/// con su GPT/PMT, o None si no hay sesión con la que seguir
/// (el motivo ya quedó en el log). No llama a finish(): quien
/// recibe la cadena hace su operación y luego la termina.
/// `da_x_path` / `da_xml_path` solo se validan en el host al
/// inicio (sin USB, sin bloquear); los jobs legacy pasan
/// cadenas vacías (extensiones no configuradas).
/// `auth_path` es el fichero .auth (vacío = sin auth): si se
/// da uno y el BROM tiene DAA activo, se envía con SEND_AUTH
/// antes de la DA; sin él, la DA se rechaza con 0x7017.
/// El fail-open es deliberado: si target_config() no se puede
/// leer, el fichero se envía igual (es una petición explícita
/// del usuario y el BROM es la autoridad final sobre si el auth
/// es válido). Los jobs legacy (erase/seccfg) pasan ""
/// deliberadamente: el auth solo está cableado en la cadena DA
/// principal; si un job legacy necesita DAA, se añadirá en un
/// lote posterior.
pub(crate) fn run_da_chain(
    tx: &Sender<String>,
    mut session: MtkBromSession,
    da_path: &str,
    preloader_path: &str,
    da_x_path: &str,
    da_xml_path: &str,
    auth_path: &str,
) -> Option<DaChain> {
    // Validación de las extensiones en el host, sin USB y
    // antes de tocar el equipo (véase validate_extension_paths).
    validate_extension_paths(tx, da_x_path, da_xml_path);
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
    // Qué DA usar lo decide el chip: la ruta del panel es solo
    // la pista (si no cubre el chip, se busca solo entre los DA
    // del paquete y de la carpeta mtk-da/).
    let selection = match select_da_for_hw_code(hw_code, da_path) {
        Ok(selection) => selection,
        Err(error) => {
            send_line(tx, &format!("DA select failed: {error}"));
            return None;
        }
    };
    if selection.auto_picked {
        send_line(
            tx,
            &format!(
                "DA auto: {} (la ruta pedida no cubría el chip)",
                selection.path
            ),
        );
    } else {
        send_line(tx, &format!("DA: {}", selection.path));
    }
    let da_file = selection.data;
    let da = selection.file;
    let Some(entry) = da.find_entry_for_brom_hw_code(hw_code) else {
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
    // Auth de DAA (SEND_AUTH 0xE2), solo si se dio un fichero:
    // con DAA activo el BROM rechaza la DA sin auth previo
    // (0x7017). Si el target_config no se puede leer, se envía
    // igual: el fichero es una petición explícita del usuario y
    // el BROM es la autoridad final sobre si el auth es válido.
    // Si dice DAA off, no se envía. Sin fichero, el flujo sigue
    // como antes.
    if !auth_path.is_empty() {
        let send = match session.target_config() {
            Ok(config) => {
                if config.daa {
                    true
                } else {
                    send_line(tx, "DAA off, auth file not sent.");
                    false
                }
            }
            Err(error) => {
                send_line(
                    tx,
                    &format!("target config read failed: {error} (sending the auth file anyway)"),
                );
                true
            }
        };
        if send {
            match crate::mtk::read_auth_file(auth_path) {
                Ok(auth_data) => {
                    if let Err(error) = session.send_auth(&auth_data) {
                        send_line(tx, &format!("send_auth failed: {error}"));
                        return None;
                    }
                    send_line(tx, "auth accepted (SEND_AUTH OK)");
                }
                Err(error) => {
                    send_line(
                        tx,
                        &format!("Could not read auth file {auth_path}: {error}"),
                    );
                    return None;
                }
            }
        }
    }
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
    // Blob EMI del preloader, solo si se dio uno: sin él, el
    // flujo 0xBC3 se para con el id DRAM. Lo usan la DA legacy
    // (send_setup_with_dram) y la XFlash (setup_da1).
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
    // Protocolo por chip (damode): la tabla dice si el chip
    // habla Legacy, XFlash o XML. Si el chip no está en la
    // tabla, se cae al marcador del fichero (V6 -> XML, resto
    // -> Legacy); un fichero sin marcador no se arranca.
    let damode = match damode_for_brom_hw_code(hw_code) {
        Some(damode) => {
            if let Some(chip) = chip_for_brom_hw_code(hw_code) {
                send_line(
                    tx,
                    &format!(
                        "Chip {}: protocolo {} (dacode 0x{:04x})",
                        chip.name,
                        damode.label(),
                        chip.dacode
                    ),
                );
            }
            damode
        }
        None => match da_file_kind(&da_file) {
            DaKind::V6 => DaMode::Xml,
            DaKind::Legacy => DaMode::Legacy,
            DaKind::Unknown => {
                send_line(
                    tx,
                    &format!(
                        "chip 0x{hw_code:04x} no está en la tabla de chips y el fichero DA no se reconoce"
                    ),
                );
                return None;
            }
        },
    };
    let channel = session.into_channel();
    match damode {
        DaMode::Legacy => {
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
                                    "DRAM configured: ret {} type 0x{:02x} chip_select {} size {} (checksum 0x{:04x})",
                                    dram.ret, dram.ram_type, dram.chip_select, human_size(dram.size), dram.checksum
                                ),
                            ),
                            None => send_line(tx, "No DRAM config needed."),
                        }
                        match da_session.expect_soc_ok() {
                            Ok(()) => match da_session.boot_to_da2(da2, da2_region.load_address) {
                                Ok(()) => {
                                    da2_running = true;
                                    send_line(tx, "DA2 running");
                                }
                                Err(error) => send_line(tx, &format!("DA2 boot failed: {error}")),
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
                            let table = read_pmt_table_with_reader(
                                || da_session.read_pmt(),
                                &mut |event| match event {
                                    PmtReadEvent::Found { partition_count } => {
                                        send_line(
                                            tx,
                                            &format!("PMT ({} partitions):", partition_count),
                                        );
                                    }
                                    PmtReadEvent::Partition(display) => {
                                        send_line(tx, &format!("  {display}"));
                                    }
                                    PmtReadEvent::ReadFailed { error } => {
                                        send_line(tx, &format!("PMT read failed: {error}"));
                                    }
                                },
                            );
                            if let Some(table) = &table {
                                // Centinela con los nombres,
                                // para el desplegable del panel
                                // de borrado (igual que la GPT).
                                let names: Vec<String> = table
                                    .partitions
                                    .iter()
                                    .map(|partition| partition.name.clone())
                                    .collect();
                                send_line(tx, &format!("MTK-PMT: {}", names.join(", ")));
                            }
                            pmt = table;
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
        DaMode::XFlash => {
            // La DA1 XFlash ya escucha tras el jump: sync +
            // setup + DA2 + flash info + GPT. No devuelve
            // DaChain (la sesión XFlash aún no se unifica con
            // la legacy para borrar/escribir particiones): el
            // panel deja constancia de que la DA funciona y de
            // lo que se leyó.
            let mut xf = XFlashSession::start(channel);
            xf.set_dacode(entry.hw_code as u32);
            match xf.get_packet_length() {
                Ok((write, read)) => send_line(
                    tx,
                    &format!("XFlash packet length: write {write}, read {read}"),
                ),
                Err(error) => {
                    send_line(tx, &format!("XFlash packet length failed: {error}"));
                    // Apagar la DA antes de soltar la sesión:
                    // si no, el equipo queda en modo DA.
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            match xf.setup_da1(emi.as_ref().map(|blob| blob.data.as_slice())) {
                Ok(()) => send_line(tx, "XFlash DA1 setup OK"),
                Err(error) => {
                    send_line(tx, &format!("XFlash DA1 setup failed: {error}"));
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            let (Some(da2), Some(da2_region)) = (da2, da2_region) else {
                send_line(tx, "DA entry has no DA2 bytes");
                let _ = xf.shutdown(false, false, DaBootMode::Normal);
                return None;
            };
            match xf.boot_to_da2(da2, da2_region.load_address) {
                Ok(()) => send_line(tx, "DA2 running"),
                Err(error) => {
                    send_line(tx, &format!("XFlash DA2 boot failed: {error}"));
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            match xf.get_storage_info() {
                Ok(flash_info) => {
                    send_line(tx, &format!("    {}", flash_info.display()));
                    if matches!(flash_info.kind, FlashKind::Emmc | FlashKind::Ufs) {
                        if let Some(total) = flash_info.total_size_bytes {
                            let _ = read_gpt_table_xflash(tx, &mut xf, total, flash_info.kind);
                        }
                    }
                    if matches!(flash_info.kind, FlashKind::Nand) {
                        send_line(
                            tx,
                            "NAND: PMT read on XFlash is not implemented yet.",
                        );
                    }
                }
                Err(error) => {
                    send_line(tx, &format!("XFlash storage info failed: {error}"));
                }
            }
            match xf.shutdown(false, false, DaBootMode::Normal) {
                Ok(()) => send_line(tx, "XFlash DA finished"),
                Err(error) => {
                    send_line(tx, &format!("XFlash shutdown failed: {error}"));
                }
            }
            send_line(
                tx,
                "XFlash: DA running and flash read OK. Partition ops on XFlash need the session unification (next step).",
            );
            None
        }
        DaMode::Xml => {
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
    }
}

/// MTK: sube la DA y lee la flash info (con GPT/PMT), como
/// menu.rs::mtk_list_partitions (Read partitions). Solo lectura.
pub fn show_mtk_da(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("MTK: upload DA + read flash info");
    ui.label(selected_device_line(app));
    ui.label("Uploads the DA1 for this hw_code, runs the DA1 setup (with DRAM/EMI if the DA asks for it), boots DA2 and reads the flash info, GPT and PMT. Read-only.");
    ui.label("DA file:");
    pickers::da_file_field(ui, &mut app.mtk_state.da_path);
    if let DefaultAssetPath::Missing(name) = default_da_status() {
        ui.label(format!(
            "DA por defecto no encontrado en disco ({name}): pon la ruta con Browse…"
        ));
    }
    ui.label("Preloader file (optional, for the EMI blob if the DA needs DRAM config):");
    pickers::open_file_field(
        ui,
        &mut app.mtk_state.preloader_path,
        pickers::BIN_FILTERS,
        None,
    );
    ui.label("DA extension for XFlash (da_x.bin, optional — checked on the host when the job runs; no job uses it yet):");
    pickers::da_x_file_field(ui, &mut app.mtk_state.da_x_path);
    if let DefaultAssetPath::Missing(name) = default_da_x_status() {
        ui.label(format!(
            "Extensión XFlash por defecto no encontrada en disco ({name}): pon la ruta con Browse…"
        ));
    }
    ui.label("DA extension for XML (da_xml.bin, optional — checked on the host when the job runs; no job uses it yet):");
    pickers::da_xml_file_field(ui, &mut app.mtk_state.da_xml_path);
    if let DefaultAssetPath::Missing(name) = default_da_xml_status() {
        ui.label(format!(
            "Extensión XML por defecto no encontrada en disco ({name}): pon la ruta con Browse…"
        ));
    }
    // Stepper (tanda 5, lote 3): refleja la cadena real —
    // puerto BROM/Preloader, chip info + DA, DA2 + flash
    // info, GPT/PMT. Las marcas se leen de la salida del job
    // (que se vacía al lanzar cada cadena): la línea de chip
    // info empieza por "hw code 0x", la de la DA por "DA: " o
    // "DA auto: ", y "DA2 running" marca el arranque de la
    // DA2. Sin tocar el flujo: los jobs son los reales.
    let (mtk_current, mtk_finished) = {
        let output = &app.mtk_state.da_output;
        let device_ready =
            selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).is_ok();
        let running = app.busy.as_deref() == Some(MTK_DA_JOB_LABEL);
        // Marcas de la cadena en un solo recorrido de la
        // salida (función pura testeada en stepper.rs).
        let (saw_chip_info, saw_da, saw_da2, saw_finished) =
            stepper::mtk_da_markers(output);
        let tables_ready = !app.mtk_state.gpt_partition_names.is_empty();
        stepper::mtk_da_stage(
            device_ready,
            running,
            saw_chip_info,
            saw_da,
            saw_da2,
            tables_ready,
            saw_finished,
        )
    };
    stepper::show_stepper(
        ui,
        &["Puerto", "Chip info + DA", "DA2 + flash info", "GPT/PMT"],
        mtk_current,
        mtk_finished,
    );
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Upload DA + read flash info"))
        .clicked()
    {
        // Sin equipo seleccionado no se falla: el job espera a
        // que aparezca el puerto MTK (ver resolve_mtk_brom_session).
        let selected =
            selected_device_in_modes(app, &[DeviceMode::Preloader, DeviceMode::Brom]).ok();
        let da_path = app.mtk_state.da_path.trim().to_string();
        // Vacío vale: run_da_chain elige solo el DA por el
        // chip del equipo (ver select_da_for_hw_code).
        let preloader_path = app.mtk_state.preloader_path.trim().to_string();
        let da_x_path = app.mtk_state.da_x_path.trim().to_string();
        let da_xml_path = app.mtk_state.da_xml_path.trim().to_string();
        let auth_path = app.mtk_state.auth_path.trim().to_string();
        app.spawn_job(MTK_DA_JOB_LABEL, JobOutput::MtkDa, move |tx| {
            let Some(session) = resolve_mtk_brom_session(&tx, selected) else {
                return;
            };
            let Some(mut chain) = run_da_chain(
                &tx,
                session,
                &da_path,
                &preloader_path,
                &da_x_path,
                &da_xml_path,
                &auth_path,
            ) else {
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

