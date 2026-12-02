// Paneles Samsung de la GUI (egui): MTP y Download/Odin.
//
// Espejo de las funciones de consola de menu.rs
// (odin_backup_pit, odin_flash_lz4, odin_flash_firmware): llaman a las MISMAS APIs de
// samsung/ (OdinSession), pero todo el trabajo USB
// que bloquea va por GuiApp::spawn_job, nunca en el hilo de UI.
// Los resultados del job llegan al log de GuiApp por el canal y
// a la salida propia del panel (ver show_output): el truncado
// del registro global no puede desplazarla. JobEvent::Done lo
// manda solo spawn_job al salir del hilo (DoneGuard en
// app.rs): los jobs no lo mandan.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::core::format::human_size;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::core::partition_names::is_critical_partition_name;
use crate::samsung::firmware_tar::{
    run_tar_flash, verify_tar_md5_with_progress, FlashableEntry, TarFlashInput, TarFlashLang,
    TarFlashUi,
};
use crate::samsung::at_manual::{format_manual_outcome, normalize_command, AtManualEntry};
use crate::samsung::odin::{
    parse_pit, run_pit_alias_targets, send_original_pit, verify_pit_against_backup,
    PitAliasTarget,
};
use crate::samsung::{
    autofill_slots, collect_enabled_slots, default_scatter_dir, disable_system_updates,
    inspect_firmware_file, restore_system_updates, scatter_file_name, scatter_from_tars,
    FirmwareSlot, FlashProgress, FlashSelection, PlannedEntry, progress_callback,
    ProgressCallbackConfig, is_userdata_partition, OdinOpener, OdinSession, OdinSessionSlot,
    PitData, PitEntry, ODIN_OPEN_MAX_ATTEMPTS, ODIN_REAPPEAR_TIMEOUT, wait_for_download_device,
    ZERO_OVERWRITE_NOT_AN_ERASE, DEFAULT_PLATFORM,
};

use crate::gui::app::{GuiApp, JobEvent, JobOutput};
use super::logos::Brand;
use super::theme::{error_text_color, ok_text_color, warning_text_color};
use crate::gui::pickers;
use super::panels_adb::{open_adb_shell_for, send_block, send_event, send_line};
use super::panels_devices::{
    read_device_info_job, selected_device, selected_device_in_mode, selected_device_line,
    show_output,
};
use super::panels_frp::{
    refresh_adb_scan, reset_frp_at, show_adb_bypass_section, show_test_mode_popup,
};
use std::time::Duration;
use super::stepper;

/// Estado propio de los paneles Samsung. Vive en
/// GuiApp::samsung_state.
pub struct SamsungState {
    /// Salida propia del último listado MTP (vacía = aún no se
    /// ha corrido nada).
    pub mtp_output: Vec<String>,
    /// Salida propia del último volcado del PIT.
    pub pit_output: Vec<String>,
    /// Salida propia del último reinicio a Download Mode desde
    /// Download (botón "Reboot to Download" del panel PIT).
    pub reboot_download_output: Vec<String>,
    /// Salida propia del último flasheo LZ4.
    pub lz4_output: Vec<String>,
    /// Salida propia del último borrado de userdata.
    pub erase_output: Vec<String>,
    /// Salida propia del último flujo PIT alias FRP (7.6)
    /// y de su verificación posterior.
    pub pit_alias_output: Vec<String>,
    /// True mientras la ventana de confirmación del flujo
    /// PIT alias FRP (7.6) está abierta.
    pub confirm_pit_alias: bool,
    /// Qué variante del flujo PIT alias FRP (7.6) confirmó
    /// el técnico en la ventana: flujo completo, un solo
    /// objetivo, o envío del PIT original. La ventana y el
    /// job la leen para el aviso y para qué correr.
    pub confirm_pit_alias_kind: PitAliasJobKind,
    /// Texto del formulario manual de comandos AT (panel
    /// MTP): se conserva tras enviar, para editarlo y
    /// reenviarlo.
    pub at_manual_input: String,
    /// Historial de la sesión del formulario manual de
    /// comandos AT (panel MTP): comando enviado + respuesta
    /// cruda, en orden. Lo alimenta el job con el evento
    /// JobEvent::AtManualReply.
    pub at_manual_history: Vec<AtManualEntry>,
    /// Ruta del respaldo del PIT guardado por el último
    /// flujo PIT alias FRP (7.6) en vivo: la verificación
    /// posterior compara el PIT del teléfono con este
    /// fichero. La rellena el job con el evento
    /// JobEvent::PitAliasBackup. Vacía hasta que un flujo
    /// en vivo guarde un respaldo (en dry-run no se
    /// respalda nada y no se guarda ruta).
    pub pit_alias_backup: Option<PathBuf>,
    /// Salida propia del último flujo de limpieza con ceros
    /// por partición.
    pub partitions_output: Vec<String>,
    /// Salida propia de la última acción de quitar o restaurar
    /// las actualizaciones del sistema Samsung por ADB.
    pub disable_updates_output: Vec<String>,
    /// Salida propia del último bypass FRP por ADB del panel
    /// Samsung/ADB (botón "FRP (ADB)").
    pub adb_output: Vec<String>,
    /// Particiones del PIT leído por el job de limpieza con
    /// ceros (en orden del PIT; las rellena el job con
    /// eventos JobEvent::PitPartition).
    pub pit_partitions: Vec<PitEntry>,
    /// Checkbox por partición de `pit_partitions` (mismo
    /// índice): true si está seleccionada para limpiar con
    /// ceros. userdata nunca se marca: su checkbox va deshabilitado.
    pub pit_selected: Vec<bool>,
    /// True mientras la ventana de confirmación de la
    /// limpieza con ceros está abierta.
    pub confirm_zero_partitions: bool,
    /// Sesión Odin guardada entre el job de lectura del PIT
    /// y el de escritura con ceros (ver OdinSessionSlot): la
    /// reabierta tras el reinicio a Download. Arc porque
    /// viaja entre el hilo de UI y los hilos de los dos jobs.
    /// Vacía hasta que el job de lectura guarde una.
    pub odin_zero_session: Arc<OdinSessionSlot>,
    /// Nombre de la partición a flashear (nombre del PIT).
    pub lz4_partition: String,
    /// Ruta del fichero .lz4.
    pub lz4_path: String,
    /// Tamaño descomprimido esperado en bytes (texto; vacío =
    /// desconocido, solo hace falta sin passthrough).
    pub lz4_expected_size: String,
    /// Error de validación del formulario, para mostrarlo en el
    /// panel sin tocar el log.
    pub lz4_error: String,
    /// True mientras la ventana de confirmación de flasheo está
    /// abierta.
    pub confirm_flash: bool,
    /// True mientras la ventana de confirmación de borrado de
    /// userdata está abierta.
    pub confirm_erase: bool,
    /// Petición de flasheo ya validada, esperando confirmación
    /// (o lista para lanzar en dry-run).
    pub lz4_pending: Option<Lz4FlashRequest>,
    /// Salida propia del último flasheo de firmware .tar/.tar.md5.
    pub tar_output: Vec<String>,
    /// Rutas de los 5 archivos de firmware (BL/AP/CP/CSC/USERDATA).
    pub tar_bl_path: String,
    pub tar_ap_path: String,
    pub tar_cp_path: String,
    pub tar_csc_path: String,
    pub tar_userdata_path: String,
    /// Slots activados para el flasheo, por orden de slot
    /// (FirmwareSlot::order): un slot desactivado se excluye
    /// del plan aunque tenga fichero, y su desplegable de
    /// particiones no se muestra. La ruta se conserva por si
    /// se reactiva. Todo desactivado por defecto. La casilla
    /// sigue a la ruta: se marca al aparecer un fichero
    /// (Browse, tecleo o Autocompletar) y se desmarca al
    /// vaciarse la ruta; el clic manual se respeta mientras
    /// la ruta no cambie (un slot sin fichero sí se puede
    /// marcar a mano; el plan solo incluye slots activados
    /// CON fichero, ver collect_enabled_slots).
    pub tar_slot_enabled: [bool; 5],
    /// Casilla "Reboot": con ella encendida, tras un flasheo
    /// con éxito y trabajo se envía la orden de reinicio al
    /// teléfono (finish(true)); apagada, solo se cierra la
    /// sesión y hay que reiniciar a mano. Por defecto ON.
    pub tar_reboot: bool,
    /// Casilla "Check MD5": con ella encendida, cada .tar.md5
    /// se verifica en el job de flasheo, antes de abrir la
    /// sesión Odin (verify_tar_md5_step); un md5 que no
    /// coincide rechaza el fichero. Por defecto OFF: hashear
    /// un AP de 2,5 GB cuesta tiempo, que sea opt-in.
    pub tar_check_md5: bool,
    /// Carpeta del último "Autocompletar" (la que se muestra
    /// en el combo); vacía si aún no se usó.
    pub tar_autofill_folder: String,
    /// Carpetas usadas por "Autocompletar" en esta sesión (la
    /// más reciente primero, sin duplicados, como mucho 10):
    /// el combo permite rellenar de nuevo desde una de ellas
    /// sin abrir el diálogo. Solo sesión, sin persistencia.
    pub tar_autofill_folders: Vec<String>,
    /// Error de validación del formulario de firmware, para
    /// mostrarlo en el panel sin tocar el log.
    pub tar_error: String,
    /// True mientras la ventana de confirmación de flasheo de
    /// firmware está abierta.
    pub confirm_tar_flash: bool,
    /// Petición de flasheo de firmware ya validada, esperando
    /// confirmación (o lista para lanzar en dry-run).
    pub tar_pending: Option<TarFlashRequest>,
    /// Casilla "NAND erase" del panel de firmware: cubre la
    /// imagen USERDATA del firmware y el NandErase garantizado
    /// al final del flasheo. Por defecto apagada.
    pub tar_erase_userdata: bool,
    /// Casilla "Re-partition" del panel de firmware: con ella
    /// encendida se envía el .pit que traiga el CSC por 0x65
    /// antes de las particiones. Por defecto apagada; separada
    /// del borrado (se puede reparticionar sin borrar, y borrar
    /// sin reparticionar).
    pub tar_repartition: bool,
    /// Plataforma MTK del campo "Scatter" del panel de
    /// firmware (p. ej. "MT6765"): se usa para la cabecera
    /// general del scatter y el nombre del fichero. No la
    /// toca "Clear": es una preferencia, no un dato del
    /// formulario.
    pub tar_scatter_platform: String,
    /// Particiones desmarcadas por el usuario en el panel de
    /// firmware (checkboxes bajo cada selector BL/AP/CP/CSC/
    /// USERDATA): no se flashean. Persisten entre flasheos; se
    /// olvidan solo con el botón "Marcar todo" de su slot
    /// (FlashSelection::clear_slot). Cambiar el fichero de un
    /// slot NO las borra: la selección es por nombre de
    /// entrada, y el panel muestra su estado, así que nada
    /// queda oculto.
    pub tar_deselected: FlashSelection,
    /// Entradas inspeccionadas (solo cabeceras, sin leer
    /// datos) por slot, en caché: (slot, ruta, tamaño,
    /// fecha de modificación, entradas o error). La clave
    /// incluye tamaño y fecha: si el fichero se reemplaza en
    /// la misma ruta, la caché se invalida sola. El error
    /// también se guarda: un fichero que falla no se
    /// reinspecciona en cada frame, solo cuando cambia su
    /// tamaño o su fecha. La petición de flasheo se construye
    /// aparte al pulsar "FLASH".
    pub tar_slot_plan: Vec<(
        FirmwareSlot,
        String,
        u64,
        std::time::SystemTime,
        Result<Vec<PlannedEntry>, String>,
    )>,
    /// Progreso del flasheo de firmware en curso (barra de
    /// progreso del panel): lo escribe el job por el callback
    /// de la sesión y lo lee el panel cada frame. None fuera
    /// de un flasheo (cada lanzamiento crea un estado nuevo).
    pub tar_flash_progress: Option<Arc<Mutex<FlashProgress>>>,
}

impl Default for SamsungState {
    /// Default a mano (no derive): dos campos no empiezan en
    /// su cero — "Reboot" va encendido (es el comportamiento
    /// actual aprobado en b18bf554) y los 5 slots activados.
    /// El resto es su Default (vacío / false / None).
    fn default() -> Self {
        Self {
            mtp_output: Default::default(),
            pit_output: Default::default(),
            reboot_download_output: Default::default(),
            lz4_output: Default::default(),
            erase_output: Default::default(),
            pit_alias_output: Default::default(),
            confirm_pit_alias: Default::default(),
            confirm_pit_alias_kind: Default::default(),
            at_manual_input: Default::default(),
            at_manual_history: Default::default(),
            pit_alias_backup: Default::default(),
            partitions_output: Default::default(),
            disable_updates_output: Default::default(),
            adb_output: Default::default(),
            pit_partitions: Default::default(),
            pit_selected: Default::default(),
            confirm_zero_partitions: Default::default(),
            odin_zero_session: Default::default(),
            lz4_partition: Default::default(),
            lz4_path: Default::default(),
            lz4_expected_size: Default::default(),
            lz4_error: Default::default(),
            confirm_flash: Default::default(),
            confirm_erase: Default::default(),
            lz4_pending: Default::default(),
            tar_output: Default::default(),
            tar_bl_path: Default::default(),
            tar_ap_path: Default::default(),
            tar_cp_path: Default::default(),
            tar_csc_path: Default::default(),
            tar_userdata_path: Default::default(),
            tar_slot_enabled: [false; 5],
            tar_reboot: true,
            tar_check_md5: Default::default(),
            tar_autofill_folder: Default::default(),
            tar_autofill_folders: Default::default(),
            tar_error: Default::default(),
            confirm_tar_flash: Default::default(),
            tar_pending: Default::default(),
            tar_erase_userdata: Default::default(),
            tar_repartition: Default::default(),
            tar_scatter_platform: crate::samsung::DEFAULT_PLATFORM.to_string(),
            tar_deselected: Default::default(),
            tar_slot_plan: Default::default(),
            tar_flash_progress: Default::default(),
        }
    }
}

/// Una petición de flasheo Odin ya validada en el hilo de UI.
#[derive(Debug, Clone)]
pub struct Lz4FlashRequest {
    /// Nombre de la partición (nombre del PIT).
    pub partition: String,
    /// Ruta del fichero .lz4.
    pub path: String,
    /// Tamaño descomprimido esperado, si se conoce.
    pub expected_size: Option<u64>,
}

/// Una petición de flasheo de firmware Odin ya validada en el
/// hilo de UI: los slots con fichero, en orden de slot, y el
/// plan inspeccionado (host-only) para la ventana de confirmación.
#[derive(Debug, Clone)]
pub struct TarFlashRequest {
    /// (slot, ruta) en orden de slot; solo los slots con fichero.
    pub slots: Vec<(FirmwareSlot, String)>,
    /// Plan inspeccionado por slot: (slot, fichero, entradas).
    /// El mapeo definitivo al PIT lo hace el job al leer el PIT;
    /// aquí van las entradas tal cual vienen en cada fichero.
    pub plan: Vec<(FirmwareSlot, String, Vec<PlannedEntry>)>,
    /// Huella de cada fichero en el momento de la inspección
    /// (slot, ruta, tamaño, fecha de modificación): el job
    /// valida que el fichero no cambió desde que se
    /// inspeccionó en la UI y, si cambió, lo re-inspecciona
    /// UNA sola vez antes de abrir la sesión (revisión
    /// profunda, ítem 6). Sin huella, o si el fichero ya no
    /// se puede leer, también se re-inspecciona.
    pub plan_fingerprints: Vec<(FirmwareSlot, String, u64, std::time::SystemTime)>,
    /// Casilla "NAND erase": con ella encendida se incluye la
    /// imagen userdata y se ejecuta NandErase al final del
    /// flasheo; apagada (por defecto), la imagen se omite y no
    /// hay NandErase. Ya NO cubre la repartición (eso es la
    /// casilla "Re-partition").
    pub erase: bool,
    /// Casilla "Re-partition": con ella encendida se envía el
    /// .pit que traiga el CSC por 0x65 antes de las particiones;
    /// apagada (por defecto), el .pit se omite del plan y el
    /// flasheo usa la tabla PIT actual del teléfono.
    pub repartition: bool,
    /// Casilla "Reboot": con ella encendida, tras un flasheo con
    /// éxito y trabajo se envía la orden de reinicio al teléfono
    /// (finish(true)); apagada, solo se cierra la sesión y hay
    /// que reiniciar a mano. Por defecto ON.
    pub reboot: bool,
    /// Casilla "Check MD5": con ella encendida, cada .tar.md5 se
    /// verifica en el job de flasheo, antes de abrir la sesión
    /// Odin (un mismatch aborta antes de escribir nada). Por
    /// defecto OFF (sin verificación, regla vigente).
    pub check_md5: bool,
    /// Particiones desmarcadas por el usuario (checkboxes del
    /// panel, bajo cada selector): no se flashean. Vacía = todo.
    pub selection: FlashSelection,
}

