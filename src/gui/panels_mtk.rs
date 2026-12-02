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
// antes del finish(). El panel de DA es solo lectura. JobEvent::Done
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

use crate::device_info::read_mtk_info;
use crate::core::port_wait::PortAppearance;
use crate::core::usb_monitor::{find_device_info, DeviceMode, UsbDevice};
use crate::gui::app::{GuiApp, JobEvent, JobOutput, Panel};
use super::logos::Brand;
use crate::gui::pickers;
use crate::mtk::da::assets::{
    verify_all_assets, DefaultAssetPath, default_da_path, default_da_status, default_da_x_path,
    default_da_x_status, default_da_xml_path, default_da_xml_status,
};
use crate::mtk::da::extensions::{validate_extension_file, ExtensionKind};
use crate::mtk::da::{BackupInspection, SecCfgFormat, SeccfgLockState};
use crate::mtk::devices::{embedded_devices, MtkDevice};
use crate::mtk::da_chain::{
    run_da_chain_with_table_sink as run_da_chain_shared, ChainLang,
};
use crate::mtk::procedures::{MtkEraseMode, MtkProcedure, ProcedureFiles};
use crate::mtk::{
    find_mtk_serial_port, open_mtk_brom, wait_for_mtk_port, BromSerialSession,
    MtkBromSession, MTK_PORT_WAIT_TIMEOUT,
};

use super::panels_adb::{send_block, send_event, send_line};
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
    /// Ruta del fichero con la respuesta SLA de 256 bytes
    /// (opcional): se envía con SET_REMOTE_SEC_POLICY tras
    /// boot_to_da2 cuando la DA XFlash tiene el SLA activado;
    /// sin él, el paso se salta. El fichero debe traer la
    /// firma RSA-OAEP del reto de este arranque, calculada
    /// con la clave OEM: sin una clave OEM válida esto NO
    /// pasa el SLA/DAA de la DA (y no arregla el 0x7017 del
    /// BROM, que necesita el .auth de arriba).
    pub sla_key_path: String,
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
    /// Salida propia del último job de seccfg de este panel
    /// (lectura, copia, escritura o restauración: los cuatro
    /// comparten este buffer, así que el panel muestra un solo
    /// "Output:"). Vacía = aún no se ha corrido nada.
    pub seccfg_output: Vec<String>,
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
    /// True mientras la ventana de confirmación de Patch Misc
    /// MTK está abierta.
    pub confirm_mtk_patch_misc: bool,
    /// Petición de Patch Misc MTK ya validada, esperando
    /// confirmación. La ventana vive en el panel de borrado.
    pub patch_misc_pending: Option<MtkPatchMiscRequest>,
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
            sla_key_path: String::new(),
            serial_port: String::new(),
            catalog_device: None,
            procedures_output: Vec::new(),
            brom_output: Vec::new(),
            serial_output: Vec::new(),
            da_output: Vec::new(),
            seccfg_address: String::new(),
            seccfg_desired: SeccfgLockState::Locked,
            seccfg_critical: false,
            seccfg_output: Vec::new(),
            seccfg_error: String::new(),
            confirm_seccfg_write: false,
            seccfg_write_pending: None,
            seccfg_backup: None,
            seccfg_current: None,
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
            confirm_mtk_patch_misc: false,
            patch_misc_pending: None,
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
/// de ella. La rellena el evento estructurado
/// JobEvent::SeccfgBackup (véase panels_mtk_seccfg).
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
/// Lo rellena el evento estructurado JobEvent::SeccfgCurrent
/// (véase panels_mtk_seccfg).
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
    /// Ruta del fichero .auth (vacío = sin auth, sin SEND_AUTH):
    /// la cadena DA lo envía si el BROM tiene DAA activo.
    pub auth_path: String,
    /// Ruta del fichero con la respuesta SLA de 256 bytes
    /// (vacío = sin SLA): la cadena DA lo envía si la DA
    /// XFlash tiene el SLA activado.
    pub sla_key_path: String,
    /// Nombre de la partición a borrar ("frp", "userdata", ...).
    pub partition_name: String,
    /// Backup sparse de userdata antes de borrar (solo
    /// aplica si la partición es userdata; opcional).
    pub backup_userdata_sparse: bool,
}

