// panels_devices.rs — Paneles de dispositivos, información del
// equipo y vigilancia de conexiones para la GUI egui.
//
// Espejo de menu.rs (list_usb_devices, show_device_info) y del
// modo automático de main.rs, sin bloquear la UI: todo lo que
// abre un equipo o habla un protocolo va por GuiApp::spawn_job;
// la enumeración (list_devices, sin abrir nada) es lo único que
// se hace en el hilo de UI, cada 2 s como pide el auto-refresco.
//
// Los resultados del job llegan al log de GuiApp por el canal
// y a la salida propia del panel: el truncado del registro
// global no puede desplazarla. La salida del panel ya no se
// pinta abajo del panel: se ve en la columna Salida y en el
// log de sesión en disco.

use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::core::port_wait::PortAppearance;
use crate::core::usb_monitor::{find_device_info, list_devices, DeviceMode, UsbDevice};
use crate::device_info::{
    read_adb_info, read_at_only_info, read_edl_info, read_fastboot_info, read_mtk_info,
    read_samsung_device_info, read_samsung_download_info, read_spd_info,
};
use crate::fastboot::FastbootCli;
use crate::mtk::open_mtk_brom;
use crate::qualcomm::SaharaSession;
use crate::spreadtrum::SpdSession;

use super::app::{panel_button_enabled, GuiApp, JobEvent, JobOutput};
use super::panels_adb::{open_adb_shell_for, send_block, send_line};
use super::theme::{card_frame, secondary_label, section_title};

/// Estado propio de los paneles de dispositivos (lo guarda
/// GuiApp en `devices_state`).
pub struct DevicesState {
    /// Auto-refresco de la lista cada 2 s (selector
    /// superior y vigilancia).
    pub auto_refresh: bool,
    /// Vigilancia de conexiones activa (panel de vigilancia).
    pub watching: bool,
    /// Último refresco de la lista de dispositivos.
    pub last_refresh: Option<Instant>,
    /// Última comprobación de la vigilancia.
    pub watch_last_check: Option<Instant>,
    /// True cuando la vigilancia ya tomó su lista inicial (evita
    /// anunciar como "conectado" lo que ya estaba enchufado al
    /// activarla).
    pub watch_primed: bool,
    /// Lista anterior, para comparar en la vigilancia.
    pub prev: Vec<UsbDevice>,
    /// Registro de conexiones/desconexiones de la vigilancia.
    pub watch_log: Vec<String>,
    /// Salida propia del último job de información: sus
    /// líneas, separadas del registro global (vacía = aún no
    /// se ha corrido nada).
    pub info_output: Vec<String>,
}

impl Default for DevicesState {
    fn default() -> Self {
        Self {
            auto_refresh: true,
            watching: false,
            last_refresh: None,
            watch_last_check: None,
            watch_primed: false,
            prev: Vec::new(),
            watch_log: Vec::new(),
            info_output: Vec::new(),
        }
    }
}

/// El equipo seleccionado en la lista de la app, si hay alguno.
pub(crate) fn selected_device(app: &GuiApp) -> Option<UsbDevice> {
    app.selected
        .and_then(|index| app.devices.get(index))
        .cloned()
}

/// El equipo seleccionado, exigiendo que esté en el modo dado.
/// Devuelve un mensaje de error legible si no lo está.
pub(crate) fn selected_device_in_mode(app: &GuiApp, mode: DeviceMode) -> Result<UsbDevice, String> {
    let Some(device) = selected_device(app) else {
        return Err(
            "No device selected: select the connected device in the Devices panel. Mode changes may re-enumerate it."
                .to_string(),
        );
    };
    if device.mode != mode {
        return Err(format!(
            "Selected device is in mode {} ({}), expected {}.",
            device.mode.label(),
            device.display(),
            mode.label()
        ));
    }
    Ok(device)
}