/// MTP: información del equipo por el módem Samsung y
/// reinicio a Download. La información rica (IMEI, CSC,
/// versiones AP/BL/CP, FRP) sale del módem por AT, no del
/// MTP: el GetDeviceInfo de MTP (0x1001) solo da fabricante,
/// modelo, versión y serie.
pub fn show_mtp(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "MTP");
    ui.label(selected_device_line(app));
    ui.label("Reads the device information through the Samsung modem (AT), completed with MTP.");
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Read Info"))
        .clicked()
    {
        match selected_device(app) {
            Some(device) => {
                app.spawn_job("Read info", JobOutput::Mtp, move |tx| {
                    read_device_info_job(&device, &tx);
                });
            }
            None => app.log_line("No device selected: pick one in the device list first.".to_string()),
        }
    }
    ui.label("AT: reboot the phone from normal/MTP mode into Download mode with AT+SUDDLMOD=0,0 over the modem serial port (fsinnes/Mobile-Diagnostics-Research; verified on A125U1, 2026-11-22). The reply is shown as received; it does not confirm the reboot.");
    if ui
        .add_enabled(!busy, egui::Button::new("Reboot to Download"))
        .clicked()
    {
        let port = app.selected_samsung_port();
        app.spawn_job(
            "AT SUDDLMOD reboot to Download",
            JobOutput::Mtp,
            move |tx| {
                suddlemod_reboot_job(&tx, port);
            },
        );
    }
    // Comandos AT manuales: el técnico escribe el comando
    // y ve la respuesta cruda del módem. Mismo transporte
    // que la lectura de info por módem (FrpAtSession): el
    // puerto es el elegido en la barra superior (o el único
    // módem Samsung si no hay elección). Sin confirmación
    // por comando: es la herramienta manual del técnico. El
    // envío bloquea hasta la respuesta o el timeout del
    // puerto (12 s); el Stop no interrumpe un envío en
    // curso, solo evita que empiece otro. El texto se
    // conserva tras enviar, para editarlo y reenviarlo.
    ui.separator();
    ui.heading("Manual AT commands");
    ui.label("Send any AT command over the modem serial port and see the raw reply. The command is sent as written (the AT prefix is added only if missing). A reply of OK only means the modem answered; it proves nothing else.");
    let input_blank = app.samsung_state.at_manual_input.trim().is_empty();
    let mut send_clicked = false;
    ui.horizontal(|ui| {
        ui.text_edit_singleline(&mut app.samsung_state.at_manual_input);
        send_clicked = ui
            .add_enabled(!busy && !input_blank, egui::Button::new("Send"))
            .clicked();
    });
    if send_clicked {
        match selected_device(app) {
            Some(_) => {
                if let Some(command) = normalize_command(&app.samsung_state.at_manual_input) {
                    let port = app.selected_samsung_port();
                    app.spawn_job("AT manual command", JobOutput::Mtp, move |tx| {
                        at_manual_command_job(&tx, command, port);
                    });
                } else {
                    app.log_line("Write an AT command first.".to_string());
                }
            }
            None => app.log_line(
                "No device selected: pick one in the device list first.".to_string(),
            ),
        }
    }
    // Historial de la sesión: comando enviado + respuesta
    // cruda, en orden, con scroll.
    if !app.samsung_state.at_manual_history.is_empty() {
        ui.horizontal(|ui| {
            ui.label("History (this session):");
            if ui.button("Clear history").clicked() {
                app.samsung_state.at_manual_history.clear();
            }
        });
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for entry in &app.samsung_state.at_manual_history {
                    ui.label(format!("> {}", entry.command));
                    let reply = entry.reply.trim_end();
                    if reply.is_empty() {
                        ui.label(egui::RichText::new("(no reply bytes)").monospace());
                    } else {
                        for line in reply.lines() {
                            ui.label(egui::RichText::new(line).monospace());
                        }
                    }
                }
            });
    }

    // FRP por AT (antes panel propio "FRP", movido aquí):
    // el equipo debe exponer su puerto módem/AT.
    ui.separator();
    ui.heading("FRP");
    ui.label("The device must already expose its modem/AT port (modem mode). Tested by the original authors on Android 13.");
    // Aviso VISIBLE mientras el job espera al ADB (no solo
    // una línea del registro): lo pone y lo quita el job con
    // las fases FrpAtPhase::WaitingForAdb / FrpAtPhase::AdbFound.
    if app.frp_state.at_waiting_for_adb {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Waiting for ADB: check the phone screen and tap Allow on the USB debugging dialog. If it does not appear, unplug the cable and plug it back in.",
        );
    }
    if app.frp_state.bypass_done {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "FRP bypass commands delivered over ADB; check the output for reboot status.",
        );
        ui.label("Next step on the device: Backup and reset > Factory data reset.");
        if ui.button("Start again").clicked() {
            reset_frp_at(app);
        }
    }
    if ui
        .add_enabled(!busy, egui::Button::new("Enable ADB (MTP) (Test Mode)"))
        .clicked()
    {
        // El botón no lanza el trabajo: abre la ventana
        // emergente con la instrucción *#0*#, y es el botón
        // Continuar de esa ventana el que lanza el job.
        app.frp_state.test_mode_popup = true;
    }
    show_test_mode_popup(app, ui);
    show_output(ui, &app.samsung_state.mtp_output, app.is_busy());
}

/// Trabajo del job SUDDLMOD (hilo de trabajo, nunca UI): abre el
/// puerto módem elegido en la barra superior (o el único Samsung)
/// y manda AT+SUDDLMOD=0,0. Solo muestra la respuesta tal cual:
/// un OK no confirma el reinicio a Download (ver
/// samsung::suddlemod). No toca la lectura de información ni el
/// flujo FRP.
fn suddlemod_reboot_job(tx: &Sender<JobEvent>, port: Option<String>) {
    send_line(
        tx,
        "AT+SUDDLMOD=0,0 (fsinnes/Mobile-Diagnostics-Research; verified on A125U1, 2026-11-22). The phone reboots into Download mode.",
    );
    if let Some(name) = &port {
        send_line(tx, &format!("modem port chosen in the top bar: {name}"));
    }
    match crate::samsung::suddlemod::reboot_to_download_via_at(port.as_deref()) {
        Ok((port_name, result)) => {
            send_line(tx, &format!("modem port: {port_name}"));
            send_block(
                tx,
                &crate::samsung::suddlemod::format_suddlemod_outcome(&result),
            );
        }
        Err(error) => send_line(tx, &format!("Could not send the command: {error}")),
    }
}

/// Trabajo del job de comando AT manual (hilo de trabajo,
/// nunca UI): abre el puerto módem elegido en la barra
/// superior (o el único Samsung) y manda el comando. La
/// respuesta cruda va al registro y al historial del panel
/// con el evento JobEvent::AtManualReply. El envío bloquea
/// hasta la respuesta o el timeout del puerto (12 s): el
/// Stop no lo interrumpe, solo evita que empiece otro.
fn at_manual_command_job(tx: &Sender<JobEvent>, command: String, port: Option<String>) {
    send_line(tx, &format!("AT manual: {command}"));
    if let Some(name) = &port {
        send_line(tx, &format!("modem port chosen in the top bar: {name}"));
    }
    match crate::samsung::at_manual::send_manual_at(port.as_deref(), &command) {
        Ok((port_name, result)) => {
            send_line(tx, &format!("modem port: {port_name}"));
            send_block(tx, &format_manual_outcome(&result));
            send_event(
                tx,
                JobEvent::AtManualReply {
                    command: result.command.clone(),
                    reply: result.reply.clone(),
                },
            );
        }
        Err(error) => send_line(tx, &format!("Could not send the command: {error}")),
    }
}

/// Download/Odin: descarga y respalda exclusivamente el archivo PIT
/// del dispositivo seleccionado, como menu.rs::odin_backup_pit.
pub fn show_odin_pit(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "Download / Odin: backup PIT file");
    ui.label(selected_device_line(app));
    ui.label("Reads only the PIT table and saves its original binary to a local backup file.");
    ui.label("This does not read or back up the content of any partition.");
    ui.label("%LOCALAPPDATA%\\ALEJA Tool\\pit-backups");
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Dump PIT"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                let port = app.selected_samsung_port();
                app.spawn_job("Odin PIT backup", JobOutput::OdinPit, move |tx| {
                    odin_dump_pit_job(&tx, device, port);
                });
            }
            Err(message) => app.log_line(message),
        }
    }
    show_output(ui, &app.samsung_state.pit_output, app.is_busy());

    // Reboot to Download desde Download: el equipo vuelve a
    // Download, no al sistema (0x67/0x02, como
    // menu.rs::odin_reboot_to_download). No es el botón AT
    // SUDDLMOD del panel MTP: ese va de MTP a Download por el
    // módem; este va de Download a Download por Odin. La
    // confirmación es ver el equipo re-enumerar en Download
    // (lectura del PIT).
    ui.separator();
    ui.heading("Reboot to Download");
    ui.label("Reboots the phone back into Download Mode (it does NOT reboot to the system). Confirm it by seeing the phone re-enumerate in Download Mode (PIT read).");
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Reboot to Download"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                let port = app.selected_samsung_port();
                app.spawn_job(
                    "Odin reboot to Download",
                    JobOutput::OdinRebootDownload,
                    move |tx| {
                        odin_reboot_to_download_job(&tx, device, port);
                    },
                );
            }
            Err(message) => app.log_line(message),
        }
    }
    show_output(
        ui,
        &app.samsung_state.reboot_download_output,
        app.is_busy(),
    );
}

/// Trabajo del job de reinicio a Download desde Download:
/// termina la sesión Odin y pide el reinicio a Download
/// (0x67/0x02). El equipo vuelve a Download, no al sistema.
fn odin_reboot_to_download_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    port: Option<String>,
) {
    send_line(
        tx,
        &format!("Odin: rebooting {} to Download Mode", device.display()),
    );
    let mut session = match OdinOpener::new().by_id(device.id).on_port(port.as_deref()).open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    match session.finish_to_download() {
        Ok(()) => send_line(
            tx,
            "Reboot to Download Mode requested: the phone returns to Download. Confirm it re-enumerates in Download Mode (PIT read).",
        ),
        Err(error) => send_line(
            tx,
            &format!("Could not reboot to Download Mode: {error}"),
        ),
    }
}

/// Trabajo del job de respaldo exclusivo del archivo PIT.
/// Trabajo del job de respaldo exclusivo del archivo PIT.
/// `port` es el puerto serie elegido en la barra superior
/// (None = Automático): se usa en vez de la autodetección.
fn odin_dump_pit_job(tx: &Sender<JobEvent>, device: UsbDevice, port: Option<String>) {
    send_line(
        tx,
        &format!("Odin: backing up PIT file of {}", device.display()),
    );
    let mut session = match OdinOpener::new().by_id(device.id).on_port(port.as_deref()).open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    match session.dump_pit() {
        Ok(pit) => {
            // Aviso del cierre del volcado (ver
            // OdinSession::take_pit_close_warning): el PIT se
            // acepta igual, pero el fallo queda en el log.
            if let Some(warning) = session.take_pit_close_warning() {
                send_line(tx, &format!("Warning: {warning}"));
            }
            send_block(tx, &pit.display());
            match crate::samsung::odin::save_pit_backup(&pit) {
                Ok(path) => send_line(tx, &format!("PIT backup saved: {}", path.display())),
                Err(error) => send_line(tx, &format!("PIT read, but backup failed: {error}")),
            }
            match session.finish_to_download() {
                Ok(()) => send_line(tx, "Device returned to Download Mode."),
                Err(error) => send_line(
                    tx,
                    &format!("PIT read, but failed to return to Download Mode: {error}"),
                ),
            }
        }
        Err(error) => {
            send_line(tx, &format!("Could not back up PIT file: {error}"));
            let _ = session.end_session();
        }
    }
}

/// Download/Odin: borra TODOS los datos de usuario del equipo
/// (factory reset, 0x64/0x07), como menu.rs::odin_erase_userdata.
/// DESTRUCTIVO e irreversible: sin dry-run, pide confirmación
/// en una ventana antes de borrar de verdad. Con dry-run solo
/// valida y anota el plan (también pasa por la ventana, para
/// que el aviso se vea siempre). Tras un borrado real, el
/// equipo se reinicia solo al sistema.
pub fn show_odin_erase_userdata(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "Download / Odin: erase userdata");
    ui.label(selected_device_line(app));
    ui.colored_label(
        error_text_color(ui.visuals().dark_mode),
        "WARNING: this erases ALL user data on the device (factory reset). There is no undo: back up anything important first. After the erase the phone restarts to the system on its own.",
    );
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the erase is only validated and planned, nothing is erased.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: this erases the device for real. Confirmation is required.",
        );
    }
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Erase userdata"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                app.pin_confirm_device(Some(&device));
                app.samsung_state.confirm_erase = true;
            }
            Err(message) => app.log_line(message),
        }
    }
    show_erase_confirm_window(app, ui);
    show_output(ui, &app.samsung_state.erase_output, app.is_busy());
}

/// Ventana de confirmación del borrado de userdata. La decisión
/// se recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_erase_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.samsung_state.confirm_erase {
        return;
    }
    let dry_run = app.dry_run;
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-erase-userdata")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm erase userdata");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This erases ALL user data on the device (factory reset). There is no undo.",
            );
            ui.label("Back up anything important before erasing.");
            if dry_run {
                ui.label("DRY-RUN is on: confirming only plans the erase, nothing is erased.");
            } else {
                ui.label("After the erase, the phone restarts to the system on its own.");
            }
            ui.horizontal(|ui| {
                let label = if dry_run {
                    "Plan erase (dry-run)"
                } else {
                    "Erase for real"
                };
                if ui.button(label).clicked() {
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
        app.samsung_state.confirm_erase = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::DownloadMode) {
            Ok(device) => {
                let port = app.selected_samsung_port();
                app.spawn_job("Odin erase userdata", JobOutput::OdinErase, move |tx| {
                    odin_erase_userdata_job(&tx, device, dry_run, port);
                });
            }
            Err(message) => {
                app.samsung_state.erase_output.push(message.clone());
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Trabajo del job de borrado de userdata (hilo de trabajo,
/// nunca UI). Espejo de menu.rs::odin_erase_userdata: abre la
/// sesión Odin, borra (o anota el plan en dry-run), cierra la
/// sesión y reinicia el equipo al sistema si el borrado fue
/// real. Si el borrado falla, no se reinicia.
fn odin_erase_userdata_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    dry_run: bool,
    port: Option<String>,
) {
    send_line(
        tx,
        &format!("Odin: erasing userdata of {}", device.display()),
    );
    let mut session = match OdinOpener::new().by_id(device.id).on_port(port.as_deref()).open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is erased.");
    }
    // El helper ya cierra la sesión tras un borrado real
    // (antes de reiniciar); en dry-run o si el borrado falla
    // la sesión sigue abierta y se cierra aquí.
    let mut session_closed = false;
    match session.erase_userdata_and_reboot() {
        Ok(outcome) => {
            if dry_run {
                send_line(tx, "Dry-run OK (nothing erased):");
                send_block(tx, &session.dry_run_plan());
            } else {
                session_closed = true;
                send_line(
                    tx,
                    &format!("Erase OK (device erase sector size: {}).", outcome.sectors),
                );
                if outcome.reboot_sent {
                    send_line(tx, "Reboot sent: the phone restarts to the system.");
                } else {
                    send_line(tx, "The reboot command could not be sent; the erase already succeeded, reboot the phone by hand.");
                }
            }
        }
        Err(error) => send_line(tx, &format!("Erase failed: {error}")),
    }
    if !session_closed {
        let _ = session.end_session();
    }
}

/// Variante del flujo PIT alias FRP (7.6) que el técnico
/// eligió en el panel: flujo completo (los dos objetivos),
/// un solo objetivo, o el diagnóstico de envío del PIT
/// original. La ventana de confirmación y el job la leen
/// para el aviso y para qué correr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PitAliasJobKind {
    /// Los dos objetivos, en orden: persistent, luego frp.
    #[default]
    Full,
    /// Solo el alias a `persistent` (3 SetPit, 2 erase).
    PersistentOnly,
    /// Solo el alias a `frp` (3 SetPit, 2 erase).
    FrpOnly,
    /// Diagnóstico: envía el PIT original sin modificar (1
    /// SetPit, sin borrados ni reinicio).
    OriginalPit,
}

impl PitAliasJobKind {
    /// Objetivos del alias que corre esta variante, en
    /// orden. Vacío para el diagnóstico: no hay alias.
    fn targets(&self) -> &'static [PitAliasTarget] {
        match self {
            PitAliasJobKind::Full => &[PitAliasTarget::Persistent, PitAliasTarget::Frp],
            PitAliasJobKind::PersistentOnly => &[PitAliasTarget::Persistent],
            PitAliasJobKind::FrpOnly => &[PitAliasTarget::Frp],
            PitAliasJobKind::OriginalPit => &[],
        }
    }

    /// Nombre del trabajo para el registro.
    fn job_label(&self) -> &'static str {
        match self {
            PitAliasJobKind::Full => "Odin PIT alias FRP (7.6)",
            PitAliasJobKind::PersistentOnly => "Odin PIT alias to persistent only (7.6)",
            PitAliasJobKind::FrpOnly => "Odin PIT alias to frp only (7.6)",
            PitAliasJobKind::OriginalPit => "Odin send original PIT (7.6 diagnostic)",
        }
    }

    /// Título de la ventana de confirmación.
    fn confirm_title(&self) -> &'static str {
        match self {
            PitAliasJobKind::Full => "Confirm PIT alias FRP (7.6)",
            PitAliasJobKind::PersistentOnly => "Confirm PIT alias to persistent only (7.6)",
            PitAliasJobKind::FrpOnly => "Confirm PIT alias to frp only (7.6)",
            PitAliasJobKind::OriginalPit => "Confirm send original PIT (7.6 diagnostic)",
        }
    }

    /// Aviso de la ventana de confirmación.
    fn confirm_warning(&self) -> &'static str {
        match self {
            PitAliasJobKind::Full => "This erases the frp and persistent partitions. There is no undo and no backup of those partitions is possible over Odin; only the PIT is backed up first.",
            PitAliasJobKind::PersistentOnly => "This erases the persistent partition. There is no undo and no backup of that partition is possible over Odin; only the PIT is backed up first.",
            PitAliasJobKind::FrpOnly => "This erases the frp partition. There is no undo and no backup of that partition is possible over Odin; only the PIT is backed up first.",
            PitAliasJobKind::OriginalPit => "This sends the phone's own PIT back unchanged (1 SetPit). No partition is erased and the phone does not reboot; it only tests whether the phone answers the PIT send at all.",
        }
    }

    /// Línea de "después del flujo" de la ventana.
    fn confirm_aftermath(&self) -> &'static str {
        match self {
            PitAliasJobKind::OriginalPit => {
                "The phone stays in Download Mode: no erase, no reboot."
            }
            _ => "After the flow, the phone restarts to the system: reset it by hand and confirm FRP is gone.",
        }
    }

    /// Línea de verificación de la ventana (solo en vivo):
    /// el diagnóstico no reinicia, así que el teléfono ya
    /// está en Download; los alias sí reinician y hay que
    /// volver a Download a mano.
    fn confirm_verify_line(&self) -> &'static str {
        match self {
            PitAliasJobKind::OriginalPit => "After the run, verify the PIT is still intact with \"Verify PIT against backup\" (the phone is still in Download Mode).",
            _ => "After the flow, verify the PIT is still intact with \"Verify PIT against backup\" (phone back in Download Mode first).",
        }
    }

    /// Etiqueta del botón de confirmar de la ventana.
    fn confirm_button(&self, dry_run: bool) -> &'static str {
        if dry_run {
            return "Plan flow (dry-run)";
        }
        match self {
            PitAliasJobKind::Full => "Erase frp and persistent for real",
            PitAliasJobKind::PersistentOnly => "Erase persistent for real",
            PitAliasJobKind::FrpOnly => "Erase frp for real",
            PitAliasJobKind::OriginalPit => "Send the original PIT",
        }
    }

    /// Pasos siguientes tras un flujo de alias en vivo: el
    /// de un solo objetivo no puede prometer lo del flujo
    /// completo (solo persistent no quita el FRP).
    fn next_steps_line(&self) -> &'static str {
        match self {
            PitAliasJobKind::Full => "Next steps by hand: factory reset the phone from Settings and confirm FRP is gone. Then put the phone back in Download Mode and use \"Verify PIT against backup\" below to check the PIT is still intact.",
            PitAliasJobKind::PersistentOnly => "Next steps by hand: the persistent partition was erased; FRP is untouched by this run (use the frp-only run or the full flow for it). Then put the phone back in Download Mode and use \"Verify PIT against backup\" below to check the PIT is still intact.",
            PitAliasJobKind::FrpOnly => "Next steps by hand: factory reset the phone from Settings and confirm FRP is gone. Then put the phone back in Download Mode and use \"Verify PIT against backup\" below to check the PIT is still intact.",
            PitAliasJobKind::OriginalPit => "Diagnostic done: the phone answered the PIT send. If the alias flow fails on this phone, the alias (or its validation) is what the phone rejects, not the send itself.",
        }
    }
}