/// Una petición de Patch Misc MTK ya validada en el hilo de
/// UI: lo que necesita el job además de la cadena DA (que se
/// repite dentro de cada job). La partición es siempre
/// `misc`: el job la resuelve en la GPT/PMT del equipo y el
/// flujo (patch_misc_wipe_data) exige que mida al menos
/// 1088 B, hace su copia antes de escribir el BCB, verifica
/// por readback y reinicia en modo Normal.
#[derive(Debug, Clone)]
pub struct MtkPatchMiscRequest {
    /// Ruta del fichero DA.
    pub da_path: String,
    /// Ruta del preloader (opcional, para el EMI/DRAM).
    pub preloader_path: String,
    /// Ruta del fichero .auth (vacío = sin auth, sin SEND_AUTH):
    /// la cadena DA lo envía si el BROM tiene DAA activo.
    pub auth_path: String,
    /// Ruta del fichero con la respuesta SLA de 256 bytes
    /// (vacío = sin SLA): la cadena DA lo envía si la DA
    /// XFlash tiene el SLA activado.
    pub sla_key_path: String,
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
    /// Ruta del fichero .auth (vacío = sin auth, sin SEND_AUTH):
    /// la cadena DA lo envía si el BROM tiene DAA activo.
    pub auth_path: String,
    /// Ruta del fichero con la respuesta SLA de 256 bytes
    /// (vacío = sin SLA): la cadena DA lo envía si la DA
    /// XFlash tiene el SLA activado.
    pub sla_key_path: String,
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
    /// Ruta del fichero .auth (vacío = sin auth, sin SEND_AUTH):
    /// la cadena DA lo envía si el BROM tiene DAA activo.
    pub auth_path: String,
    /// Ruta del fichero con la respuesta SLA de 256 bytes
    /// (vacío = sin SLA): la cadena DA lo envía si la DA
    /// XFlash tiene el SLA activado.
    pub sla_key_path: String,
    /// Ruta de la copia .bin a restaurar.
    pub backup_path: String,
    /// Nombre de la partición destino (vacío = del sidecar).
    pub partition_name: String,
}