/// El equipo seleccionado, exigiendo que esté en uno de los
/// modos dados. Devuelve un mensaje de error legible si no lo
/// está.
pub(crate) fn selected_device_in_modes(
    app: &GuiApp,
    modes: &[DeviceMode],
) -> Result<UsbDevice, String> {
    let Some(device) = selected_device(app) else {
        return Err(
            "No device selected: select the connected device in the Devices panel. Mode changes may re-enumerate it."
                .to_string(),
        );
    };
    if !modes.contains(&device.mode) {
        let wanted: Vec<&str> = modes.iter().map(|mode| mode.label()).collect();
        return Err(format!(
            "Selected device is in mode {} ({}), expected one of {}.",
            device.mode.label(),
            device.display(),
            wanted.join(", ")
        ));
    }
    Ok(device)
}

/// Una línea con el equipo seleccionado (o su ausencia), para la
/// cabecera de cada panel.
pub(crate) fn selected_device_line(app: &GuiApp) -> String {
    match selected_device(app) {
        Some(device) => format!("Device: {}", device.display()),
        None => "Device: none selected.".to_string(),
    }
}

/// Clase de una línea del registro, según su contenido. Las
/// reglas de clasificación NO cambian (ver el test): el color
/// y la etiqueta se derivan de la misma clase, para que no
/// puedan divergir.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OutputLineClass {
    /// Fallo: "failed", "could not", "no se pudo", y "error"
    /// (solo "error" tiene la salvedad de las formas en cero
    /// o negadas).
    Error,
    /// Aviso: "warning" (salvo cero/negadas), "atención:",
    /// "atencion:", "advertencia:", "stopped by user".
    Warning,
    /// Éxito explícito: "flash ok", "erase ok",
    /// "bypass ok", "check ok".
    Ok,
    /// Omitido: "skipped", "omitido", "omitted".
    Skipped,
    /// Sin clase: color de texto por defecto, sin etiqueta.
    Plain,
}

/// Clase de una línea del registro según su contenido. El fallo
/// manda sobre el éxito: "Flash OK, but the reboot order
/// failed" es roja, no verde. Las formas negadas o en cero NO
/// colorean ("MD5 check: not ok" no es verde; "Check
/// completed: 0 errors" no es roja; "0 warnings" no es
/// amarilla) — DeepSeek, revisión del diseño.
pub(crate) fn output_line_class(line: &str) -> OutputLineClass {
    let lower = line.to_lowercase();
    let has_error = lower.contains("error")
        && !lower.contains("0 error")
        && !lower.contains("no error")
        && !lower.contains("error: 0")
        && !lower.contains("errors: 0")
        && !lower.contains("error count: 0");
    // "failed" tiene las mismas formas en cero/negadas que
    // "error" ("0 failed" sale en los resúmenes de tests);
    // "could not" y "no se pudo" SON la negación y no tienen
    // forma en cero realista: quedan siempre como error.
    let has_failed = lower.contains("failed")
        && !lower.contains("0 failed")
        && !lower.contains("no failed")
        && !lower.contains("failed: 0")
        && !lower.contains("failures: 0")
        && !lower.contains("failed count: 0");
    if has_error || has_failed || lower.contains("could not") || lower.contains("no se pudo") {
        OutputLineClass::Error
    } else if (lower.contains("warning")
        && !lower.contains("0 warning")
        && !lower.contains("no warning")
        && !lower.contains("warning: 0")
        && !lower.contains("warnings: 0"))
        || lower.contains("atención:")
        || lower.contains("atencion:")
        || lower.contains("advertencia:")
        || lower.contains("stopped by user")
    {
        OutputLineClass::Warning
    } else if lower.contains("flash ok")
        || lower.contains("erase ok")
        || lower.contains("bypass ok")
        || lower.contains("check ok")
    {
        OutputLineClass::Ok
    } else if lower.contains("skipped") || lower.contains("omitido") || lower.contains("omitted") {
        OutputLineClass::Skipped
    } else {
        OutputLineClass::Plain
    }
}

/// Tarjeta con título (marco de tarjeta del tema +
/// título en negrita + contenido): el patrón visual común
/// de la Portada (tanda 5, lote 1). Usa el marco de tarjeta
/// y los estilos del tema existente; no reinventa nada.
pub(crate) fn card<R>(
    ui: &mut egui::Ui,
    title: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    card_frame(ui)
        .show(ui, |ui| {
            ui.label(egui::RichText::new(title).strong());
            ui.separator();
            content(ui)
        })
        .inner
}