/// Download/Odin: borrado FRP por PIT alias (7.6, método
/// MTK 2026), como menu.rs::odin_pit_alias_76. DESTRUCTIVO
/// e irreversible: el alias hace que el teléfono crea borrar
/// `userdata` y borre `persistent` y `frp` en su lugar; de
/// esas dos particiones NO hay respaldo posible por Odin
/// (Odin no lee contenido), solo del PIT, que se respalda
/// antes del flujo. Sin dry-run, pide confirmación en una
/// ventana antes de borrar de verdad. Con dry-run solo
/// valida y anota el plan (también pasa por la ventana, para
/// que el aviso se vea siempre). Tras un flujo real, el
/// equipo se reinicia solo al sistema: hay que
/// restablecerlo a mano y confirmar que el FRP desapareció,
/// y luego verificar que el PIT sigue intacto con el botón
/// de abajo (el teléfono tiene que volver a Download a mano).
pub fn show_odin_pit_alias(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "Download / Odin: PIT alias FRP (7.6)");
    ui.label(selected_device_line(app));
    ui.colored_label(
        error_text_color(ui.visuals().dark_mode),
        "WARNING: this erases the frp and persistent partitions (FRP bypass, MTK 2026 method). There is no undo and no backup of those partitions is possible over Odin; only the PIT is backed up first. After the flow the phone restarts to the system on its own: reset it by hand and confirm FRP is gone.",
    );
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the flow is only validated and planned, nothing is erased or written.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: this erases frp and persistent for real. Confirmation is required.",
        );
    }
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Run PIT alias FRP (7.6)"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                app.pin_confirm_device(Some(&device));
                app.samsung_state.confirm_pit_alias_kind = PitAliasJobKind::Full;
                app.samsung_state.confirm_pit_alias = true;
            }
            Err(message) => app.log_line(message),
        }
    }
    // Variantes de un solo objetivo y diagnóstico: cada una
    // con su propio trabajo, por la misma ventana de
    // confirmación (Modal + equipo fijado) que el flujo
    // completo.
    ui.separator();
    ui.heading("Single target and diagnostic runs");
    ui.label("One target at a time (same flow, one alias only), or send the phone's own PIT back unchanged to test whether the PIT send itself works on this phone (no erase, no reboot).");
    let busy = app.is_busy();
    for (label, kind) in [
        (
            "Run alias to persistent only",
            PitAliasJobKind::PersistentOnly,
        ),
        ("Run alias to frp only", PitAliasJobKind::FrpOnly),
        (
            "Send original PIT (diagnostic)",
            PitAliasJobKind::OriginalPit,
        ),
    ] {
        if ui
            .add_enabled(!busy, egui::Button::new(label))
            .clicked()
        {
            match selected_device_in_mode(app, DeviceMode::DownloadMode) {
                Ok(device) => {
                    app.pin_confirm_device(Some(&device));
                    app.samsung_state.confirm_pit_alias_kind = kind;
                    app.samsung_state.confirm_pit_alias = true;
                }
                Err(message) => app.log_line(message),
            }
        }
    }
    show_pit_alias_confirm_window(app, ui);
    show_output(ui, &app.samsung_state.pit_alias_output, app.is_busy());

    // Verificación posterior del PIT: compara el PIT actual
    // del teléfono con el respaldo guardado por el flujo.
    // Paso aparte, con el teléfono de vuelta en Download a
    // mano: el flujo no lo hace solo.
    ui.separator();
    ui.heading("Verify PIT against backup");
    match &app.samsung_state.pit_alias_backup {
        Some(path) => {
            ui.label(format!("Backup to compare against: {}", path.display()));
            ui.label("Put the phone back in Download Mode first, then verify: the phone PIT is dumped again and compared byte for byte with the backup.");
        }
        None => {
            ui.label("No PIT backup from a PIT alias flow yet: run the flow live first (dry-run saves no backup).");
        }
    }
    let busy = app.is_busy();
    let backup = app.samsung_state.pit_alias_backup.clone();
    if ui
        .add_enabled(!busy && backup.is_some(), egui::Button::new("Verify PIT against backup"))
        .clicked()
    {
        let Some(backup_path) = backup else {
            return;
        };
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                let port = app.selected_samsung_port();
                app.spawn_job(
                    "Odin verify PIT against backup",
                    JobOutput::OdinPitAlias,
                    move |tx| {
                        odin_pit_alias_verify_job(&tx, device, backup_path, port);
                    },
                );
            }
            Err(message) => app.log_line(message),
        }
    }
}

/// Ventana de confirmación del flujo PIT alias FRP (7.6).
/// La decisión se recoge en variables locales y el job se
/// lanza fuera de la ventana, para no prestar `app` dentro
/// de su propio cierre. Mismo patrón que
/// show_erase_confirm_window.
fn show_pit_alias_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.samsung_state.confirm_pit_alias {
        return;
    }
    let dry_run = app.dry_run;
    let kind = app.samsung_state.confirm_pit_alias_kind;
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-pit-alias-76")).show(
        ui.ctx(),
        |ui| {
            ui.heading(kind.confirm_title());
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                kind.confirm_warning(),
            );
            ui.label(kind.confirm_aftermath());
            if dry_run {
                ui.label("DRY-RUN is on: confirming only plans the flow, nothing is erased or written.");
            } else {
                ui.label(kind.confirm_verify_line());
            }
            ui.horizontal(|ui| {
                let label = kind.confirm_button(dry_run);
                if ui.button(label).clicked() {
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
        app.samsung_state.confirm_pit_alias = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::DownloadMode) {
            Ok(device) => {
                let port = app.selected_samsung_port();
                let job_label = kind.job_label();
                app.spawn_job(job_label, JobOutput::OdinPitAlias, move |tx| {
                    odin_pit_alias_job(&tx, device, dry_run, port, kind);
                });
            }
            Err(message) => {
                app.samsung_state.pit_alias_output.push(message.clone());
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Trabajo del job PIT alias FRP (7.6) (hilo de trabajo,
/// nunca UI). Espejo de menu.rs::odin_pit_alias_76: abre la
/// sesión Odin y corre el flujo (leer y respaldar el PIT,
/// alias a `persistent` y/o a `frp` con SetPit/NandErase
/// intercalados, reinicio al sistema) o, en la variante de
/// diagnóstico, manda el PIT original sin modificar (sin
/// borrados ni reinicio). El flujo NO cierra la sesión en
/// dry-run ni al fallar; en vivo con éxito el flujo de alias
/// ya la cerró con finish(true), así que aquí solo se cierra
/// si sigue abierta. La ruta del respaldo llega al estado
/// del panel con el evento JobEvent::PitAliasBackup (solo
/// en vivo: en dry-run no se respalda nada).
fn odin_pit_alias_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    dry_run: bool,
    port: Option<String>,
    kind: PitAliasJobKind,
) {
    send_line(
        tx,
        &format!("Odin: {} on {}", kind.job_label(), device.display()),
    );
    let mut session = match OdinOpener::new().by_id(device.id).on_port(port.as_deref()).open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is erased or written.");
    }
    // En vivo con éxito el flujo de alias ya cerró la sesión
    // con finish(true); el diagnóstico nunca la cierra (no
    // hay reinicio); en dry-run o si el flujo falla la sesión
    // sigue abierta y se cierra aquí.
    let mut session_closed = false;
    if kind == PitAliasJobKind::OriginalPit {
        match send_original_pit(&mut session, &mut |line| send_line(tx, line)) {
            Ok(outcome) => {
                if dry_run {
                    send_line(tx, "Dry-run OK (nothing erased or written):");
                    send_block(tx, &session.dry_run_plan());
                } else {
                    match &outcome.backup_path {
                        Some(path) => {
                            send_event(tx, JobEvent::PitAliasBackup(path.clone()));
                        }
                        None => send_line(
                            tx,
                            "No PIT backup path was returned by the flow.",
                        ),
                    }
                    send_line(tx, kind.next_steps_line());
                }
            }
            Err(error) => send_line(tx, &format!("Send original PIT failed: {error}")),
        }
    } else {
        match run_pit_alias_targets(&mut session, &mut |line| send_line(tx, line), kind.targets())
        {
            Ok(outcome) => {
                if dry_run {
                    send_line(tx, "Dry-run OK (nothing erased or written):");
                    send_block(tx, &session.dry_run_plan());
                } else {
                    session_closed = true;
                    match &outcome.backup_path {
                        Some(path) => {
                            send_event(tx, JobEvent::PitAliasBackup(path.clone()));
                        }
                        None => send_line(
                            tx,
                            "No PIT backup path was returned by the flow.",
                        ),
                    }
                    if outcome.reboot_sent {
                        send_line(tx, "Reboot sent: the phone restarts to the system.");
                    } else {
                        send_line(
                            tx,
                            "The reboot command could not be sent; reboot the phone by hand.",
                        );
                    }
                    send_line(tx, kind.next_steps_line());
                }
            }
            Err(error) => send_line(tx, &format!("PIT alias FRP failed: {error}")),
        }
    }
    if !session_closed {
        let _ = session.end_session();
    }
}

/// Trabajo del job de verificación del PIT contra el
/// respaldo del flujo 7.6 (hilo de trabajo, nunca UI):
/// lee el fichero de respaldo, abre una sesión Odin nueva
/// en Download y compara el PIT actual del teléfono con el
/// respaldo byte a byte. Informa intacto o cambiado; si
/// cambió, dice claro que hay que restaurar el PIT desde
/// el respaldo, sin hacerlo automáticamente.
fn odin_pit_alias_verify_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    backup_path: PathBuf,
    port: Option<String>,
) {
    send_line(
        tx,
        &format!(
            "Odin: verifying PIT of {} against backup {}",
            device.display(),
            backup_path.display()
        ),
    );
    let bytes = match std::fs::read(&backup_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            send_line(
                tx,
                &format!(
                    "Could not read the PIT backup {}: {error}",
                    backup_path.display()
                ),
            );
            return;
        }
    };
    let backup = match parse_pit(&bytes) {
        Ok(pit) => pit,
        Err(error) => {
            send_line(
                tx,
                &format!(
                    "Could not parse the PIT backup {}: {error}",
                    backup_path.display()
                ),
            );
            return;
        }
    };
    let mut session = match OdinOpener::new().by_id(device.id).on_port(port.as_deref()).open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    match verify_pit_against_backup(&mut session, &backup) {
        Ok(intact) => {
            // Aviso del cierre del volcado (ver
            // OdinSession::take_pit_close_warning): el PIT se
            // acepta igual, pero el fallo queda en el log.
            // verify_pit_against_backup no tiene canal de log en
            // su firma (no se cambia); el aviso lo dejó dump_pit
            // en el slot de la sesión y se lee aquí.
            if let Some(warning) = session.take_pit_close_warning() {
                send_line(tx, &format!("Warning: {warning}"));
            }
            if intact {
                send_line(
                    tx,
                    "PIT intact: the PIT on the phone matches the backup byte for byte.",
                );
            } else {
                send_line(
                    tx,
                    "PIT CHANGED: the PIT on the phone no longer matches the backup. Restore the PIT from the backup before using the phone; this tool does not restore it automatically.",
                );
            }
        }
        Err(error) => send_line(tx, &format!("Could not verify the PIT: {error}")),
    }
    let _ = session.end_session();
}

/// Download/Odin: flashea una partición desde un fichero .lz4,
/// como menu.rs::odin_flash_lz4. Si el equipo anuncia LZ4 y el
/// frame cumple el sobre, se manda comprimido (LOKE descomprime
/// en el equipo); si no, se descomprime en el host. Con dry-run
/// solo valida y anota el plan. Sin dry-run, pide confirmación
/// en una ventana antes de flashear de verdad: nunca se escribe
/// en el equipo sin confirmar.
pub fn show_odin_lz4(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "Download / Odin: flash .lz4");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the flash is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: flashing writes to the device for real. Confirmation is required.",
        );
    }
    ui.label("Partition (PIT name, e.g. BOOT):");
    ui.text_edit_singleline(&mut app.samsung_state.lz4_partition);
    ui.label("File (.lz4):");
    pickers::open_file_field(
        ui,
        &mut app.samsung_state.lz4_path,
        pickers::LZ4_FILTERS,
        None,
    );
    ui.label(
        "Expected decompressed size in bytes (empty if unknown; only needed without passthrough):",
    );
    ui.text_edit_singleline(&mut app.samsung_state.lz4_expected_size);
    if !app.samsung_state.lz4_error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.samsung_state.lz4_error.clone(),
        );
    }
    let busy = app.is_busy();
    if ui.add_enabled(!busy, egui::Button::new("Flash")).clicked() {
        // Validación en el hilo de UI: sin USB, sin bloqueo.
        app.samsung_state.lz4_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => device,
            Err(message) => {
                app.samsung_state.lz4_error = message;
                return;
            }
        };
        let partition = app.samsung_state.lz4_partition.trim().to_string();
        if partition.is_empty() {
            app.samsung_state.lz4_error =
                "Partition name is empty: use a PIT name (e.g. BOOT).".to_string();
            return;
        }
        let path = app.samsung_state.lz4_path.trim().to_string();
        if path.is_empty() {
            app.samsung_state.lz4_error = "File path is empty.".to_string();
            return;
        }
        let expected_size = {
            let text = app.samsung_state.lz4_expected_size.trim();
            if text.is_empty() {
                None
            } else {
                match text.parse::<u64>() {
                    Ok(size) => Some(size),
                    Err(_) => {
                        app.samsung_state.lz4_error =
                            format!("Expected size is not a number: {text}");
                        return;
                    }
                }
            }
        };
        let request = Lz4FlashRequest {
            partition,
            path,
            expected_size,
        };
        if app.dry_run {
            // En dry-run no se escribe nada: no hace falta
            // confirmar, se lanza directo.
            launch_lz4_job(app, device, request);
        } else {
            // Flasheo real: se guarda la petición validada y se
            // abre la ventana de confirmación, con el equipo
            // destino fijado (revisión profunda, ítem 4).
            app.pin_confirm_device(Some(&device));
            app.samsung_state.lz4_pending = Some(request);
            app.samsung_state.confirm_flash = true;
        }
    }
    show_lz4_confirm_window(app, ui);
    show_output(ui, &app.samsung_state.lz4_output, app.is_busy());
}