/// Nombres de la GPT/PMT leída por la cadena DA: llegan
/// al estado como evento estructurado `JobEvent::MtkPartitions`
/// (P1-4) y se guardan en MtkState::gpt_partition_names: el
/// desplegable del panel de borrado los ofrece para no tener
/// que escribir el nombre a mano. La línea de texto
/// ("MTK-GPT: ..." / "MTK-PMT: ...") sigue saliendo igual en
/// el registro: la emite la cadena por el sumidero de log.
/// Una petición de seccfg ya validada en el hilo de UI: lo que
/// necesitan los jobs de lectura y escritura además de la
/// cadena DA (que se repite dentro de cada job).
#[derive(Debug, Clone)]
pub struct MtkSeccfgRequest {
    /// Ruta del fichero DA.
    pub da_path: String,
    /// Ruta del preloader (opcional, para el EMI/DRAM).
    pub preloader_path: String,
    /// Ruta del fichero .auth (vacío = sin auth, sin SEND_AUTH):
    /// la cadena DA lo envía si el BROM tiene DAA activo.
    pub auth_path: String,
    /// Ruta del fichero con la respuesta SLA de 256 bytes
    /// (vacío = sin SLA): la cadena DA lo envía si la DA
    /// XFlash tiene el SLA activado.
    pub sla_key_path: String,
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
    /// Ruta del fichero .auth (vacío = sin auth, sin SEND_AUTH):
    /// la cadena DA lo envía si el BROM tiene DAA activo.
    pub auth_path: String,
    /// Ruta del fichero con la respuesta SLA de 256 bytes
    /// (vacío = sin SLA): la cadena DA lo envía si la DA
    /// XFlash tiene el SLA activado.
    pub sla_key_path: String,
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

// Re-export: la cadena DA vive en mtk::da_chain (una sola
// vez para consola y GUI); este panel (y los de borrado y
// seccfg, que importan DaChain desde aquí) la usan por
// esta ruta.
pub(crate) use crate::mtk::da_chain::{DaChain, DaChainSession};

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
        app.brand_header(ui, Brand::MediaTek, "MTK: procedimientos");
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
    ui.label("SLA key file (optional, 256-byte OEM signature for DA SLA — sent with SET_REMOTE_SEC_POLICY after DA2 boots, only if the DA has SLA enabled):");
    pickers::open_file_field(
        ui,
        &mut app.mtk_state.sla_key_path,
        pickers::BIN_FILTERS,
        None,
    );
    ui.label("The SLA file must be the OEM RSA signature of this boot's 16-byte challenge. Without a valid OEM key, DA SLA cannot pass; this does not fix BROM 0x7017 (that needs the .auth file above).");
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
            let sla_key_path = app.mtk_state.sla_key_path.trim().to_string();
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
                        &sla_key_path,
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
        app.brand_header(ui, Brand::MediaTek, "MTK: BROM handshake + chip info");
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
    tx: &Sender<JobEvent>,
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
    tx: &Sender<JobEvent>,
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
pub(crate) fn mtk_brom_job(tx: &Sender<JobEvent>, selected: Option<UsbDevice>) {
    let Some(mut session) = resolve_mtk_brom_session(tx, selected) else {
        return;
    };
    print_mtk_brom_info(tx, &mut session);
}

/// Imprime el bloque de info BROM por la sesión ya abierta
/// (handshake + chip info + target config + ME ID + DeviceInfo):
/// lo mismo por USB que por serie, con las mismas líneas. La
/// comparten el Read Info y el panel BROM por COM.
fn print_mtk_brom_info(tx: &Sender<JobEvent>, session: &mut MtkBromSession) {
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
        app.brand_header(ui, Brand::MediaTek, "MTK: BROM over serial (COM)");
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
fn mtk_serial_job(tx: &Sender<JobEvent>, manual_port: String) {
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

/// Valida los ficheros de extensión (da_x.bin / da_xml.bin)
/// en el host y deja el resultado en el log del job
/// ("da_x.bin OK, PTRT presente" o el motivo claro del
/// fallo). Nunca bloquea la cadena: un fichero inválido solo
/// se reporta, y un campo vacío (extensión no configurada)
/// no se valida.
fn validate_extension_paths(tx: &Sender<JobEvent>, da_x_path: &str, da_xml_path: &str) {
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
/// UI). Envoltorio delgado de `mtk::da_chain::run_da_chain` (la
/// cadena única para consola y GUI): valida las extensiones
/// en el host antes de tocar el equipo y emite en inglés; los
/// nombres de la GPT/PMT llegan al estado como evento
/// estructurado JobEvent::MtkPartitions (P1-4), que lee el
/// desplegable del panel de borrado. La firma no cambia: los
/// jobs de este panel y los de borrado/seccfg la llaman igual
/// que antes.
/// `da_x_path` / `da_xml_path` solo se validan en el host al
/// inicio (sin USB, sin bloquear); los jobs legacy pasan
/// cadenas vacías (extensiones no configuradas).
/// `auth_path` es el fichero .auth (vacío = sin auth): si se
/// da uno y el BROM tiene DAA activo, se envía con SEND_AUTH
/// antes de la DA; sin él, la DA se rechaza con 0x7017.
/// El fail-open es deliberado: si target_config() no se puede
/// leer, el fichero se envía igual (es una petición explícita
/// del usuario y el BROM es la autoridad final sobre si el auth
/// es válido). Los jobs legacy (erase/seccfg/restore) pasan su
/// propio auth_path (campo auth_path de su request).
/// `sla_key_path` es el fichero con la respuesta SLA de 256
/// bytes (vacío = sin SLA): solo se usa en la rama XFlash,
/// tras boot_to_da2, si la DA tiene el SLA activado (ver
/// sla_challenge_step en da_chain.rs). Los jobs legacy pasan
/// su propio sla_key_path (campo sla_key_path de su request).
pub(crate) fn run_da_chain(
    tx: &Sender<JobEvent>,
    session: MtkBromSession,
    da_path: &str,
    preloader_path: &str,
    da_x_path: &str,
    da_xml_path: &str,
    auth_path: &str,
    sla_key_path: &str,
) -> Option<DaChain> {
    // Validación de las extensiones en el host, sin USB y
    // antes de tocar el equipo (véase validate_extension_paths).
    validate_extension_paths(tx, da_x_path, da_xml_path);
    run_da_chain_shared(
        &mut |line| send_line(tx, &line),
        ChainLang::English,
        session,
        da_path,
        preloader_path,
        auth_path,
        sla_key_path,
        true,
        Some(&mut |kind, names| {
            send_event(tx, JobEvent::MtkPartitions { kind, names });
        }),
    )
}


/// MTK: sube la DA y lee la flash info (con GPT/PMT), como
/// menu.rs::mtk_list_partitions (Read partitions). Solo lectura.
pub fn show_mtk_da(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::MediaTek, "MTK: upload DA + read flash info");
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
        let sla_key_path = app.mtk_state.sla_key_path.trim().to_string();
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
                &sla_key_path,
            ) else {
                return;
            };
            match chain.session.finish() {
                Ok(()) => send_line(&tx, "DA finished"),
                Err(error) => send_line(&tx, &format!("DA finish failed: {error}")),
            }
        });
    }
    // Verificar los 78 assets en disco (tamaño + SHA-256):
    // no va al arrancar (hashear ~150 MB en cada inicio es
    // demasiado lento) y corre en un job, no en el hilo de
    // UI, para no congelar el panel. El informe sale en el
    // log de este panel (da_output), igual que la cadena DA;
    // no toca el stepper (sus marcas no aparecen en el
    // informe).
    if ui
        .add_enabled(
            !busy,
            egui::Button::new("Verify all MTK DA assets (78)"),
        )
        .clicked()
    {
        app.spawn_job("MTK verify DA assets", JobOutput::MtkDa, move |tx| {
            send_line(
                &tx,
                "Verificando los assets MTK DA en disco (tamaño + SHA-256)...",
            );
            let report = verify_all_assets();
            for problem in report.problems() {
                send_line(&tx, &problem.line());
            }
            send_line(&tx, &report.summary_line());
        });
    }
    show_output(ui, &app.mtk_state.da_output, app.is_busy());
}