/// Refresca app.devices con la enumeración actual, manteniendo la
/// selección en el mismo equipo si sigue conectado. La selección
/// NO se sigue por DeviceId (cambia al re-enumerar): se sigue
/// por identidad (ver reselect_index en usb_monitor.rs), así que
/// un equipo que cambia de modo al reiniciar (ADB -> Download:
/// pierde la serie y cambia el PID) sigue seleccionado. La usan
/// el selector superior, la columna 2 de Portada,
/// la vigilancia y el refresco global de la app (GuiApp::logic):
/// la lista vive en toda la app, no solo donde se mira.
pub(crate) fn refresh_devices(app: &mut GuiApp) {
    refresh_devices_with(app, list_devices());
}

/// Como refresh_devices, pero con la lista ya enumerada (la
/// vigilancia enumera una vez por tick para comparar y
/// refrescar con la misma lista).
pub(crate) fn refresh_devices_with(app: &mut GuiApp, devices: Vec<UsbDevice>) {
    // La selección se sigue primero por el equipo que sigue
    // en la lista y, si ya no está (reinicio a Download: el
    // equipo desaparece unos segundos), por la memoria de
    // selección, que recuerda su identidad hasta 60 s y lo
    // reselecciona al reaparecer (log 2026-11-20 12:19 UTC:
    // 11× "No device selected" tras el reinicio). Si el
    // equipo reaparece, la memoria se refresca con su
    // identidad actual (p. ej. con serie de nuevo).
    let previous = app
        .selected
        .and_then(|index| app.devices.get(index))
        .map(|device| device.identity());
    app.devices = devices;
    let current: Vec<crate::core::usb_monitor::DeviceIdentity> =
        app.devices.iter().map(|device| device.identity()).collect();
    app.selected = crate::core::usb_monitor::reselect_index(previous.as_ref(), &current)
        .or_else(|| app.selection_memory.reselect(&current));
    // Si no hay selección y hay un solo equipo, elegirlo
    // automáticamente: con un único teléfono conectado no hay
    // nada que decidir, y así no hay que ir al panel de
    // dispositivos para poder usar los demás paneles (el
    // usuario lo pedía: la selección no era automática).
    if app.selected.is_none() && app.devices.len() == 1 {
        app.selected = Some(0);
    }
    if let Some(index) = app.selected {
        if let Some(device) = app.devices.get(index) {
            app.selection_memory.remember(device.identity());
        }
    }
}