/// Ventana de confirmación del flasheo real. La decisión se
/// recoge en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_lz4_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.samsung_state.confirm_flash {
        return;
    }
    let Some(request) = app.samsung_state.lz4_pending.clone() else {
        app.samsung_state.confirm_flash = false;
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
    let response = egui::Modal::new(egui::Id::unique("confirm-odin-flash")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Odin flash");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This writes to the device for real. After a successful flash, the reboot order is sent to the phone.",
            );
            ui.label(format!("Partition: {}", request.partition));
            ui.label(format!("File: {}", request.path));
            match request.expected_size {
                Some(size) => ui.label(format!("Expected decompressed size: {size} bytes")),
                None => ui.label("Expected decompressed size: unknown"),
            };
            ui.horizontal(|ui| {
                if ui.button("Flash for real").clicked() {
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
        app.samsung_state.confirm_flash = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::DownloadMode) {
            Ok(device) => launch_lz4_job(app, device, request),
            Err(message) => {
                app.samsung_state.lz4_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de flasheo LZ4 (hilo de trabajo, nunca UI).
fn launch_lz4_job(app: &mut GuiApp, device: UsbDevice, request: Lz4FlashRequest) {
    app.samsung_state.lz4_pending = None;
    let dry_run = app.dry_run;
    let port = app.selected_samsung_port();
    app.spawn_job("Odin flash .lz4", JobOutput::OdinLz4, move |tx| {
        odin_flash_lz4_job(&tx, device, request, dry_run, port);
    });
}

/// Trabajo del job de flasheo LZ4 (hilo de trabajo, nunca UI).
/// Espejo de menu.rs::odin_flash_lz4: vuelca el PIT, busca la
/// partición, decide passthrough o descompresión en el host, y
/// flashea (o anota el plan en dry-run). No reinicia el equipo.
fn odin_flash_lz4_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    request: Lz4FlashRequest,
    dry_run: bool,
    port: Option<String>,
) {
    send_line(
        tx,
        &format!("Odin: flashing {} from {}", request.partition, request.path),
    );
    let compressed = match std::fs::read(&request.path) {
        Ok(bytes) => bytes,
        Err(error) => {
            send_line(tx, &format!("Could not read {}: {error}", request.path));
            return;
        }
    };
    let mut session = match OdinOpener::new().by_id(device.id).on_port(port.as_deref()).open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is written to the device.");
    }
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            send_line(tx, &format!("Could not back up PIT file: {error}"));
            let _ = session.end_session();
            return;
        }
    };
    // Aviso del cierre del volcado (ver
    // OdinSession::take_pit_close_warning): el PIT se acepta
    // igual, pero el fallo queda en el log.
    if let Some(warning) = session.take_pit_close_warning() {
        send_line(tx, &format!("Warning: {warning}"));
    }
    let Some(entry) = pit.find_entry(&request.partition).cloned() else {
        send_line(
            tx,
            &format!("No partition {} in the PIT.", request.partition),
        );
        let _ = session.end_session();
        return;
    };
    // Si el equipo anuncia LZ4 y el frame cumple el sobre, se
    // manda comprimido y LOKE descomprime en el equipo (sin
    // descomprimir en el host y sin pedir el tamaño esperado).
    // Si no, se descomprime en el host como antes, y ahí sí hace
    // falta el tamaño esperado.
    let passthrough = session.accepts_lz4_passthrough(&compressed);
    if passthrough {
        send_line(
            tx,
            "  LZ4 passthrough: the device supports it and the frame fits; LOKE decompresses.",
        );
    } else {
        send_line(tx, "  No passthrough: decompressing on the host.");
    }
    send_line(tx, &format!("  {}", entry.display()));
    send_line(
        tx,
        &format!(
            "  file: {} ({} compressed bytes)",
            request.path,
            compressed.len()
        ),
    );
    if let Some(size) = request.expected_size {
        send_line(tx, &format!("  expected decompressed size: {size} bytes"));
    }
    let result = if passthrough {
        session.flash_lz4_compressed(&entry, &compressed)
    } else {
        session.flash_lz4(&entry, &compressed, request.expected_size)
    };
    match result {
        Ok(()) => {
            if dry_run {
                send_line(tx, "Dry-run OK (nothing written):");
                send_block(tx, &session.dry_run_plan());
                let _ = session.end_session();
            } else {
                // Una sola partición flasheada: éxito con
                // trabajo, sin dry-run. Cerrar (0x67/0x00) y
                // pedir el reinicio (0x67/0x01); el Ok solo
                // dice que la orden se envió, no que el
                // teléfono reinició.
                match session.finish(true) {
                    Ok(()) => send_line(tx, "Flash OK. Reboot order sent to the phone."),
                    Err(error) => send_line(
                        tx,
                        &format!("Flash OK, but the reboot order failed: {error}"),
                    ),
                }
            }
        }
        Err(error) => {
            // Error (un Stop llega como Err(Cancelled)): se
            // cierra sin reiniciar.
            send_line(tx, &format!("Flash failed: {error}"));
            let _ = session.end_session();
        }
    }
}

/// Download/Odin: flashea firmware Samsung en .tar/.tar.md5
/// (los 5 archivos: BL, AP, CP, CSC y USERDATA opcional), como
/// menu.rs::odin_flash_firmware. Un campo por archivo, como los
/// slots de Odin 3: si solo se da uno, flashea solo ese. CSC
/// puede venir como CSC o HOME_CSC: se flashea lo que traiga el
/// archivo. Con dry-run solo valida y anota el plan. Sin dry-run,
/// pide confirmación en una ventana (ficheros por slot, borrado
/// y avisos; sin la lista de particiones, que ya está en el
/// panel bajo cada selector) antes de flashear de verdad: nunca
/// se escribe en el equipo sin confirmar. El borrado es opcional (casilla por
/// defecto apagada): cubre la imagen USERDATA del firmware y el
/// NandErase garantizado al final; apagada, la imagen userdata se
/// omite y no hay NandErase. La repartición con el .pit es otra
/// casilla aparte (por defecto apagada): encendida, el .pit del CSC
/// se envía por 0x65 antes que las particiones; apagada, el .pit se
/// omite y se flashea con la tabla PIT actual del teléfono
/// (como HOME_CSC). El md5 de los .tar.md5 NO se verifica (solo
/// se quita el trailer) y en Odin no hay backup del contenido
/// original (solo se respalda el PIT).
/// Refresca la caché de entradas inspeccionadas por slot
/// (SamsungState::tar_slot_plan) cuando cambia la ruta, el
/// tamaño o la fecha de un slot: solo cabeceras, sin leer
/// datos. La clave es (ruta, tamaño, fecha): si el fichero
/// se reemplaza en la misma ruta, la caché se invalida sola;
/// si no cambia nada, no se reinspecciona. El resultado
/// (entradas o error) se guarda en la caché: un fichero que
/// falla no se reinspecciona en cada frame, solo cuando
/// cambia su tamaño o su fecha. La selección (tar_deselected)
/// NO se toca aquí: es por nombre de entrada, persiste entre
/// ficheros y el panel muestra su estado.
fn refresh_tar_slot_plan(app: &mut GuiApp) {
    let paths = [
        (
            FirmwareSlot::Bl,
            app.samsung_state.tar_bl_path.trim().to_string(),
        ),
        (
            FirmwareSlot::Ap,
            app.samsung_state.tar_ap_path.trim().to_string(),
        ),
        (
            FirmwareSlot::Cp,
            app.samsung_state.tar_cp_path.trim().to_string(),
        ),
        (
            FirmwareSlot::Csc,
            app.samsung_state.tar_csc_path.trim().to_string(),
        ),
        (
            FirmwareSlot::Userdata,
            app.samsung_state.tar_userdata_path.trim().to_string(),
        ),
    ];
    for (slot, path) in paths {
        // Tamaño y fecha baratos (un stat): la clave de la
        // caché. Sin fichero, clave vacía.
        let (len, mtime) = match std::fs::metadata(&path) {
            Ok(meta) => {
                let mtime = match meta.modified() {
                    Ok(mtime) => mtime,
                    Err(_) => std::time::SystemTime::UNIX_EPOCH,
                };
                (meta.len(), mtime)
            }
            Err(_) => (0, std::time::SystemTime::UNIX_EPOCH),
        };
        let cached = app.samsung_state.tar_slot_plan.iter().any(
            |(cached_slot, cached_path, cached_len, cached_mtime, _)| {
                *cached_slot == slot
                    && *cached_path == path
                    && *cached_len == len
                    && *cached_mtime == mtime
            },
        );
        if cached {
            continue;
        }
        // Ruta, tamaño o fecha distintos: la entrada vieja de
        // la caché ya no vale.
        app.samsung_state
            .tar_slot_plan
            .retain(|(cached_slot, _, _, _, _)| *cached_slot != slot);
        if path.is_empty() {
            continue;
        }
        // El resultado (entradas o error) se guarda en la
        // caché: un fichero que falla no se reinspecciona en
        // cada frame, solo cuando cambia su tamaño o su fecha.
        // La selección (tar_deselected) NO se toca aquí: es
        // por nombre de entrada, persiste entre ficheros y el
        // panel muestra su estado.
        let inspected = inspect_firmware_file(slot, PathBuf::from(&path).as_path());
        app.samsung_state
            .tar_slot_plan
            .push((slot, path, len, mtime, inspected));
    }
}

/// ¿Tiene este slot su inspección en caché con resultado OK
/// para su ruta actual? Solo lectura de la caché (sin I/O):
/// el stepper del flasheo lo usa para saber si las
/// particiones del slot están resueltas.
fn tar_slot_inspected_ok(state: &SamsungState, slot: FirmwareSlot) -> bool {
    // La caché guarda la ruta recortada (ver
    // refresh_tar_slot_plan): se compara recortada también.
    let path = tar_slot_path(state, slot).trim();
    state.tar_slot_plan.iter().any(
        |(cached_slot, cached_path, _, _, result)| {
            *cached_slot == slot && cached_path == path && result.is_ok()
        },
    )
}

/// Huella (tamaño, fecha de modificación) del fichero de un
/// slot: de la caché de `refresh_tar_slot_plan` si la tiene
/// para esa ruta, o de un stat directo si no (respaldo de la
/// inspección fuera de caché). Es la misma clave que usa la
/// caché para invalidarse.
fn tar_slot_fingerprint(
    state: &SamsungState,
    slot: FirmwareSlot,
    path: &str,
) -> Option<(u64, std::time::SystemTime)> {
    if let Some((_, _, len, mtime, _)) = state.tar_slot_plan.iter().find(
        |(cached_slot, cached_path, _, _, _)| *cached_slot == slot && cached_path == path,
    ) {
        return Some((*len, *mtime));
    }
    let meta = std::fs::metadata(path).ok()?;
    Some((
        meta.len(),
        meta.modified()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH),
    ))
}

/// Huellas de un plan inspeccionado (slot, ruta, tamaño,
/// fecha): una por entrada del plan, para
/// `TarFlashRequest::plan_fingerprints`. Sin huella (fichero
/// que ya no se puede leer al pulsar FLASH), tamaño 0 y fecha
/// de época: el job lo detecta como cambio y re-inspecciona.
fn tar_plan_fingerprints(
    state: &SamsungState,
    plan: &[(FirmwareSlot, String, Vec<PlannedEntry>)],
) -> Vec<(FirmwareSlot, String, u64, std::time::SystemTime)> {
    plan.iter()
        .map(|(slot, path, _)| {
            let (len, mtime) = tar_slot_fingerprint(state, *slot, path)
                .unwrap_or((0, std::time::SystemTime::UNIX_EPOCH));
            (*slot, path.clone(), len, mtime)
        })
        .collect()
}

/// Entradas inspeccionadas de un slot desde la caché de
/// `refresh_tar_slot_plan` (sin I/O): el resultado guardado
/// (entradas o error) para la ruta actual del slot. None si
/// la caché no tiene entrada para esa ruta — no debería pasar
/// (el panel refresca la caché cada frame antes de pintar),
/// pero el llamador cae entonces a `inspect_firmware_file`.
/// El handler de FLASH usa esto en vez de re-inspeccionar el
/// tar (revisión profunda, ítem 7): la inspección ya se hizo
/// en este mismo frame, y el md5 ya NO se verifica aquí.
fn cached_tar_slot_entries(
    state: &SamsungState,
    slot: FirmwareSlot,
    path: &str,
) -> Option<Result<Vec<PlannedEntry>, String>> {
    state
        .tar_slot_plan
        .iter()
        .find(|(cached_slot, cached_path, _, _, _)| {
            *cached_slot == slot && cached_path == path
        })
        .map(|(_, _, _, _, result)| result.clone())
}

/// Desplegable de particiones de UN slot, bajo su propio
/// selector de fichero (2026-11-23, a petición de Lachi: el
/// desplegable estaba en una sección aparte, debajo de todos
/// los selectores, y se perdía de vista; ahora va pegado a su
/// fichero). El slot con fichero muestra sus entradas con
/// checkbox (todo marcado por defecto). No es una ventana ni
/// una pestaña nueva. El .pit y la imagen userdata omitida
/// (borrado OFF) no se ofrecen: los controla la casilla de
/// borrado, como en la ventana de confirmación. La entrada de
/// la caché se clona: los checkboxes mutan tar_deselected
/// mientras se itera. El título ya no repite la ruta: está en
/// la fila de arriba.
fn show_tar_slot_selector(app: &mut GuiApp, ui: &mut egui::Ui, slot: FirmwareSlot) {
    // Un slot desactivado no muestra su desplegable (tampoco
    // entra en el plan aunque tenga fichero).
    if !app.samsung_state.tar_slot_enabled[slot.order()] {
        return;
    }
    let Some((_, _, _, _, inspected)) = app
        .samsung_state
        .tar_slot_plan
        .iter()
        .find(|(cached_slot, _, _, _, _)| *cached_slot == slot)
        .cloned()
    else {
        return;
    };
    match &inspected {
        Err(error) => {
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                format!("No se pudo leer {}: {error}", slot.label()),
            );
        }
        Ok(entries) => {
            egui::CollapsingHeader::new(format!(
                "[{}] particiones ({})",
                slot.label(),
                entries.len()
            ))
                .default_open(false)
                .show(ui, |ui| {
                    // "Marcar todo" del slot: olvida sus
                    // desmarcadas (es el único sitio donde se
                    // borra selección; cambiar el fichero no
                    // la borra).
                    if ui.button("Marcar todo").clicked() {
                        app.samsung_state.tar_deselected.clear_slot(slot);
                    }
                    for entry in entries {
                if entry.is_pit {
                    if app.samsung_state.tar_repartition {
                        ui.colored_label(
                            error_text_color(ui.visuals().dark_mode),
                            format!(
                                "    {}: REPARTITION — flashing the PIT wipes ALL data (the bootloader applies the new partition table and reformats)",
                                entry.entry_name
                            ),
                        );
                    } else {
                        ui.label(format!(
                            "    {}: omitted (repartition is OFF — repartition with the .pit wipes data)",
                            entry.entry_name
                        ));
                    }
                } else if entry.is_userdata_image() && !app.samsung_state.tar_erase_userdata {
                    ui.label(format!(
                        "    {}: omitted (erase is OFF — the USERDATA image erases user data)",
                        entry.entry_name
                    ));
                } else {
                    // Checkbox por partición: todo marcado por
                    // defecto. El .pit y la imagen userdata
                    // omitida no se ofrecen (el .pit lo controla
                    // la casilla de repartition; la imagen
                    // userdata, la de borrado).
                    let mut checked = app
                        .samsung_state
                        .tar_deselected
                        .is_selected_named(slot, &entry.entry_name);
                    let label = format!(
                        "    {} -> {} ({} bytes{})",
                        entry.entry_name,
                        entry.partition_base,
                        entry.size_bytes,
                        if entry.compressed { ", lz4" } else { "" },
                    );
                    if ui.checkbox(&mut checked, label).changed() {
                        if checked {
                            app.samsung_state
                                .tar_deselected
                                .select(slot, &entry.entry_name);
                        } else {
                            app.samsung_state
                                .tar_deselected
                                .deselect(slot, &entry.entry_name);
                        }
                    }
                }
            }
        });
        }
    }
}

/// Ruta del slot en el estado (lectura).
fn tar_slot_path(state: &SamsungState, slot: FirmwareSlot) -> &str {
    match slot {
        FirmwareSlot::Bl => &state.tar_bl_path,
        FirmwareSlot::Ap => &state.tar_ap_path,
        FirmwareSlot::Cp => &state.tar_cp_path,
        FirmwareSlot::Csc => &state.tar_csc_path,
        FirmwareSlot::Userdata => &state.tar_userdata_path,
    }
}

/// Ruta del slot en el estado (escritura).
fn tar_slot_path_mut(state: &mut SamsungState, slot: FirmwareSlot) -> &mut String {
    match slot {
        FirmwareSlot::Bl => &mut state.tar_bl_path,
        FirmwareSlot::Ap => &mut state.tar_ap_path,
        FirmwareSlot::Cp => &mut state.tar_cp_path,
        FirmwareSlot::Csc => &mut state.tar_csc_path,
        FirmwareSlot::Userdata => &mut state.tar_userdata_path,
    }
}

/// La casilla del slot sigue a la ruta: solo cambia cuando la
/// ruta cambia (tecleo, Browse, Autocompletar o Clear). Si la
/// ruta se vacía, el slot se desmarca; si aparece un fichero,
/// se marca. Si la ruta no cambia, el estado manual se
/// respeta tal cual: el clic en la casilla sobrevive entre
/// frames. El guard antiguo apagaba la casilla en cada frame
/// si la ruta estaba vacía, así que un slot sin fichero nunca
/// se podía marcar; y como Browse estaba deshabilitado hasta
/// marcar, el slot quedaba bloqueado por los dos lados.
/// La comparación recorta espacios, como el resto del panel.
fn slot_enabled_after_path_change(enabled: bool, path_before: &str, path_after: &str) -> bool {
    if path_before.trim() == path_after.trim() {
        enabled
    } else {
        !path_after.trim().is_empty()
    }
}

/// "Autocompletar": rellena los 5 slots desde una carpeta de
/// firmware (ver autofill_slots). La carpeta ES el conjunto:
/// los slots con fichero en ella se ponen y los que no aparecen
/// se vacían, para no mezclar firmwares de carpetas distintas.
/// Toca las rutas y DESMARCA los slots que quedan vacíos (una
/// casilla marcada en un slot sin fichero sugiere que se
/// flasheará, aunque collect_enabled_slots lo excluya). Solo se
/// La casilla sigue al fichero: el slot que se llena se
/// marca y el que queda vacío se desmarca. La carpeta queda en
/// el historial de la sesión (la más reciente primero, sin
/// duplicados, como mucho 10).
fn apply_autofill(state: &mut SamsungState, dir: &std::path::Path) {
    let found = autofill_slots(dir);
    for slot in FirmwareSlot::ALL {
        let path = found
            .iter()
            .find(|(found_slot, _)| *found_slot == slot)
            .map(|(_, path)| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        let has_file = !path.is_empty();
        *tar_slot_path_mut(state, slot) = path;
        // La casilla sigue al fichero: con fichero se marca,
        // sin fichero se desmarca. Sin esto, con el defecto
        // desmarcado, Autocompletar dejaría los 5 slots
        // llenos pero apagados y habría que marcarlos a mano.
        state.tar_slot_enabled[slot.order()] = has_file;
    }
    let dir_text = dir.to_string_lossy().into_owned();
    state.tar_autofill_folder = dir_text.clone();
    state.tar_autofill_folders.retain(|folder| folder != &dir_text);
    state.tar_autofill_folders.insert(0, dir_text);
    state.tar_autofill_folders.truncate(10);
}

/// "Clear": vacía las 5 rutas de slot + el campo de
/// Autocompletar y desmarca los 5 slots (vacios, no salen
/// marcados). No toca el resto del estado (selección de
/// particiones, salida, progreso...). El historial de
/// carpetas de Autocompletar se conserva: es un atajo de la
/// sesión, no parte del formulario.
fn clear_tar_form(state: &mut SamsungState) {
    for slot in FirmwareSlot::ALL {
        *tar_slot_path_mut(state, slot) = String::new();
    }
    state.tar_slot_enabled = [false; 5];
    state.tar_autofill_folder = String::new();
    state.tar_error = String::new();
}

/// Etiquetas de los jobs de este panel (las compara el
/// stepper con app.busy / last_job_summary; mismos
/// literales que usan los lanzamientos).
const TAR_FLASH_JOB_LABEL: &str = "Odin flash firmware .tar";
const ZERO_WRITE_JOB_LABEL: &str = "Odin overwrite partitions with zeros";

pub fn show_odin_tar(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "Download / Odin: flash firmware .tar/.tar.md5");
    ui.label(selected_device_line(app));
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the flash is only validated and planned, nothing is written.",
        );
    } else {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "Dry-run is OFF: flashing writes to the device for real. Confirmation is required.",
        );
    }
    if app.samsung_state.tar_check_md5 {
        ui.label("Odin cannot read partition contents back, so there is no backup of the original content — only the PIT is backed up. Check MD5 is ON: every .tar.md5 is verified before flashing (slow on big AP files).");
    } else {
        ui.label("Odin cannot read partition contents back, so there is no backup of the original content — only the PIT is backed up. The md5 of .tar.md5 files is NOT verified (only stripped) — turn on Check MD5 to verify them.");
    }
    // "Autocompletar" (el "Recent" de otras tools, con mejor
    // nombre): se elige un fichero cualquiera y se rellenan
    // los 5 slots con los correspondientes de su carpeta
    // (BL_/AP_/CP_/CSC_/USERDATA_). El combo recuerda las
    // carpetas usadas en esta sesión para rellenar de nuevo
    // desde una de ellas sin abrir el diálogo.
    let folders = app.samsung_state.tar_autofill_folders.clone();
    let current_folder = app.samsung_state.tar_autofill_folder.clone();
    let mut refill_from: Option<String> = None;
    ui.horizontal(|ui| {
        ui.label("Autocompletar").on_hover_text("Pick any of the five firmware files (BL_/AP_/CP_/CSC_/USERDATA_): the 5 slots are filled from its folder. The combo remembers the folders used in this session.");
        egui::ComboBox::from_id_salt("tar_autofill_folder")
            .selected_text(if current_folder.is_empty() {
                "Elegir carpeta…"
            } else {
                &current_folder
            })
            .width(320.0)
            .show_ui(ui, |ui| {
                for folder in &folders {
                    if ui
                        .selectable_label(current_folder == *folder, folder)
                        .clicked()
                    {
                        refill_from = Some(folder.clone());
                    }
                }
            });
        if ui.button("Open").clicked() {
            // Carpeta inicial: la última de Autocompletar, o la
            // del primer slot con fichero.
            let fallback = {
                let current = app.samsung_state.tar_autofill_folder.trim().to_string();
                if !current.is_empty() {
                    Some(PathBuf::from(current))
                } else {
                    FirmwareSlot::ALL.iter().find_map(|slot| {
                        let path = tar_slot_path(&app.samsung_state, *slot);
                        let path = std::path::Path::new(path.trim());
                        path.parent().map(PathBuf::from).filter(|dir| dir.is_dir())
                    })
                }
            };
            if let Some(picked) = pickers::pick_file(pickers::TAR_FILTERS, fallback) {
                if let Some(dir) = picked.parent() {
                    let dir = dir.to_path_buf();
                    apply_autofill(&mut app.samsung_state, &dir);
                }
            }
        }
    });
    if let Some(folder) = refill_from {
        apply_autofill(&mut app.samsung_state, std::path::Path::new(&folder));
    }
    // Refrescar la caché de entradas por slot (solo cabeceras)
    // ANTES de las filas: los desplegables de particiones ya
    // van pegados a su slot, dentro del bucle, y se alimentan
    // de esta caché sin releer el tar en cada frame. Una ruta
    // tecleada en este frame se refleja en el desplegable en
    // el siguiente (la caché se refresca una vez por frame).
    refresh_tar_slot_plan(app);
    // Stepper (tanda 5, lote 3): refleja el estado real del
    // flujo — slots con fichero, particiones resueltas en la
    // caché (sin releer tars: se refrescó justo arriba),
    // plan validado, trabajo en curso o terminado.
    let (tar_current, tar_finished) = {
        let enabled_slots: Vec<FirmwareSlot> = FirmwareSlot::ALL
            .iter()
            .copied()
            .filter(|slot| {
                app.samsung_state.tar_slot_enabled[slot.order()]
                    && !tar_slot_path(&app.samsung_state, *slot).trim().is_empty()
            })
            .collect();
        let has_files = !enabled_slots.is_empty();
        let partitions_resolved = enabled_slots
            .iter()
            .all(|slot| tar_slot_inspected_ok(&app.samsung_state, *slot));
        let plan_ready = app.samsung_state.tar_pending.is_some();
        let running = app.busy.as_deref() == Some(TAR_FLASH_JOB_LABEL);
        let finished = app
            .last_job_summary
            .as_ref()
            .is_some_and(|summary| summary.label == TAR_FLASH_JOB_LABEL);
        stepper::tar_flash_stage(has_files, partitions_resolved, plan_ready, running, finished)
    };
    stepper::show_stepper(
        ui,
        &["Archivos", "Particiones", "Plan", "Confirmar"],
        tar_current,
        tar_finished,
    );
    // Filas de slot: checkbox de activación + campo de ruta +
    // "Browse…", con su desplegable de particiones debajo.
    // Un slot desactivado se excluye del plan aunque tenga
    // fichero (y su desplegable no se muestra); la ruta se
    // conserva por si se reactiva. Browse va siempre
    // habilitado, y la casilla sigue a la ruta: elegir un
    // fichero (Browse o tecleo) marca el slot, vaciar la
    // ruta lo desmarca, y el clic manual sobrevive mientras
    // la ruta no cambie (slot_enabled_after_path_change).
    // Autocompletar sigue marcando/desmarcando según haya
    // fichero.
    for slot in FirmwareSlot::ALL {
        // La ruta antes de la fila: open_file_field no dice
        // si cambió el valor, así que se detecta por
        // comparación (tecleo y Browse pasan por el mismo
        // String).
        let path_before = tar_slot_path(&app.samsung_state, slot)
            .trim()
            .to_string();
        ui.horizontal(|ui| {
            ui.checkbox(
                &mut app.samsung_state.tar_slot_enabled[slot.order()],
                slot.label(),
            );
            pickers::open_file_field(
                ui,
                tar_slot_path_mut(&mut app.samsung_state, slot),
                pickers::TAR_FILTERS,
                None,
            );
        });
        // Solo si cambió la ruta se toca la casilla: un slot
        // sin fichero sí se puede marcar a mano (el plan solo
        // incluye slots activados CON fichero).
        let path_after = tar_slot_path(&app.samsung_state, slot)
            .trim()
            .to_string();
        let enabled = app.samsung_state.tar_slot_enabled[slot.order()];
        app.samsung_state.tar_slot_enabled[slot.order()] =
            slot_enabled_after_path_change(enabled, &path_before, &path_after);
        if slot == FirmwareSlot::Userdata {
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "USERDATA file (.tar/.tar.md5, optional): flashing the factory USERDATA image erases all user data.",
            );
        }
        show_tar_slot_selector(app, ui, slot);
    }
    // Fila de opciones + botones: Reboot ON por defecto
    // (comportamiento actual), Check MD5 OFF (opt-in: hashear
    // un AP de 2,5 GB cuesta tiempo), Re-partition OFF y NAND
    // erase OFF (destructivos, y separados: se puede
    // reparticionar sin borrar, y borrar sin reparticionar).
    // FLASH lanza la validación de abajo; Clear vacía el
    // formulario. El clic se recoge en una variable:
    // el `return` del handler sale de show_odin_tar, y dentro
    // del horizontal solo saldría del horizontal.
    let busy = app.is_busy();
    let mut flash_clicked = false;
    ui.horizontal(|ui| {
        ui.checkbox(&mut app.samsung_state.tar_reboot, "Reboot")
            .on_hover_text("After a successful flash, send the reboot order (0x67/0x01). OFF: the session only closes and you reboot the phone by hand.");
        ui.checkbox(&mut app.samsung_state.tar_check_md5, "Check MD5")
            .on_hover_text("Verify every .tar.md5 before flashing. Slow on big AP files (the whole file is hashed); OFF by default, like Odin 3.");
        ui.checkbox(&mut app.samsung_state.tar_repartition, "Re-partition")
            .on_hover_text("Send the .pit from the CSC file first (0x65) so the phone re-partitions. OFF: no PIT is sent; the phone keeps its current partition table (HOME_CSC-style, no repartition).");
        ui.checkbox(&mut app.samsung_state.tar_erase_userdata, "NAND erase")
            .on_hover_text("Flash the USERDATA factory image AND run NandErase (0x64/0x07) at the end. Erases all user data (factory reset); cannot be undone. The wipe is guaranteed even if neither CSC nor USERDATA is flashed.");
        if ui.add_enabled(!busy, egui::Button::new("FLASH")).clicked() {
            flash_clicked = true;
        }
        if ui.add_enabled(!busy, egui::Button::new("Clear")).clicked() {
            clear_tar_form(&mut app.samsung_state);
        }
    });
    // Aviso destructivo SIEMPRE visible (no solo en el
    // tooltip ni en la ayuda plegada): el borrado y la
    // repartición quitan datos del teléfono (DeepSeek,
    // revisión del diseño).
    ui.colored_label(
        error_text_color(ui.visuals().dark_mode),
        "NAND erase erases all user data (factory reset) and cannot be undone; re-partition sends the CSC .pit and can also wipe data.",
    );
    // La ayuda larga vivía aquí como un párrafo enorme bajo
    // las opciones; ahora va plegada (cada opción lleva su
    // resumen en el tooltip). El texto se conserva tal cual.
    egui::CollapsingHeader::new("Help: what each option does")
        .default_open(false)
        .show(ui, |ui| {
            ui.label("Reboot: after a successful flash, the session closes (0x67/0x00) and sends the reboot order (0x67/0x01). OFF: the session only closes and you reboot the phone by hand.");
            ui.label("Check MD5: every .tar.md5 is verified before flashing (slow on big AP files). OFF by default: the md5 is only stripped, like Odin 3.");
            ui.label("Re-partition is separate: OFF (default) the .pit is omitted and the flash uses the phone's current PIT table (HOME_CSC-style, no repartition); ON the .pit from the CSC file is sent first (0x65).");
            ui.label("NAND erase covers the USERDATA firmware image and the NandErase at the end of the flash. OFF (default): the userdata image is omitted from the plan and no NandErase runs. ON: the userdata image is flashed, AND a userdata erase (NandErase 0x64/0x07) runs at the end of the flash — the wipe is guaranteed even if neither CSC nor USERDATA is flashed. Erases all user data (factory reset); cannot be undone.");
            ui.label("Odin cannot read partition contents back, so there is no backup of the original content — only the PIT is backed up.");
        });
    // Fila scatter (MTK): no toca el flasheo. Genera el
    // scatter de SP Flash Tool desde el .pit del CSC (y el
    // preloader del BL si lo trae); solo lee ficheros del
    // disco, sin equipo conectado. El clic se recoge en una
    // variable, como el de FLASH.
    let mut scatter_clicked = false;
    ui.horizontal(|ui| {
        ui.label("Scatter (MTK)").on_hover_text("Generate the SP Flash Tool scatter (MTK) from the .pit inside the CSC tar; the preloader comes from the BL tar if it has preloader.img. Reads files from disk only, no device needed.");
        ui.label("Platform:");
        ui.add(
            egui::TextEdit::singleline(&mut app.samsung_state.tar_scatter_platform)
                .desired_width(90.0),
        )
        .on_hover_text("MTK platform for the scatter header and file name (e.g. MT6765). Also used as the scatter project: the PIT has no project codename.");
        if ui
            .add_enabled(!busy, egui::Button::new("Exportar scatter"))
            .clicked()
        {
            scatter_clicked = true;
        }
    });
    if !app.samsung_state.tar_error.is_empty() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            app.samsung_state.tar_error.clone(),
        );
    }
    if flash_clicked {
        // Validación en el hilo de UI: sin USB, sin bloqueo.
        // Solo cabeceras de los tars (host-only).
        app.samsung_state.tar_error.clear();
        let device = match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => device,
            Err(message) => {
                app.samsung_state.tar_error = message;
                return;
            }
        };
        // Solo los slots activados y con fichero (en orden
        // BL/AP/CP/CSC/USERDATA): un slot desactivado no entra
        // en el plan aunque tenga ruta.
        let paths = collect_enabled_slots(
            FirmwareSlot::ALL
                .iter()
                .map(|slot| {
                    (
                        *slot,
                        tar_slot_path(&app.samsung_state, *slot).trim().to_string(),
                    )
                })
                .collect::<Vec<_>>(),
            app.samsung_state.tar_slot_enabled,
        );
        let mut slots: Vec<(FirmwareSlot, String)> = Vec::new();
        let mut plan: Vec<(FirmwareSlot, String, Vec<PlannedEntry>)> = Vec::new();
        for (slot, path) in paths {
            if path.is_empty() {
                continue;
            }
            // Sin MD5 aquí y sin re-inspeccionar (revisión
            // profunda, ítem 7): el md5 se verifica en el job
            // de flasheo, y las entradas salen de la caché de
            // refresh_tar_slot_plan (ya inspeccionadas en este
            // mismo frame). Solo si la caché no tiene la ruta
            // se inspecciona aquí como respaldo.
            let inspected = match cached_tar_slot_entries(&app.samsung_state, slot, &path) {
                Some(result) => result,
                None => inspect_firmware_file(slot, PathBuf::from(&path).as_path()),
            };
            match inspected {
                Ok(entries) => {
                    slots.push((slot, path.clone()));
                    plan.push((slot, path, entries));
                }
                Err(error) => {
                    app.samsung_state.tar_error =
                        format!("Could not read {}: {error}", slot.label());
                    return;
                }
            }
        }
        if slots.is_empty() {
            app.samsung_state.tar_error =
                "No firmware file given: fill in at least one slot (BL/AP/CP/CSC/USERDATA)."
                    .to_string();
            return;
        }
        // Huella de cada fichero al inspeccionarlo: el job
        // la usa para validar que el fichero no cambió entre
        // el clic y el flasheo (misma clave —ruta, tamaño,
        // fecha— que la caché de slots).
        let fingerprints = tar_plan_fingerprints(&app.samsung_state, &plan);
        let request = TarFlashRequest {
            slots,
            plan,
            plan_fingerprints: fingerprints,
            erase: app.samsung_state.tar_erase_userdata,
            repartition: app.samsung_state.tar_repartition,
            reboot: app.samsung_state.tar_reboot,
            check_md5: app.samsung_state.tar_check_md5,
            // La selección ya se hizo en línea, bajo cada
            // selector del panel: no se reinicia aquí (antes se
            // vaciaba al construir cada petición nueva, cuando
            // los checkboxes vivían en la ventana de
            // confirmación).
            selection: app.samsung_state.tar_deselected.clone(),
        };
        if app.dry_run {
            // En dry-run no se escribe nada: no hace falta
            // confirmar, se lanza directo.
            launch_tar_job(app, device, request);
        } else {
            // Flasheo real: se guarda la petición validada y se
            // abre la ventana de confirmación, con el equipo
            // destino fijado (revisión profunda, ítem 4).
            app.pin_confirm_device(Some(&device));
            app.samsung_state.tar_pending = Some(request);
            app.samsung_state.confirm_tar_flash = true;
        }
    }
    if scatter_clicked {
        // Solo lee ficheros del disco (cabeceras de los tars
        // + los bytes del .pit): rápido, en el hilo de UI.
        app.samsung_state.tar_error.clear();
        let csc_path = app.samsung_state.tar_csc_path.trim().to_string();
        if csc_path.is_empty() {
            app.samsung_state.tar_error =
                "El slot CSC está vacío: pon el tar del CSC para leer su .pit.".to_string();
        } else {
            let platform = {
                let platform = app.samsung_state.tar_scatter_platform.trim();
                if platform.is_empty() {
                    DEFAULT_PLATFORM.to_string()
                } else {
                    platform.to_string()
                }
            };
            let bl_path = app.samsung_state.tar_bl_path.trim().to_string();
            let bl = if bl_path.is_empty() {
                None
            } else {
                Some(std::path::Path::new(bl_path.as_str()))
            };
            match scatter_from_tars(
                std::path::Path::new(csc_path.as_str()),
                bl,
                &platform,
                &platform,
            ) {
                Ok(doc) => {
                    let default_name = scatter_file_name(&platform);
                    let fallback_dir = default_scatter_dir(std::path::Path::new(
                        csc_path.as_str(),
                    ));
                    match pickers::pick_save_file(
                        pickers::SCATTER_FILTERS,
                        fallback_dir,
                        Some(&default_name),
                    ) {
                        Some(out) => match std::fs::write(&out, &doc.text) {
                            Ok(()) => {
                                app.samsung_state.tar_output = vec![format!(
                                    "Scatter guardado: {} ({} particiones{}{})",
                                    out.display(),
                                    doc.partitions,
                                    if doc.preloader_included {
                                        ", con preloader"
                                    } else {
                                        ", sin preloader"
                                    },
                                    if doc.bl_had_no_preloader {
                                        " (el BL no trae preloader.img)"
                                    } else {
                                        ""
                                    }
                                )];
                            }
                            Err(error) => {
                                app.samsung_state.tar_error = format!(
                                    "No se pudo guardar {}: {error}",
                                    out.display()
                                );
                            }
                        },
                        None => {
                            // Diálogo cancelado: no se toca nada.
                        }
                    }
                }
                Err(error) => {
                    app.samsung_state.tar_error = error;
                }
            }
        }
    }
    show_tar_confirm_window(app, ui);
    show_flash_progress_bar(ui, app);
    show_output(ui, &app.samsung_state.tar_output, app.is_busy());
}