/// Lee la información del equipo en un job (hilo de trabajo, no
/// UI): abre el equipo con el lector de su modo, como
/// menu.rs::show_device_info, y manda el resultado al log.
/// Solo lectura: no escribe nada en el equipo.
pub(crate) fn read_device_info_job(device: &UsbDevice, tx: &Sender<JobEvent>) {
    match device.mode {
        DeviceMode::Adb => {
            match open_adb_shell_for(device, tx) {
                Ok(mut opened) => match read_adb_info(&mut opened.shell) {
                    Ok(info) => send_block(tx, &info.display()),
                    Err(error) => {
                        send_line(tx, &format!("No se pudo leer la información: {error}"))
                    }
                },
                Err(error) => send_line(tx, &format!("No se pudo conectar por ADB: {error}")),
            }
            // Samsung compuesto AT+MTP+ADB (como menu.rs): la
            // info por ADB no trae el IMEI ni la revisión de
            // firmware, que solo salen del módem AT. Se añade
            // esa lectura tras la de ADB, exista o falle esta;
            // si el complemento falla, aviso y la info ADB
            // (si la hubo) queda intacta.
            if device.vendor_id == 0x04e8 && device.has_mtp_interface() {
                send_line(tx, "--- Información Samsung por módem/MTP ---");
                match read_samsung_device_info(device) {
                    Ok(info) => send_block(tx, &info.display()),
                    Err(error) => send_line(
                        tx,
                        &format!("No se pudo leer la información por módem/MTP: {error}"),
                    ),
                }
            }
        }
        DeviceMode::Fastboot => match FastbootCli::connect(
            device.serial_number.as_deref().unwrap_or_default(),
        ) {
            Ok(mut connection) => match read_fastboot_info(&mut connection) {
                Ok(info) => send_block(tx, &info.display()),
                Err(error) => {
                    send_line(tx, &format!("No se pudo leer la información: {error}"))
                }
            },
            Err(error) => {
                send_line(tx, &format!("No se pudo conectar por Fastboot: {error}"))
            }
        },
        DeviceMode::Mtp => {
            // Como menu.rs: Samsung en MTP, módem AT primero
            // y fusión con MTP; si el MTP no abre, la info AT
            // sale igual con aviso.
            match read_samsung_device_info(device) {
                Ok(info) => send_block(tx, &info.display()),
                Err(error) => {
                    send_line(tx, &format!("No se pudo leer la información: {error}"));
                    // Rescate WPD: el MTP por USB falla sin
                    // WinUSB; WPD usa el driver de Windows.
                    // Solo corre si AT+MTP ya fallaron.
                    if let Some(mtp_info) =
                        crate::samsung::wpd::read_wpd_info_for_usb_device(
                            device.vendor_id,
                            device.product_id,
                            device.serial_number.as_deref(),
                        )
                    {
                        send_line(tx, "--- Información por WPD (MTP sin WinUSB) ---");
                        send_block(tx, &mtp_info.display());
                    }
                }
            }
        }
        DeviceMode::DownloadMode => {
            // Como menu.rs: Samsung en Download, módem AT primero
            // y Odin de enriquecimiento si abre; si el Odin no
            // abre (ni por el COM serie ni por USB bulk), la info
            // AT sale igual con aviso. El Dump PIT y el flasheo
            // siguen aparte (Odin prefiere el COM serie).
            match read_samsung_download_info(device) {
                Ok(info) => send_block(tx, &info.display()),
                Err(error) => {
                    send_line(tx, &format!("No se pudo leer la información: {error}"))
                }
            }
        }
        DeviceMode::Edl => match SaharaSession::open_by_id(device.id) {
            Ok(mut session) => match read_edl_info(&mut session) {
                Ok(info) => send_block(tx, &info.display()),
                Err(error) => {
                    send_line(tx, &format!("No se pudo leer la información: {error}"))
                }
            },
            Err(error) => send_line(tx, &format!("No se pudo abrir EDL: {error}")),
        },
        DeviceMode::Spreadtrum => {
            let Some(info) = find_device_info(device.id) else {
                send_line(tx, "El dispositivo se desconectó.");
                return;
            };
            match SpdSession::connect(&info) {
                Ok(session) => match read_spd_info(&session) {
                    Ok(info) => send_block(tx, &info.display()),
                    Err(error) => {
                        send_line(tx, &format!("No se pudo leer la información: {error}"))
                    }
                },
                Err(error) => {
                    send_line(tx, &format!("No se pudo conectar a Spreadtrum: {error}"))
                }
            }
        }
        DeviceMode::Preloader | DeviceMode::Brom => {
            match open_mtk_brom(PortAppearance::Usb(device.clone())) {
                Ok(mut session) => {
                    if let Err(error) = session.handshake() {
                        send_line(tx, &format!("Handshake BROM falló: {error}"));
                    } else {
                        match read_mtk_info(&mut session) {
                            Ok(info) => send_block(tx, &info.display()),
                            Err(error) => send_line(
                                tx,
                                &format!("No se pudo leer la información: {error}"),
                            ),
                        }
                    }
                }
                Err(error) => send_line(tx, &format!("No se pudo abrir BROM: {error}")),
            }
        }
        DeviceMode::Serial | DeviceMode::Unknown => match read_at_only_info() {
            // Sin lector propio: un Samsung que solo expone el
            // módem aparece como Serial, y sin interfaces legibles
            // como Unknown. Se intenta la lectura por AT.
            Ok(info) => send_block(tx, &info.display()),
            Err(error) => send_line(
                tx,
                &format!(
                    "El modo {} no tiene lector de información directo. Tampoco se pudo leer por el módem AT ({}); revisa que el equipo exponga el puerto módem Samsung y que ningún programa lo tenga abierto.",
                    device.mode.label(),
                    error
                ),
            ),
        },
        _ => send_line(
            tx,
            &format!(
                "El modo {} no tiene lector de información.",
                device.mode.label()
            ),
        ),
    }
}