/// Barra de progreso del flasheo de firmware (ver
/// odin_flash_firmware_tar_job): se muestra mientras el job
/// está ocupado y la sesión ya empezó una partición. La barra
/// es la fracción de TODO el flasheo; el texto dice la
/// partición actual, sus bytes y su fracción. Sin esto, un
/// super de 2,5 GB no muestra nada durante minutos y parece
/// trabado (log 2026-11-23 13:15 UTC).
fn show_flash_progress_bar(ui: &mut egui::Ui, app: &GuiApp) {
    let Some(progress) = &app.samsung_state.tar_flash_progress else {
        return;
    };
    if !app.is_busy() {
        return;
    }
    let Ok(snapshot) = progress.lock() else {
        return;
    };
    if snapshot.partition.is_empty() {
        return;
    }
    ui.add(
        egui::ProgressBar::new(snapshot.overall_fraction()).text(format!(
            "{}: {} / {} ({:.0}%) — total {:.0}%",
            snapshot.partition,
            human_size(snapshot.partition_done_bytes),
            human_size(snapshot.partition_total_bytes),
            snapshot.partition_fraction() * 100.0,
            snapshot.overall_fraction() * 100.0,
        )),
    );
    if snapshot.partitions_total > 0 {
        ui.label(format!(
            "Flasheando partición {} de {}...",
            snapshot.partitions_done + 1,
            snapshot.partitions_total
        ));
    }
}

/// Ventana de confirmación del flasheo de firmware: solo los
/// ficheros por slot, el borrado y los avisos — SIN la lista
/// de particiones (a petición de Lachi, 2026-11-23: la lista
/// completa con checkboxes ya está en el panel, bajo cada
/// selector BL/AP/CP/CSC/USERDATA). La decisión se recoge en
/// variables locales y el job se lanza fuera de la ventana.
fn show_tar_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.samsung_state.confirm_tar_flash {
        return;
    }
    let Some(mut request) = app.samsung_state.tar_pending.clone() else {
        app.samsung_state.confirm_tar_flash = false;
        app.clear_confirm_device();
        return;
    };
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    let has_pit = request
        .plan
        .iter()
        .any(|(_, _, entries)| entries.iter().any(|entry| entry.is_pit));
    let has_userdata_image = request.plan.iter().any(|(_, _, entries)| {
        entries.iter().any(|entry| entry.is_userdata_image())
    });
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-odin-firmware-flash")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm Odin firmware flash");
            ui.label(device_line.as_str());
            // Red de seguridad para pantallas bajas o DPI alto: si
            // el contenido (avisos + ficheros + botones) supera
            // 640 px, el modal entero hace scroll y los botones
            // se alcanzan.
            let _ = egui::ScrollArea::vertical().max_height(640.0).show(ui, |ui| {
            if request.reboot {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "This writes to the device for real. After a successful flash, the reboot order is sent to the phone.",
                );
            } else {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "This writes to the device for real. The phone will NOT reboot after the flash: reboot it by hand to apply the change.",
                );
            }
            ui.label(format!(
                "Erase user data: {}",
                if request.erase {
                    "YES — userdata erase (NandErase) will run at the end of the flash, even if neither CSC nor USERDATA is flashed"
                } else {
                    "NO"
                }
            ));
            ui.label(format!(
                "Re-partition: {}",
                if request.repartition {
                    "YES — the .pit from the CSC file will be sent first (0x65), before the partitions"
                } else {
                    "NO — the flash uses the phone's current PIT table"
                }
            ));
            ui.label(format!(
                "Reboot after flash: {}",
                if request.reboot {
                    "YES — the reboot order is sent after a successful flash"
                } else {
                    "NO — reboot the phone by hand"
                }
            ));
            ui.label(format!(
                "Check MD5: {}",
                if request.check_md5 {
                    "ON — the .tar.md5 files will be verified in the flash job, before opening the Odin session (a mismatch aborts the flash)"
                } else {
                    "OFF — the md5 of .tar.md5 files is not verified"
                }
            ));
            // Sin lista de particiones ni de ficheros (2026-11-23,
            // a petición de Lachi): las particiones ya se eligen
            // en el panel, bajo cada selector, y los ficheros se
            // ven ahí mismo; aquí solo estorbaban. Quedan solo
            // las opciones y los avisos.
            if !app.samsung_state.tar_deselected.is_empty() {
                // AVB: boot y vbmeta van juntos; dejar uno viejo
                // y el otro nuevo puede dejar el teléfono sin arrancar.
                let deselected_avb = request.plan.iter().any(|(slot, _, entries)| {
                    entries.iter().any(|entry| {
                        !entry.is_pit
                            && !(entry.is_userdata_image() && !request.erase)
                            && !app
                                .samsung_state
                                .tar_deselected
                                .is_selected_named(*slot, &entry.entry_name)
                            && {
                                let lower = entry.entry_name.to_lowercase();
                                lower.contains("boot") || lower.contains("vbmeta")
                            }
                    })
                });
                if deselected_avb {
                    ui.colored_label(
                        warning_text_color(ui.visuals().dark_mode),
                        "Desmarcaste boot o vbmeta: el arranque verificado (AVB) los ata; si uno queda viejo y el otro es nuevo, el teléfono puede no arrancar.",
                    );
                }
                let deselected_userdata = request.plan.iter().any(|(slot, _, entries)| {
                    entries.iter().any(|entry| {
                        entry.is_userdata_image()
                            && !app
                                .samsung_state
                                .tar_deselected
                                .is_selected_named(*slot, &entry.entry_name)
                    })
                });
                if deselected_userdata && request.erase {
                    ui.colored_label(
                        warning_text_color(ui.visuals().dark_mode),
                        "La imagen USERDATA no se flashea (desmarcada), pero el NandErase final sigue borrando todos los datos.",
                    );
                }
            }
            ui.label("Entries without a PIT match are skipped when the PIT is read.");
            if has_pit && request.repartition {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "The plan includes repartition with the .pit: ALL DATA WILL BE WIPED.",
                );
            }
            if request.repartition && !has_pit {
                ui.colored_label(
                    warning_text_color(ui.visuals().dark_mode),
                    "Re-partition is ON but no .pit was found in the CSC file: the flash will proceed WITHOUT repartition.",
                );
            }
            if has_userdata_image && request.erase {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "USERDATA is in the plan: flashing the factory USERDATA image erases all user data.",
                );
            }
            if request.erase {
                ui.colored_label(
                    error_text_color(ui.visuals().dark_mode),
                    "Erase is ON: NandErase will run at the end of the flash and wipes ALL user data, even if neither CSC nor USERDATA is flashed.",
                );
            }
            ui.horizontal(|ui| {
                if ui.button("Flash for real").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
            });
        },
    );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        app.samsung_state.confirm_tar_flash = false;
    }
    if confirmed {
        // La selección de checkboxes se aplica al lanzar: la
        // petición se construyó antes de abrir la ventana.
        request.selection = app.samsung_state.tar_deselected.clone();
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::DownloadMode) {
            Ok(device) => launch_tar_job(app, device, request),
            Err(message) => {
                app.samsung_state.tar_error = message.clone();
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Lanza el job de flasheo de firmware (hilo de trabajo, nunca UI).
fn launch_tar_job(app: &mut GuiApp, device: UsbDevice, request: TarFlashRequest) {
    app.samsung_state.tar_pending = None;
    let dry_run = app.dry_run;
    let port = app.selected_samsung_port();
    // Barra de progreso: el estado lo crea el hilo de UI y el
    // job lo actualiza por el callback de la sesión; el panel
    // lo lee cada frame (ver show_flash_progress_bar).
    let progress = Arc::new(Mutex::new(FlashProgress::default()));
    app.samsung_state.tar_flash_progress = Some(Arc::clone(&progress));
    app.spawn_job(TAR_FLASH_JOB_LABEL, JobOutput::OdinTar, move |tx| {
        odin_flash_firmware_tar_job(&tx, device, request, dry_run, port, progress);
    });
}

/// Paso MD5 del job de flasheo (revisión profunda, ítem 7):
/// verifica cada .tar.md5 de los slots ANTES de abrir la
/// sesión Odin, en el hilo del job (nunca en UI: hashear un
/// AP de 2,5 GB congelaba la ventana minutos, sin progreso
/// ni cancelación).
///
/// - Progreso: una línea por slot al empezar ("verifying…",
///   con el tamaño) y cada 10% del hasheo, más "OK" al
///   terminarlo. Un .tar puro se salta (no trae md5).
/// - Cancelación: el callback de progreso comprueba el Stop
///   (`core::cancel::cancel_requested()`) tras cada trozo de
///   1 MiB; el error resultante contiene "cancelled by user".
/// - Un mismatch (o cualquier error de lectura) aborta el
///   job entero: el llamador NO abre la sesión, así que un
///   fichero corrupto no escribe nada en el teléfono.
///
/// Sección delimitada a propósito: otro trabajo posterior
/// (reutilización de lo inspeccionado) tocará este mismo job
/// y debe poder encontrar y mover este paso sin reescribirlo.
fn verify_tar_md5_step(
    tx: &Sender<JobEvent>,
    slots: &[(FirmwareSlot, String)],
) -> Result<(), String> {
    for (slot, path) in slots {
        if crate::core::cancel::cancel_requested() {
            return Err("md5 check cancelled by user".to_string());
        }
        let name = std::path::Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        if !name.to_lowercase().ends_with(".md5") {
            // .tar puro: no hay nada que verificar (mismo
            // criterio que verify_tar_md5).
            send_line(
                tx,
                &format!(
                    "  MD5 [{}] {name}: skipped (plain .tar, no md5 to check)",
                    slot.label()
                ),
            );
            continue;
        }
        let total = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        send_line(
            tx,
            &format!(
                "  MD5 [{}] {name}: verifying{}…",
                slot.label(),
                if total > 0 {
                    format!(" ({} to hash)", human_size(total))
                } else {
                    String::new()
                }
            ),
        );
        // Progreso cada 10% del hasheo (un AP: ~10 líneas) y
        // chequeo del Stop tras cada trozo de 1 MiB.
        let tx_progress = tx.clone();
        let label = slot.label().to_string();
        let mut last_reported_percent: u64 = 0;
        let mut progress = |hashed: u64, total: u64| -> bool {
            if total > 0 {
                let percent = hashed.saturating_mul(100) / total;
                if hashed == total || percent >= last_reported_percent + 10 {
                    last_reported_percent = percent;
                    send_line(
                        &tx_progress,
                        &format!(
                            "  MD5 [{}] {name}: {percent}% ({} / {})",
                            label,
                            human_size(hashed),
                            human_size(total)
                        ),
                    );
                }
            }
            !crate::core::cancel::cancel_requested()
        };
        match verify_tar_md5_with_progress(std::path::Path::new(path), Some(&mut progress)) {
            Ok(()) => send_line(
                tx,
                &format!("  MD5 [{}] {name}: OK", slot.label()),
            ),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Trabajo del job de flasheo de firmware (hilo de trabajo, nunca UI).
/// Valida las huellas del plan y el MD5 (si la casilla está
/// encendida) y delega el flujo en firmware_tar::run_tar_flash
/// (núcleo compartido con la consola, P1-1). No reinicia el
/// equipo: el reinicio lo decide la casilla Reboot.
fn odin_flash_firmware_tar_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    mut request: TarFlashRequest,
    dry_run: bool,
    port: Option<String>,
    progress: Arc<Mutex<FlashProgress>>,
) {
    send_line(
        tx,
        "Odin: flashing firmware .tar/.tar.md5 (BL/AP/CP/CSC/USERDATA)...",
    );
    // --- Validación del plan (revisión profunda, ítem 6) ---
    // El plan se inspeccionó en la UI; entre el clic y este
    // job el fichero pudo cambiar (misma ruta, otro
    // contenido). Se valida por (ruta, tamaño, fecha) — la
    // misma clave de la caché — y solo el slot cambiado se
    // re-inspecciona UNA sola vez, antes de abrir la sesión
    // (y antes del paso MD5 y de la comparación del PIT, que
    // usan este mismo plan). Si el fichero ya no se puede
    // leer, el job se aborta aquí, sin escribir nada en el
    // teléfono. Sin cambio no se re-inspecciona nada: el
    // mapeo, el plan mostrado y el total de sesión usan las
    // entradas que ya trae la petición.
    for (slot, file, plan) in request.plan.iter_mut() {
        let fingerprint = request
            .plan_fingerprints
            .iter()
            .find(|(fp_slot, fp_path, _, _)| *fp_slot == *slot && fp_path == file);
        let current = std::fs::metadata(file.as_str())
            .ok()
            .and_then(|meta| meta.modified().ok().map(|mtime| (meta.len(), mtime)));
        let matches = match (fingerprint, current) {
            (Some((_, _, len, mtime)), Some((cur_len, cur_mtime))) => {
                *len == cur_len && *mtime == cur_mtime
            }
            _ => false,
        };
        if matches {
            continue;
        }
        send_line(
            tx,
            &format!(
                "  [{}] {file}: file changed since inspection, re-inspecting once…",
                slot.label()
            ),
        );
        match inspect_firmware_file(*slot, std::path::Path::new(file)) {
            Ok(entries) => {
                send_line(
                    tx,
                    &format!(
                        "  [{}] re-inspected: {} entries.",
                        slot.label(),
                        entries.len()
                    ),
                );
                *plan = entries;
            }
            Err(error) => {
                send_line(
                    tx,
                    &format!("ABORTED: could not re-read {file}: {error}"),
                );
                return;
            }
        }
    }
    // --- Paso MD5 (revisión profunda, ítem 7) ---
    // Verificación puramente local, ANTES de abrir la sesión
    // Odin: un fichero corrupto (o un Stop durante el hasheo)
    // aborta aquí, sin escribir nada en el teléfono. Va antes
    // de la comparación del PIT del ítem 5 (que necesita la
    // sesión abierta) y no la mueve ni la toca.
    if request.check_md5 {
        match verify_tar_md5_step(tx, &request.slots) {
            Ok(()) => send_line(tx, "MD5 check passed for all .tar.md5 files."),
            Err(error) => {
                if error.contains("cancelled by user") {
                    send_line(
                        tx,
                        "Stopped by user: MD5 verification cancelled before opening the Odin session; nothing was written to the phone.",
                    );
                } else {
                    send_line(tx, &format!("ABORTED: MD5 check failed: {error}"));
                }
                return;
            }
        }
    }
    // El plan ya viene inspeccionado en la UI y validado por
    // huella al arrancar el job (re-inspección una sola vez si
    // el fichero cambió): se pasa tal cual, sin re-inspeccionar
    // (revisión profunda, ítem 6). Cada entrada es Ok: el
    // handler solo mete en la petición los slots cuya
    // inspección tuvo éxito.
    let plans: Vec<(FirmwareSlot, PathBuf, Result<Vec<PlannedEntry>, String>)> = request
        .plan
        .iter()
        .map(|(slot, file, entries)| (*slot, PathBuf::from(file), Ok(entries.clone())))
        .collect();
    // El resto del flujo (abrir → PIT → plan → avisos →
    // flashear → colas) es el núcleo compartido con la
    // consola (firmware_tar::run_tar_flash, P1-1): la
    // apertura lleva los reintentos de la GUI y el puerto
    // elegido; la selección, el reinicio y las confirmaciones
    // ya se decidieron en el panel y en la ventana.
    let mut ui = GuiTarFlashUi {
        tx: tx.clone(),
        selection: request.selection.clone(),
        reboot: request.reboot,
        progress,
    };
    run_tar_flash(
        TarFlashInput {
            opener: OdinOpener::new()
                .by_id(device.id)
                .with_retries(ODIN_OPEN_MAX_ATTEMPTS)
                .on_port(port.as_deref()),
            plans,
            display_selection: request.selection.clone(),
            erase: request.erase,
            repartition: request.repartition,
            md5_verified: request.check_md5,
            dry_run,
        },
        TarFlashLang::English,
        &mut ui,
    );
}

/// Interfaz de UI del flasheo tar para la GUI (ver
/// firmware_tar::TarFlashUi): el sumidero es el canal del
/// job (send_line/send_block, en inglés) y las decisiones ya
/// se tomaron en el panel y en la ventana de confirmación:
/// la selección viene de los checkboxes, la confirmación
/// final y la del cambio de tamaños del PIT ya las dio el
/// usuario en la ventana "Confirm Odin firmware flash" (el
/// job no tiene ida y vuelta con la UI para preguntar de
/// nuevo), y el reinicio lo dice la casilla Reboot.
struct GuiTarFlashUi {
    tx: Sender<JobEvent>,
    selection: FlashSelection,
    reboot: bool,
    progress: Arc<Mutex<FlashProgress>>,
}

impl TarFlashUi for GuiTarFlashUi {
    fn log(&mut self, line: &str) {
        send_line(&self.tx, line);
    }

    fn log_block(&mut self, block: &str) {
        send_block(&self.tx, block);
    }

    fn show_pit(&mut self, _pit: &PitData) {
        // La GUI no vuelca el PIT en el log del job: el panel
        // PIT lo muestra aparte.
    }

    fn confirm_pit_resize(&mut self) -> bool {
        true
    }

    fn select_partitions(
        &mut self,
        _flashable: &[FlashableEntry],
        _has_pit: bool,
        _erase: bool,
    ) -> Option<FlashSelection> {
        Some(self.selection.clone())
    }

    fn confirm_flash(&mut self) -> bool {
        true
    }

    fn setup_progress(
        &mut self,
        session: &mut OdinSession,
        total_bytes: u64,
        total_mapped: usize,
    ) {
        // Barra de progreso (solo flasheo real, no dry-run): el
        // callback actualiza el estado compartido que lee el panel
        // y escribe una línea de progreso cada 5% del total. Sin
        // esto, un super de 2,5 GB no muestra nada durante minutos
        // y parece trabado (log 2026-11-23 13:15 UTC).
        let callback = progress_callback(ProgressCallbackConfig {
            step_percent: 5,
            show_overall: true,
            log_on_partition_change: true,
            sink: {
                // Sender ya es Clone + Send: sin Arc<Mutex> de
                // por medio (Gemini, revisión del lote 3).
                let tx = self.tx.clone();
                Arc::new(move |line: &str| {
                    let _ = tx.send(JobEvent::Log(line.to_string()));
                })
            },
            progress_state: Some(Arc::clone(&self.progress)),
        });
        session.set_flash_progress(callback, total_bytes, total_mapped);
    }

    fn reboot_after_flash(&self) -> bool {
        self.reboot
    }
}

/// Download/Odin: leer el PIT y limpiar particiones con ceros, como
/// menu.rs::odin_zero_partitions. Flujo en DOS jobs con UNA
/// sesión Odin compartida (OdinSessionSlot en el estado del
/// panel): el job de escritura NO abre una sesión nueva.
///   1. "Read PIT, reboot to Download and list partitions":
///      lee el PIT (con reintentos del handshake), lo
///      respalda, reinicia al MISMO modo Download, espera a
///      que el equipo reaparezca (30 s, con soporte del
///      botón Stop), suelta la sesión vieja y reabre la
///      sesión para comprobarlo. Esa sesión reabierta se
///      GUARDA en el hueco y el job termina: el puerto queda
///      en manos de la sesión guardada, no abierto dos veces.
///      La lista de particiones llega al panel por eventos
///      JobEvent::PitPartition.
///   2. "Overwrite selected partitions with zeros": TOMA la
///      sesión guardada y llama a
///      overwrite_partitions_with_zeros_and_reboot(), que
///      flashea una imagen de ceros del tamaño del PIT en
///      cada partición elegida (0x66) y reinicia al sistema.
///      Misma sesión, mismo arranque de Download, sin
///      segundo handshake: el segundo handshake en el mismo
///      arranque no contestaba (log 2026-11-20 11:44 UTC,
///      "expected LOKE, got ''") y la escritura no llegaba
///      a ocurrir. Solo si no hay sesión guardada se abre
///      una nueva con reintentos, y se dice claro en el log.
///      ESTO NO ES UN BORRADO: no existe ningún comando Odin
///      verificado para borrar una partición arbitraria (ver
///      ZERO_OVERWRITE_NOT_AN_ERASE), y no hay backup del
///      contenido original, solo del PIT. userdata sale en la
///      lista con el checkbox deshabilitado: solo se borra
///      con su botón propio (NandErase 0x64/0x07). Con
///      dry-run se valida y se muestra el plan, sin enviar nada.
///
/// El reinicio a Download de la fase 1 corre también con
/// dry-run: es el paso del flujo en sí (como el panel de
/// respaldo del PIT, que también devuelve el equipo a
/// Download), no una escritura en flash; lo que el dry-run
/// protege es la sobrescritura con ceros.
pub fn show_odin_zero_partitions(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "Download / Odin: overwrite partitions with zeros");
    ui.label(selected_device_line(app));
    ui.colored_label(
        error_text_color(ui.visuals().dark_mode),
        "WARNING: overwriting a partition with zeros is destructive and irreversible. The original content is lost and cannot be recovered. There is no undo.",
    );
    ui.colored_label(
        error_text_color(ui.visuals().dark_mode),
        "This is NOT a real erase: no verified Odin command erases an arbitrary partition. Each selected partition is overwritten with a zero image of its PIT size (normal 0x66 flash path). Odin cannot read the original content back, so there is no backup of it — only the PIT was backed up.",
    );
    ui.label("userdata is listed but cannot be selected here: erase it only with its own button (\"Download/Odin: erase userdata\").");
    if app.dry_run {
        ui.colored_label(
            ok_text_color(ui.visuals().dark_mode),
            "DRY-RUN enabled: the zero-overwrite is only validated and planned, nothing is sent.",
        );
    }
    let busy = app.is_busy();
    // Stepper (tanda 5, lote 3): PIT leído y respaldado,
    // particiones elegidas, confirmación y escritura. La
    // sesión guardada (la reabierta tras el reinicio a
    // Download) se muestra aparte: sin ella, el job de
    // escritura abre una sesión nueva y lo dice en el log.
    let (zero_current, zero_finished) = {
        let pit_listed = !app.samsung_state.pit_partitions.is_empty();
        let has_selection = app
            .samsung_state
            .pit_partitions
            .iter()
            .zip(app.samsung_state.pit_selected.iter())
            .any(|(_, selected)| *selected);
        let confirming = app.samsung_state.confirm_zero_partitions;
        let running = app.busy.as_deref() == Some(ZERO_WRITE_JOB_LABEL);
        let finished = app
            .last_job_summary
            .as_ref()
            .is_some_and(|summary| summary.label == ZERO_WRITE_JOB_LABEL);
        stepper::zero_overwrite_stage(pit_listed, has_selection, confirming, running, finished)
    };
    stepper::show_stepper(
        ui,
        &["PIT y backup", "Seleccionar", "Confirmar y escribir"],
        zero_current,
        zero_finished,
    );
    if !app.samsung_state.pit_partitions.is_empty() {
        ui.label(if app.samsung_state.odin_zero_session.has_session() {
            "Sesión Odin guardada: la reabierta tras el reinicio a Download; la escritura la reutiliza sin handshake nuevo."
        } else {
            "Sin sesión Odin guardada: la escritura abrirá una sesión nueva."
        });
    }
    if ui
        .add_enabled(
            !busy,
            egui::Button::new("Read PIT, reboot to Download and list partitions"),
        )
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                let slot = app.samsung_state.odin_zero_session.clone();
                let port = app.selected_samsung_port();
                app.spawn_job(
                    "Odin PIT partitions",
                    JobOutput::OdinZeroPartitions,
                    move |tx| {
                        odin_zero_partitions_read_job(&tx, device, slot, port);
                    },
                );
            }
            Err(message) => app.log_line(message),
        }
    }
    // Lista de particiones con checkboxes (userdata
    // deshabilitada). Vacía hasta que el job de lectura
    // mande sus eventos JobEvent::PitPartition.
    if !app.samsung_state.pit_partitions.is_empty() {
        ui.separator();
        ui.label(format!(
            "Partitions from the PIT read ({}):",
            app.samsung_state.pit_partitions.len()
        ));
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                for index in 0..app.samsung_state.pit_partitions.len() {
                    let entry = &app.samsung_state.pit_partitions[index];
                    let label = entry.display();
                    if is_userdata_partition(entry) {
                        // userdata no se puede marcar: su
                        // checkbox iría deshabilitado y sin
                        // estado; se muestra como texto fijo.
                        ui.label(format!(
                            "[ ] {label} — userdata: use its own erase button"
                        ));
                    } else if is_critical_partition_name(&entry.name) {
                        // Crítica tampoco: a cero es brick o
                        // IMEI perdido, y Odin no puede
                        // respaldar su contenido (la API lo
                        // rechaza igual; aquí ni se ofrece).
                        ui.label(format!(
                            "[ ] {label} — critical partition: cannot be overwritten with zeros"
                        ));
                    } else {
                        ui.checkbox(&mut app.samsung_state.pit_selected[index], label);
                    }
                }
            });
    }
    let selected: Vec<PitEntry> = app
        .samsung_state
        .pit_partitions
        .iter()
        .zip(app.samsung_state.pit_selected.iter())
        .filter(|(_, selected)| **selected)
        .map(|(entry, _)| entry.clone())
        .filter(|entry| !is_userdata_partition(entry))
        .collect();
    if ui
        .add_enabled(!busy && !selected.is_empty(), egui::Button::new("Overwrite selected partitions with zeros"))
        .clicked()
    {
        match selected_device_in_mode(app, DeviceMode::DownloadMode) {
            Ok(device) => {
                app.pin_confirm_device(Some(&device));
                app.samsung_state.confirm_zero_partitions = true;
            }
            Err(message) => app.log_line(message),
        }
    }
    show_zero_partitions_confirm_window(app, ui, selected);
    show_output(ui, &app.samsung_state.partitions_output, app.is_busy());
}

/// Ventana de confirmación de la limpieza con ceros: lista
/// las particiones elegidas y avisa de que NO es un borrado
/// real, es destructivo e irreversible y no hay backup del
/// contenido original (solo del PIT). La decisión se recoge
/// en variables locales y el job se lanza fuera de la
/// ventana, para no prestar `app` dentro de su propio cierre.
fn show_zero_partitions_confirm_window(
    app: &mut GuiApp,
    ui: &mut egui::Ui,
    selected: Vec<PitEntry>,
) {
    if !app.samsung_state.confirm_zero_partitions {
        return;
    }
    let dry_run = app.dry_run;
    let device_line = app.confirm_device_label();
    let mut confirmed = false;
    let mut cancelled = false;
    // Modal (revisión profunda, ítem 4): mientras la
    // confirmación está abierta el fondo no recibe entrada,
    // así que no se puede cambiar de equipo ni de panel
    // detrás de la ventana. Esc o clic en el fondo la
    // cierran sin ejecutar nada.
    let response = egui::Modal::new(egui::Id::unique("confirm-zero-partitions")).show(
        ui.ctx(),
        |ui| {
            ui.heading("Confirm overwrite partitions with zeros");
            ui.label(device_line.as_str());
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "This would overwrite the selected partitions with zeros. The original content is lost and cannot be recovered. There is no undo.",
            );
            for entry in &selected {
                ui.label(entry.display());
            }
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                ZERO_OVERWRITE_NOT_AN_ERASE,
            );
            ui.colored_label(
                error_text_color(ui.visuals().dark_mode),
                "There is no backup of the original content: only the PIT was backed up.",
            );
            if dry_run {
                ui.label("DRY-RUN is on: confirming only validates and plans, nothing is sent.");
            }
            ui.horizontal(|ui| {
                let label = if dry_run {
                    "Overwrite with zeros (dry-run)"
                } else {
                    "Overwrite with zeros"
                };
                if ui.button(label).clicked() {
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
        app.samsung_state.confirm_zero_partitions = false;
    }
    if confirmed {
        // El equipo es el fijado al abrir la ventana: si la
        // selección cambió, se rechaza sin ejecutar nada.
        match app.resolve_pinned_device_in_mode(DeviceMode::DownloadMode) {
            Ok(device) => {
                let slot = app.samsung_state.odin_zero_session.clone();
                let port = app.selected_samsung_port();
                app.spawn_job(
                    ZERO_WRITE_JOB_LABEL,
                    JobOutput::OdinZeroPartitions,
                    move |tx| {
                        odin_zero_partitions_job(&tx, device, selected, dry_run, slot, port);
                    },
                );
            }
            Err(message) => {
                app.samsung_state.partitions_output.push(message.clone());
                app.log_line(message);
            }
        }
    }
    if closing {
        app.clear_confirm_device();
    }
}

/// Trabajo del job de lectura (hilo de trabajo, nunca UI):
/// abre la sesión con reintentos, lee el PIT y lo respalda,
/// manda la lista por eventos JobEvent::PitPartition, reinicia
/// a Download,
/// espera la reaparición (30 s, Stop-aware), suelta la
/// sesión vieja y reabre la sesión. La sesión reabierta se
/// GUARDA en el hueco para el job de escritura: no se cierra
/// aquí, es la misma que escribirá. Si el equipo no
/// reaparece o no contesta LOKE, error claro y SIN escribir
/// nada (la lista queda visible, pero la limpieza tendrá que
/// abrir una sesión nueva y lo dirá en el log).
fn odin_zero_partitions_read_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    slot: Arc<OdinSessionSlot>,
    port: Option<String>,
) {
    // Una lectura nueva invalida la sesión guardada de una
    // lectura anterior: se descarta (drop: el puerto se
    // cierra) antes de abrir otra.
    if slot.discard() {
        send_line(
            tx,
            "Discarding the Odin session kept from a previous PIT read (port closed).",
        );
    }
    send_line(
        tx,
        &format!(
            "Odin: reading PIT of {} to list partitions",
            device.display()
        ),
    );
    let mut session = match OdinOpener::new()
        .by_id(device.id)
        .with_retries(ODIN_OPEN_MAX_ATTEMPTS)
        .on_port(port.as_deref())
        .open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            send_line(tx, &format!("Could not read PIT: {error}"));
            let _ = session.end_session();
            return;
        }
    };
    // Aviso del cierre del volcado (ver
    // OdinSession::take_pit_close_warning): el PIT se acepta
    // igual, pero el fallo queda en el log.
    if let Some(warning) = session.take_pit_close_warning() {
        send_line(tx, &format!("Warning: {warning}"));
    }
    match crate::samsung::odin::save_pit_backup(&pit) {
        Ok(path) => send_line(tx, &format!("PIT backup saved: {}", path.display())),
        Err(error) => send_line(tx, &format!("PIT read, but backup failed: {error}")),
    }
    send_event(tx, JobEvent::PitPartitionsBegin);
    send_block(tx, &pit.display());
    for entry in &pit.entries {
        send_event(tx, JobEvent::PitPartition(entry.clone()));
    }
    send_line(
        tx,
        &format!("[pit-partitions-end] {} partitions", pit.entries.len()),
    );
    match session.finish_to_download() {
        Ok(()) => send_line(tx, "Device rebooted to Download Mode; waiting for it to come back..."),
        Err(error) => send_line(
            tx,
            &format!("Could not return the device to Download Mode ({error}); waiting for it to come back anyway..."),
        ),
    }
    // La sesión vieja ya terminó (0x67/0x00) y el equipo se
    // reinicia: se suelta AHORA (drop: el COM se cierra)
    // antes de esperar y reabrir, para no tener dos sesiones
    // sobre el mismo puerto a la vez. Si la espera se cancela
    // con Stop, tampoco queda nada abierto.
    drop(session);
    let Some(device) = wait_for_download_device(ODIN_REAPPEAR_TIMEOUT) else {
        send_line(
            tx,
            "The device did not come back in Download Mode within 30 s (or the wait was stopped): nothing written, try again.",
        );
        return;
    };
    send_line(
        tx,
        &format!("Device is back in Download Mode: {}", device.display()),
    );
    match OdinOpener::new()
        .by_id(device.id)
        .with_retries(ODIN_OPEN_MAX_ATTEMPTS)
        .on_port(port.as_deref())
        .open() {
        Ok(reopened) => {
            send_line(
                tx,
                &format!(
                    "Odin protocol v{} ({}) — session reopened after reboot and kept for the overwrite job: the same session will be reused, no new handshake.",
                    reopened.protocol_version,
                    reopened.transport_description()
                ),
            );
            slot.store(reopened);
        }
        Err(error) => {
            send_line(
                tx,
                &format!("The device came back, but Download/Odin could not be reopened: {error}. Nothing written."),
            );
        }
    }
}