/// Lanza el job REAL de lectura de información (el mismo
/// del panel Info) para el equipo dado. Lo comparten el
/// panel Info y la Portada: el boceto de Gemini traía un
/// stub que solo mandaba una línea; aquí va el job de
/// verdad, con sus lectores por modo.
pub(crate) fn launch_read_info(app: &mut GuiApp, device: UsbDevice) {
    app.spawn_job("Device info", JobOutput::Info, move |tx| {
        read_device_info_job(&device, &tx);
        // JobEvent::Done lo manda el guarda de spawn_job al salir
        // del hilo (también si el trabajo entra en pánico).
    });
}

/// Panel de información del equipo: usa los mismos lectores
/// read_*_info que menu.rs, en solo lectura, según el modo del
/// dispositivo seleccionado. Sin selección, pide elegir uno.
pub fn show_info(app: &mut GuiApp, ui: &mut egui::Ui) {
    section_title(ui, "Información del equipo");
    secondary_label(ui, &selected_device_line(app));
    let Some(device) = selected_device(app) else {
        return;
    };
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "Leer información").clicked() {
        launch_read_info(app, device);
    }
    if app.is_busy() {
        ui.label("Leyendo…");
    }
}

/// Panel de vigilancia de conexiones: auto-refresco de la lista
/// cada 2 s y registro de conexiones/desconexiones, comparando la
/// lista anterior con la nueva. Los cambios van al log de la app
/// y al registro del panel.
pub fn show_watch(app: &mut GuiApp, ui: &mut egui::Ui) {
    section_title(ui, "Vigilar conexiones");
    ui.horizontal(|ui| {
        ui.checkbox(&mut app.devices_state.watching, "Vigilar");
        if ui.button("Limpiar registro").clicked() {
            app.devices_state.watch_log.clear();
        }
        ui.label(format!("{} dispositivos", app.devices.len()));
    });
    if !app.devices_state.watching {
        // Al apagar la vigilancia se olvida la lista inicial, para
        // que al volver a encenderla no anuncie lo que ya estaba.
        app.devices_state.watch_primed = false;
        secondary_label(
            ui,
            "Activa la vigilancia para registrar conexiones y desconexiones.",
        );
    } else {
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        let due = match app.devices_state.watch_last_check {
            None => true,
            Some(last) => last.elapsed() >= Duration::from_secs(2),
        };
        if due {
            let current = list_devices();
            if !app.devices_state.watch_primed {
                // Primera comprobación: toma la lista como base, sin
                // anunciar nada (lo que ya estaba no es un cambio).
                app.devices_state.prev = current.clone();
                app.devices_state.watch_primed = true;
            } else {
                let prev = std::mem::take(&mut app.devices_state.prev);
                let mut events: Vec<String> = Vec::new();
                for device in &current {
                    if !prev.iter().any(|old| old.id == device.id) {
                        events.push(format!("[+] conectado {}", device.display()));
                    }
                }
                for device in &prev {
                    if !current.iter().any(|new| new.id == device.id) {
                        events.push(format!("[-] desconectado {}", device.display()));
                    }
                }
                app.devices_state.prev = current.clone();
                for event in events {
                    app.log_line(event.clone());
                    app.devices_state.watch_log.push(event);
                }
                // El registro no crece sin límite.
                let len = app.devices_state.watch_log.len();
                if len > 500 {
                    app.devices_state.watch_log.drain(..len - 500);
                }
            }
            // La lista viva es la misma que en el panel de
            // dispositivos; la selección sigue al mismo equipo
            // (por identidad, no por DeviceId: ver
            // refresh_devices). Se reutiliza la lista ya
            // enumerada para este tick, sin enumerar dos veces.
            refresh_devices_with(app, current);
            app.devices_state.watch_last_check = Some(Instant::now());
        }
    }
    ui.separator();
    if app.devices_state.watch_log.is_empty() {
        secondary_label(ui, "Sin eventos todavía.");
        return;
    }
    egui::ScrollArea::vertical()
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for event in &app.devices_state.watch_log {
                ui.monospace(event);
            }
        });
}