/// Trabajo del job de limpieza con ceros (hilo de trabajo,
/// nunca UI): TOMA la sesión guardada por el job de lectura
/// y llama al núcleo con ella. Solo si no hay ninguna
/// guardada se abre una nueva con reintentos, y se dice
/// claro en el log: escribir sin sesión no es una opción.
/// En dry-run se muestra además el plan validado.
fn odin_zero_partitions_job(
    tx: &Sender<JobEvent>,
    device: UsbDevice,
    selected: Vec<PitEntry>,
    dry_run: bool,
    slot: Arc<OdinSessionSlot>,
    port: Option<String>,
) {
    let names: Vec<&str> = selected.iter().map(|entry| entry.name.as_str()).collect();
    send_line(
        tx,
        &format!(
            "Odin: overwriting partitions {} of {} with zeros (NOT a real erase)",
            names.join(", "),
            device.display()
        ),
    );
    let (session, kept) = match slot.take_or_open(|| {
        OdinOpener::new()
            .by_id(device.id)
            .with_retries(ODIN_OPEN_MAX_ATTEMPTS)
            .on_port(port.as_deref())
            .open()
    }) {
        Ok(pair) => pair,
        Err(error) => {
            send_line(tx, &format!("Could not open Download/Odin: {error}"));
            return;
        }
    };
    if kept {
        send_line(
            tx,
            "Reusing the Odin session kept by the PIT read (same Download boot, no new handshake).",
        );
    } else {
        send_line(
            tx,
            "No kept Odin session (lost or already used): opened a new one with retries.",
        );
    }
    run_zero_overwrite_with_session(tx, selected, dry_run, session);
}

/// Núcleo del job de limpieza con ceros con una sesión ya
/// adquirida (la guardada o una recién abierta): llama a
/// overwrite_partitions_with_zeros_and_reboot(), que flashea
/// ceros en cada partición elegida y reinicia al sistema. La
/// sesión se cierra SIEMPRE al salir (escritura real,
/// dry-run, error o selección vacía): quien la toma es quien
/// la cierra, y el hueco ya quedó vacío al tomarla.
/// Separado del job para poder probarlo sin USB: el job
/// necesita un UsbDevice (no fabricable en un test) y este
/// núcleo solo la sesión y la selección.
fn run_zero_overwrite_with_session(
    tx: &Sender<JobEvent>,
    selected: Vec<PitEntry>,
    dry_run: bool,
    mut session: OdinSession,
) {
    if selected.is_empty() {
        // Sin selección no hay nada que escribir, pero la
        // sesión tomada hay que cerrarla igual: si no, el
        // puerto quedaría abierto hasta la próxima lectura.
        send_line(
            tx,
            "No partition selected: nothing to overwrite; closing the kept session.",
        );
        let _ = session.end_session();
        return;
    }
    send_line(
        tx,
        &format!(
            "Odin protocol v{} ({})",
            session.protocol_version,
            session.transport_description()
        ),
    );
    session.set_dry_run(dry_run);
    if dry_run {
        send_line(tx, "DRY-RUN enabled: nothing is sent to the device.");
    }
    // El helper ya cierra la sesión y reinicia al sistema
    // tras una escritura real; en dry-run o si la escritura
    // falla la sesión sigue abierta y se cierra aquí.
    let mut session_closed = false;
    match session.overwrite_partitions_with_zeros_and_reboot(&selected) {
        Ok(outcome) => {
            if dry_run {
                send_line(tx, "Dry-run OK (nothing written):");
                send_block(tx, &session.dry_run_plan());
            } else {
                session_closed = true;
                for (name, size) in &outcome.overwritten {
                    send_line(tx, &format!("{name}: {size} zero bytes written."));
                }
                if outcome.port_reopened {
                    send_line(
                        tx,
                        "Serial port reopened before the first write (kept session).",
                    );
                }
                if outcome.reboot_sent {
                    send_line(
                        tx,
                        "Reboot sent: the phone boots to the system; the wipe only takes effect on a normal boot.",
                    );
                } else {
                    send_line(
                        tx,
                        "Could not send the reboot; the write already happened, reboot the phone by hand.",
                    );
                }
            }
        }
        Err(error) => {
            if dry_run {
                send_line(tx, "Dry-run (nothing sent):");
                send_block(tx, &session.dry_run_plan());
            }
            send_line(tx, &format!("Zero-overwrite failed: {error}"));
            send_line(tx, "The device was not rebooted.");
        }
    }
    if !session_closed {
        let _ = session.end_session();
    }
}

/// Samsung: ADB — bypass FRP por ADB y desactivar /
/// restaurar las actualizaciones del sistema.
///
/// La sección de bypass vivía dentro del panel MTP
/// (show_mtp → show_adb_bypass_section); ahora tiene su
/// propio panel junto con disable updates, que sigue siendo
/// la misma sub-sección (show_samsung_disable_updates, sin
/// duplicar su código). El escaneo en vivo de la interfaz
/// ADB (cada 2 s, con repintado programado) se mueve con la
/// sección: es la que usa `adb_devices` — estando en este
/// panel, el panel de dispositivos no corre y app.devices
/// estaría obsoleta sin él. La salida del bypass va a su
/// propio destino (JobOutput::SamsungAdb), no a la del MTP:
/// el flujo FRP por AT sigue en el panel MTP con la suya.
pub fn show_samsung_adb(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "Samsung: ADB");
    ui.label(selected_device_line(app));
    ui.label("FRP bypass over ADB and system-update control, both over ADB.");
    refresh_adb_scan(app);
    ui.ctx().request_repaint_after(Duration::from_secs(2));
    show_adb_bypass_section(app, ui);
    show_output(ui, &app.samsung_state.adb_output, app.is_busy());
    show_samsung_disable_updates(app, ui);
}

/// Samsung: quitar las actualizaciones del sistema por ADB.
///
/// Desinstala para el usuario 0 los dos paquetes de
/// actualizaciones (com.sec.android.soagent y
/// com.wssyncmldm) con `pm uninstall -k --user 0`: sin root,
/// sin borrar datos, y reversible con el botón de restaurar
/// (`pm install-existing`). El equipo tiene que estar en modo
/// ADB y autorizado.
pub fn show_samsung_disable_updates(app: &mut GuiApp, ui: &mut egui::Ui) {
        app.brand_header(ui, Brand::Samsung, "Samsung: desactivar actualizaciones del sistema");
    ui.label(selected_device_line(app));
    ui.label("Quita las actualizaciones del sistema (OTA) desinstalando para el usuario 0 los paquetes com.sec.android.soagent y com.wssyncmldm, con sus datos conservados (-k). Sin root y reversible: el botón de restaurar los vuelve a instalar.");
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Desactivar actualizaciones"))
            .clicked()
        {
            match selected_device_in_mode(app, DeviceMode::Adb) {
                Ok(device) => {
                    app.spawn_job(
                        "Samsung disable updates",
                        JobOutput::SamsungDisableUpdates,
                        move |tx| {
                            samsung_disable_updates_job(&tx, device, false);
                        },
                    );
                }
                Err(message) => app.log_line(message),
            }
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Restaurar actualizaciones"))
            .clicked()
        {
            match selected_device_in_mode(app, DeviceMode::Adb) {
                Ok(device) => {
                    app.spawn_job(
                        "Samsung restore updates",
                        JobOutput::SamsungDisableUpdates,
                        move |tx| {
                            samsung_disable_updates_job(&tx, device, true);
                        },
                    );
                }
                Err(message) => app.log_line(message),
            }
        }
    });
    show_output(ui, &app.samsung_state.disable_updates_output, app.is_busy());
}

/// Trabajo del job de quitar/restaurar actualizaciones (hilo de
/// trabajo, nunca UI): abre la shell ADB del equipo elegido y
/// corre la función compartida con la consola.
fn samsung_disable_updates_job(tx: &Sender<JobEvent>, device: UsbDevice, restore: bool) {
    let mut opened = match open_adb_shell_for(&device, tx) {
        Ok(opened) => opened,
        Err(error) => {
            send_line(tx, &format!("No se pudo conectar por ADB: {error}"));
            return;
        }
    };
    let mut log = |line: &str| send_line(tx, line);
    if restore {
        restore_system_updates(&mut opened.shell, &mut log);
    } else {
        disable_system_updates(&mut opened.shell, &mut log);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Respuesta Odin de 8 bytes (tipo + valor), como
    /// odin_response() en samsung::odin::tests.
    fn odin_response(id: u32, value: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(8);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out
    }

    /// Sesión falsa con handshake de protocolo 2 + LZ4 y el
    /// ack de cierre (0x67/0x00) que consume end_session().
    /// Tarda ~3 s por la pausa de inicio. Devuelve la sesión
    /// y el búfer de lo escrito.
    fn fake_session() -> (OdinSession, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
        let (session, written, _) =
            crate::samsung::odin::fake_transport::session_with_replies(
                vec![b"LOKE".to_vec()],
                vec![
                    odin_response(0x64, (2 << 16) | 0x8000),
                    odin_response(0x64, 0),
                    odin_response(0x67, 0),
                ],
            );
        (session, written)
    }

    /// Entrada PIT sintética: MMC (device_type 2), capacidad
    /// block_count * 512 bytes (frp del A505G: 2048 bloques
    /// = 1 MiB, dentro del límite de 256 MiB).
    fn pit_entry(name: &str, partition_id: u32, block_count: u32) -> PitEntry {
        PitEntry {
            binary_type: 0,
            device_type: 2,
            partition_id,
            attributes: 0,
            update_attributes: 0,
            block_size: 0,
            block_count,
            name: name.to_string(),
            flash_filename: String::new(),
            fota_filename: String::new(),
        }
    }

    /// Lee lo escrito por el transporte falso (copia).
    fn written_bytes(written: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> Vec<u8> {
        written
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Nº de handshakes "ODIN" en lo escrito: 1 es el inicio
    /// de la sesión falsa; más de 1 sería una segunda apertura.
    fn odin_handshakes(bytes: &[u8]) -> usize {
        bytes.windows(4).filter(|window| window == b"ODIN").count()
    }

    /// ¿Se mandó el cierre de sesión (caja 0x67/0x00)?
    fn has_close_box(bytes: &[u8]) -> bool {
        bytes.windows(8).any(|window| {
            u32::from_le_bytes(window[0..4].try_into().unwrap()) == 0x67
                && u32::from_le_bytes(window[4..8].try_into().unwrap()) == 0x00
        })
    }

    /// Vacía el receptor del canal del job en líneas.
    fn drain_lines(rx: &mpsc::Receiver<JobEvent>) -> Vec<String> {
        let mut lines = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let Some(line) = event.log_line() {
                lines.push(line);
            }
        }
        lines
    }

    #[test]
    fn autofill_marks_slots_with_files_and_unchecks_empty_ones() {
        // Carpeta con BL/AP/CP/CSC y sin USERDATA: tras
        // Autocompletar, USERDATA queda con la ruta vacía Y
        // desmarcado, y los slots con fichero quedan marcados.
        // La casilla sigue al fichero (apply_autofill pone
        // enabled = has_file): el test anterior afirmaba que
        // Autocompletar "solo desmarca, nunca marca", pero ese
        // comentario quedó obsoleto cuando apply_autofill pasó
        // a marcar por fichero (si no, con el defecto
        // desmarcado, Autocompletar dejaría los 5 slots llenos
        // pero apagados). El clic manual se respeta solo
        // mientras la ruta no cambia (ver
        // slot_checkbox_follows_path_changes_only); un
        // Autocompletar nuevo reescribe rutas y casillas.
        let dir = std::env::temp_dir()
            .join(format!("aleja-autofill-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        for name in ["BL_X.tar.md5", "AP_X.tar.md5", "CP_X.tar.md5", "CSC_X.tar.md5"] {
            std::fs::write(dir.join(name), b"").expect("temp file");
        }
        let mut state = SamsungState::default();
        apply_autofill(&mut state, &dir);
        assert_eq!(tar_slot_path(&state, FirmwareSlot::Userdata), "");
        assert!(!state.tar_slot_enabled[FirmwareSlot::Userdata.order()]);
        assert!(state.tar_slot_enabled[FirmwareSlot::Csc.order()]);
        assert!(state.tar_slot_enabled[FirmwareSlot::Bl.order()]);
        assert!(!tar_slot_path(&state, FirmwareSlot::Bl).is_empty());
        // Y el plan que se flashea incluye los 4 con fichero
        // y excluye el vacío (USERDATA).
        let paths = collect_enabled_slots(
            FirmwareSlot::ALL
                .iter()
                .map(|slot| {
                    (
                        *slot,
                        tar_slot_path(&state, *slot).trim().to_string(),
                    )
                })
                .collect::<Vec<_>>(),
            state.tar_slot_enabled,
        );
        assert_eq!(paths.len(), 4);
        assert!(!paths.iter().any(|(s, _)| *s == FirmwareSlot::Userdata));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slot_checkbox_follows_path_changes_only() {
        // La casilla sigue a la ruta: sin cambio de ruta, el
        // clic manual sobrevive (slot vacío marcado a mano, o
        // slot con fichero desmarcado a mano).
        assert!(slot_enabled_after_path_change(true, "", ""));
        assert!(!slot_enabled_after_path_change(false, "", ""));
        assert!(slot_enabled_after_path_change(
            true,
            "AP_X.tar.md5",
            "AP_X.tar.md5"
        ));
        assert!(!slot_enabled_after_path_change(
            false,
            "AP_X.tar.md5",
            "AP_X.tar.md5"
        ));
        // Aparece un fichero (Browse o tecleo): se marca.
        assert!(slot_enabled_after_path_change(false, "", "AP_X.tar.md5"));
        // Se vacía la ruta (tecleo, Clear): se desmarca.
        assert!(!slot_enabled_after_path_change(true, "AP_X.tar.md5", ""));
        // Cambia el fichero por otro: sigue marcado.
        assert!(slot_enabled_after_path_change(
            true,
            "AP_X.tar.md5",
            "AP_Y.tar.md5"
        ));
        // Solo espacios cuenta como vacía al vaciarse...
        assert!(!slot_enabled_after_path_change(true, "AP_X.tar.md5", "   "));
        // ...pero pasar de vacía a solo espacios no es cambio.
        assert!(!slot_enabled_after_path_change(false, "", "   "));
        assert!(slot_enabled_after_path_change(true, "", "   "));
    }

    #[test]
    fn zero_overwrite_dry_run_reuses_session_and_closes_it() {
        // El núcleo con la sesión guardada: dry-run OK, UN
        // solo handshake (no se abre otra sesión) y la sesión
        // se cierra al salir (caja 0x67/0x00 en lo escrito).
        let (session, written) = fake_session();
        let (tx, rx) = mpsc::channel();
        run_zero_overwrite_with_session(&tx, vec![pit_entry("frp", 24, 2048)], true, session);
        let lines = drain_lines(&rx);
        assert!(
            lines.iter().any(|line| line.contains("Dry-run OK")),
            "expected Dry-run OK, got: {lines:?}"
        );
        let bytes = written_bytes(&written);
        assert_eq!(odin_handshakes(&bytes), 1);
        assert!(has_close_box(&bytes));
    }

    #[test]
    fn zero_overwrite_empty_selection_closes_kept_session() {
        // Sin selección no hay nada que escribir, pero la
        // sesión tomada se cierra igual: el puerto no queda
        // abierto hasta la próxima lectura.
        let (session, written) = fake_session();
        let (tx, rx) = mpsc::channel();
        run_zero_overwrite_with_session(&tx, vec![], true, session);
        let lines = drain_lines(&rx);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("No partition selected")),
            "expected empty-selection note, got: {lines:?}"
        );
        assert!(has_close_box(&written_bytes(&written)));
    }

    #[test]
    fn zero_overwrite_userdata_error_closes_kept_session() {
        // La validación rechaza userdata antes de escribir
        // nada y la sesión tomada se cierra igual.
        let (session, written) = fake_session();
        let (tx, rx) = mpsc::channel();
        run_zero_overwrite_with_session(
            &tx,
            vec![pit_entry("userdata", 50, 0)],
            true,
            session,
        );
        let lines = drain_lines(&rx);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Zero-overwrite failed")),
            "expected failure note, got: {lines:?}"
        );
        assert!(has_close_box(&written_bytes(&written)));
    }
}
