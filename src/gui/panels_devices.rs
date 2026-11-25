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
// y a la salida propia del panel (ver show_output): el
// truncado del registro global no puede desplazarla.

use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::core::device_info::{
    read_adb_info, read_at_only_info, read_edl_info, read_fastboot_info, read_mtk_info,
    read_samsung_device_info, read_samsung_download_info, read_spd_info,
};
use crate::core::usb_monitor::{find_device_info, list_devices, DeviceMode, UsbDevice};
use crate::fastboot::FastbootCli;
use crate::core::port_wait::PortAppearance;
use crate::mtk::open_mtk_brom;
use crate::qualcomm::SaharaSession;
use crate::spreadtrum::SpdSession;

use super::app::{GuiApp, JobOutput};
use super::panels_adb::{open_adb_shell_for, send_block, send_line};

/// Estado propio de los paneles de dispositivos (lo guarda
/// GuiApp en `devices_state`).
pub struct DevicesState {
    /// Auto-refresco de la lista cada 2 s (panel de dispositivos
    /// y vigilancia).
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
    /// Éxito explícito: "flash ok", "dry-run ok", "erase ok",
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
    if has_error
        || has_failed
        || lower.contains("could not")
        || lower.contains("no se pudo")
    {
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
        || lower.contains("dry-run ok")
        || lower.contains("erase ok")
        || lower.contains("bypass ok")
        || lower.contains("check ok")
    {
        OutputLineClass::Ok
    } else if lower.contains("skipped") || lower.contains("omitido") || lower.contains("omitted")
    {
        OutputLineClass::Skipped
    } else {
        OutputLineClass::Plain
    }
}

/// Color de una línea del registro según su contenido (None =
/// color de texto por defecto): los colores del tema oscuro,
/// los que ya se probaban.
pub(crate) fn output_line_color(line: &str) -> Option<egui::Color32> {
    match output_line_class(line) {
        OutputLineClass::Error => Some(egui::Color32::LIGHT_RED),
        OutputLineClass::Warning => Some(egui::Color32::YELLOW),
        OutputLineClass::Ok => Some(egui::Color32::LIGHT_GREEN),
        OutputLineClass::Skipped => Some(egui::Color32::GRAY),
        OutputLineClass::Plain => None,
    }
}

/// Color de una línea según su clase y el tema. En tema claro
/// los colores claros (LIGHT_RED, LIGHT_GREEN, YELLOW) apenas
/// se leen sobre fondo blanco, así que se usan variantes
/// oscuras con contraste suficiente (error ~10:1, ok ~7.4:1,
/// aviso ~5.8:1, omitido ~6.3:1 sobre blanco; sobre el gris 248
/// del panel claro: 9.4:1, 7.0:1, 5.5:1, 5.9:1). En tema oscuro
/// se mantienen los colores originales.
pub(crate) fn output_line_color_for_theme(
    line: &str,
    dark_mode: bool,
) -> Option<egui::Color32> {
    if dark_mode {
        return output_line_color(line);
    }
    match output_line_class(line) {
        OutputLineClass::Error => Some(egui::Color32::DARK_RED),
        OutputLineClass::Warning => {
            // Amarillo oscuro (no hay DARK_YELLOW en ecolor):
            // legible sobre blanco, distinto del rojo y el verde.
            Some(egui::Color32::from_rgb(128, 96, 0))
        }
        OutputLineClass::Ok => Some(egui::Color32::DARK_GREEN),
        OutputLineClass::Skipped => Some(egui::Color32::DARK_GRAY),
        OutputLineClass::Plain => None,
    }
}

/// Etiqueta de texto de la clase de una línea ([error] /
/// [warning] / [ok]): el significado no depende solo del
/// color. Las líneas sin clase y las omitidas no llevan
/// etiqueta.
pub(crate) fn output_line_tag(line: &str) -> Option<&'static str> {
    match output_line_class(line) {
        OutputLineClass::Error => Some("[error]"),
        OutputLineClass::Warning => Some("[warning]"),
        OutputLineClass::Ok => Some("[ok]"),
        OutputLineClass::Skipped | OutputLineClass::Plain => None,
    }
}

/// Texto que se muestra para una línea: con su etiqueta de
/// clase al inicio, salvo que la línea ya la traiga (para no
/// duplicarla: "[error] disk full" no se convierte en
/// "[error] [error] disk full").
pub(crate) fn output_line_display(line: &str) -> String {
    // La comprobación se hace sobre la línea sin sangría y
    // contra las tres etiquetas: una línea como
    // "  [error] disk full" o "[warning] reboot failed" ya
    // trae etiqueta y no se le antepone otra (DeepSeek,
    // revisión del seguimiento). La línea original se
    // conserva tal cual, con su sangría.
    let trimmed = line.trim_start().to_lowercase();
    let already_tagged = ["[error]", "[warning]", "[ok]"]
        .iter()
        .any(|tag| trimmed.starts_with(*tag));
    match output_line_tag(line) {
        Some(tag) if !already_tagged => format!("{tag} {line}"),
        _ => line.to_string(),
    }
}

/// Tope de líneas visibles del registro en la GUI (solo
/// visual: el log de sesión en disco no se toca y el botón
/// "Copy log" copia el log completo).
pub(crate) const OUTPUT_MAX_VISIBLE_LINES: usize = 500;

/// Líneas visibles de un registro: (ocultas, visibles). Se
/// conservan las últimas OUTPUT_MAX_VISIBLE_LINES.
pub(crate) fn visible_output_lines(output: &[String]) -> (usize, &[String]) {
    if output.len() > OUTPUT_MAX_VISIBLE_LINES {
        let hidden = output.len() - OUTPUT_MAX_VISIBLE_LINES;
        (hidden, &output[hidden..])
    } else {
        (0, output)
    }
}

/// Tarjeta con título (marco de grupo + título en negrita
/// + contenido): el patrón visual común de la Portada
/// (tanda 5, lote 1). Usa el marco de grupo y los estilos
/// del tema existente; no reinventa nada.
pub(crate) fn card<R>(
    ui: &mut egui::Ui,
    title: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::group(ui.style())
        .show(ui, |ui| {
            ui.label(egui::RichText::new(title).strong());
            ui.separator();
            content(ui)
        })
        .inner
}

pub(crate) fn show_output(ui: &mut egui::Ui, output: &[String], running: bool) {
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Output:");
        // Copia el log COMPLETO al portapapeles (también las
        // líneas ocultas por el tope visual), en crudo: sin
        // las etiquetas [error]/[warning]/[ok] que se ven en
        // pantalla. egui 0.37 no tiene
        // `ui.output_mut(|o| o.copied_text = ...)`; la API es
        // `Context::copy_text`.
        if !output.is_empty() && ui.button("Copy log").clicked() {
            ui.ctx().copy_text(output.join("\n"));
        }
    });
    if output.is_empty() {
        if running {
            ui.label("En ejecución…");
        } else {
            ui.label("Aún no se ha ejecutado ningún trabajo.");
        }
        return;
    }
    // Una etiqueta por línea (no un TextEdit único): cada
    // línea lleva su color según su contenido (éxito, fallo,
    // aviso, omitido) y su etiqueta de clase, y el área sigue
    // al final mientras el trabajo escribe. El tope visual
    // (500 líneas) evita que miles de etiquetas hagan lenta
    // la UI; las líneas ocultas se indican arriba.
    let (hidden, visible) = visible_output_lines(output);
    let dark_mode = ui.visuals().dark_mode;
    // El aviso de líneas ocultas va FUERA del área de scroll:
    // con stick_to_bottom y 500 líneas quedaba desplazado fuera
    // de la vista justo cuando más importa (DeepSeek, revisión
    // del seguimiento).
    if hidden > 0 {
        ui.label(format!(
            "... {hidden} earlier lines hidden (showing the last {OUTPUT_MAX_VISIBLE_LINES})"
        ));
    }
    egui::ScrollArea::vertical()
        .max_height(220.0)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for line in visible {
                match output_line_color_for_theme(line, dark_mode) {
                    Some(color) => {
                        ui.colored_label(color, output_line_display(line));
                    }
                    None => {
                        ui.label(output_line_display(line));
                    }
                }
            }
        });
}

/// Refresca app.devices con la enumeración actual, manteniendo la
/// selección en el mismo equipo si sigue conectado. La selección
/// NO se sigue por DeviceId (cambia al re-enumerar): se sigue
/// por identidad (ver reselect_index en usb_monitor.rs), así que
/// un equipo que cambia de modo al reiniciar (ADB -> Download:
/// pierde la serie y cambia el PID) sigue seleccionado. La usa
/// el panel de dispositivos, la vigilancia y el refresco global
/// de la app (GuiApp::logic): la lista vive en toda la app, no
/// solo en el panel donde se mira.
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

/// Panel de dispositivos: lista en vivo con refresco manual y
/// auto-refresco cada 2 s; filas seleccionables (VID/PID, modo,
/// serie). El seleccionado queda en app.selected y lo usan los
/// demás paneles.
pub fn show_devices(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Dispositivos USB");
    // Auto-refresco: solo enumeración (sin abrir ningún equipo),
    // cada 2 s, con repintado programado para la siguiente vuelta.
    if app.devices_state.auto_refresh {
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        let due = match app.devices_state.last_refresh {
            None => true,
            Some(last) => last.elapsed() >= Duration::from_secs(2),
        };
        if due {
            refresh_devices(app);
            app.devices_state.last_refresh = Some(Instant::now());
        }
    }
    ui.horizontal(|ui| {
        if ui.button("Refrescar").clicked() {
            refresh_devices(app);
            app.devices_state.last_refresh = Some(Instant::now());
        }
        ui.checkbox(&mut app.devices_state.auto_refresh, "Auto-refresco (2 s)");
        ui.label(format!("{} dispositivos", app.devices.len()));
    });
    ui.separator();
    if app.devices.is_empty() {
        ui.label("No hay dispositivos conectados.");
        return;
    }
    // Las filas se preparan antes, para poder cambiar
    // app.selected dentro del bucle sin pelear con el préstamo.
    let rows: Vec<String> = app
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
    egui::ScrollArea::vertical().show(ui, |ui| {
        for (index, row) in rows.iter().enumerate() {
            let selected = app.selected == Some(index);
            if ui.selectable_label(selected, row).clicked() {
                app.selected = Some(index);
                // El clic es la selección explícita: se
                // recuerda para sobrevivir al hueco del
                // reinicio a Download.
                if let Some(device) = app.devices.get(index) {
                    app.selection_memory.remember(device.identity());
                }
            }
        }
    });
    ui.label("Selecciona un dispositivo para usarlo en los demás paneles.");
}

/// Lee la información del equipo en un job (hilo de trabajo, no
/// UI): abre el equipo con el lector de su modo, como
/// menu.rs::show_device_info, y manda el resultado al log.
/// Solo lectura: no escribe nada en el equipo.
pub(crate) fn read_device_info_job(device: &UsbDevice, tx: &Sender<String>) {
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
        // JOB_DONE lo manda el guarda de spawn_job al salir
        // del hilo (también si el trabajo entra en pánico).
    });
}

/// Panel de información del equipo: usa los mismos lectores
/// read_*_info que menu.rs, en solo lectura, según el modo del
/// dispositivo seleccionado. Sin selección, pide elegir uno.
pub fn show_info(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Información del equipo");
    ui.label(selected_device_line(app));
    let Some(device) = selected_device(app) else {
        show_output(ui, &app.devices_state.info_output, app.is_busy());
        return;
    };
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Leer información"))
        .clicked()
    {
        launch_read_info(app, device);
    }
    if app.is_busy() {
        ui.label("Leyendo…");
    }
    show_output(ui, &app.devices_state.info_output, app.is_busy());
}

/// Panel de vigilancia de conexiones: auto-refresco de la lista
/// cada 2 s y registro de conexiones/desconexiones, comparando la
/// lista anterior con la nueva. Los cambios van al log de la app
/// y al registro del panel.
pub fn show_watch(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Vigilar conexiones");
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
        ui.label("Activa la vigilancia para registrar conexiones y desconexiones.");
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
        ui.label("Sin eventos todavía.");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_line_color_failure_beats_success() {
        // "Flash OK, but the reboot order failed" es roja: el
        // fallo manda sobre el éxito.
        assert_eq!(
            output_line_color(
                "Flash OK, but the reboot order failed: USB error: A device attached to the system is not functioning. (os error 31)"
            ),
            Some(egui::Color32::LIGHT_RED)
        );
        assert_eq!(
            output_line_color("Flash OK. Reboot order sent to the phone."),
            Some(egui::Color32::LIGHT_GREEN)
        );
        assert_eq!(
            output_line_color("Erase OK (device erase sector size: 11814912)"),
            Some(egui::Color32::LIGHT_GREEN)
        );
        assert_eq!(
            output_line_color("[frp-at] bypass OK: manual FRP bypass delivered"),
            Some(egui::Color32::LIGHT_GREEN)
        );
        assert_eq!(
            output_line_color(
                "  WARNING: flashing USERDATA (factory image) erases all user data."
            ),
            Some(egui::Color32::YELLOW)
        );
        assert_eq!(
            output_line_color("Stopped by user: the flash was interrupted."),
            Some(egui::Color32::YELLOW)
        );
        assert_eq!(
            output_line_color("skipped 7 entrie(s)."),
            Some(egui::Color32::GRAY)
        );
        assert_eq!(
            output_line_color("  progress: SUPER: 1.5 GB / 2.5 GB (63%)"),
            None
        );
        assert_eq!(
            output_line_color("[BL] boot.img.lz4: no partition 'boot.img' in the PIT"),
            None
        );
        assert_eq!(
            output_line_color("Could not read BL: file not found"),
            Some(egui::Color32::LIGHT_RED)
        );
        // Formas negadas o en cero: no colorean (DeepSeek).
        assert_eq!(output_line_color("MD5 check: not ok"), None);
        assert_eq!(output_line_color("Check completed: 0 errors"), None);
        assert_eq!(output_line_color("no errors"), None);
        assert_eq!(output_line_color("0 warnings"), None);
        assert_eq!(
            output_line_color("test result: ok. 562 passed; 0 failed"),
            None
        );
        assert_eq!(output_line_color("failed: 0"), None);
        assert_eq!(
            output_line_color("3 failed"),
            Some(egui::Color32::LIGHT_RED)
        );
        assert_eq!(
            output_line_color("failed to open COM6"),
            Some(egui::Color32::LIGHT_RED)
        );
        assert_eq!(output_line_color(""), None);
        // El caso no importa: la comparación es en minúsculas.
        assert_eq!(
            output_line_color("FLASH OK"),
            Some(egui::Color32::LIGHT_GREEN)
        );
        // "not skipped" sale gris: aceptado (raro, no merece
        // un caso especial).
        assert_eq!(
            output_line_color("not skipped"),
            Some(egui::Color32::GRAY)
        );
    }

    #[test]
    fn output_line_tag_and_display() {
        assert_eq!(
            output_line_tag("Flash OK, but the reboot order failed"),
            Some("[error]")
        );
        assert_eq!(
            output_line_tag("  WARNING: flashing USERDATA erases all user data."),
            Some("[warning]")
        );
        assert_eq!(
            output_line_tag("Flash OK. Reboot order sent."),
            Some("[ok]")
        );
        assert_eq!(output_line_tag("skipped 7 entrie(s)."), None);
        assert_eq!(
            output_line_tag("  progress: SUPER: 1.5 GB / 2.5 GB (63%)"),
            None
        );
        assert_eq!(output_line_display("Flash OK."), "[ok] Flash OK.");
        assert_eq!(
            output_line_display("[error] disk full"),
            "[error] disk full"
        );
        // Con sangría o con otra etiqueta ya presente, no se
        // duplica (DeepSeek, revisión del seguimiento).
        assert_eq!(
            output_line_display("  [error] disk full"),
            "  [error] disk full"
        );
        assert_eq!(
            output_line_display("[ERROR] disk full"),
            "[ERROR] disk full"
        );
        assert_eq!(
            output_line_display("[warning] reboot failed"),
            "[warning] reboot failed"
        );
        assert_eq!(output_line_display("plain line"), "plain line");
    }

    /// Luminancia relativa WCAG (sRGB) de un color.
    fn relative_luminance(color: egui::Color32) -> f64 {
        fn linear(value: u8) -> f64 {
            let c = value as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }

    /// Ratio de contraste WCAG entre dos colores (>= 4.5:1 es AA
    /// para texto normal).
    fn contrast_ratio(a: egui::Color32, b: egui::Color32) -> f64 {
        let (lighter, darker) = {
            let la = relative_luminance(a);
            let lb = relative_luminance(b);
            if la >= lb {
                (la, lb)
            } else {
                (lb, la)
            }
        };
        (lighter + 0.05) / (darker + 0.05)
    }

    #[test]
    fn output_line_color_light_theme_has_contrast() {
        // En tema claro los colores son variantes oscuras,
        // distintas de las del tema oscuro; el contraste se
        // verifica con el ratio WCAG real (>= 4.5:1, AA) sobre
        // blanco y sobre el gris 248 del panel claro de egui
        // 0.37, no solo con "más oscuro" (DeepSeek, revisión
        // del seguimiento).
        let cases = [
            (
                "Flash OK, but the reboot order failed",
                egui::Color32::DARK_RED,
            ),
            ("  WARNING: careful", egui::Color32::from_rgb(128, 96, 0)),
            ("Flash OK.", egui::Color32::DARK_GREEN),
            ("skipped 7 entrie(s).", egui::Color32::DARK_GRAY),
        ];
        for (line, light) in cases {
            let dark = output_line_color_for_theme(line, true).unwrap();
            let light_got = output_line_color_for_theme(line, false).unwrap();
            assert_eq!(light_got, light);
            assert_ne!(light_got, dark);
            for background in [egui::Color32::WHITE, egui::Color32::from_gray(248)] {
                let ratio = contrast_ratio(light_got, background);
                assert!(
                    ratio >= 4.5,
                    "{line}: contraste {ratio:.2}:1 insuficiente sobre {background:?}"
                );
            }
        }
        assert_eq!(
            output_line_color_for_theme("  progress: x", true),
            None
        );
        assert_eq!(
            output_line_color_for_theme("  progress: x", false),
            None
        );
        // output_line_color sigue siendo el tema oscuro (compat).
        assert_eq!(
            output_line_color("Flash OK."),
            Some(egui::Color32::LIGHT_GREEN)
        );
    }

    #[test]
    fn visible_output_lines_caps_at_500() {
        let lines: Vec<String> = (0..600).map(|i| format!("line {i}")).collect();
        let (hidden, visible) = visible_output_lines(&lines);
        assert_eq!(hidden, 100);
        assert_eq!(visible.len(), 500);
        assert_eq!(visible[0].as_str(), "line 100");
        assert_eq!(visible[499].as_str(), "line 599");
        // El caso límite: 501 líneas oculta exactamente 1.
        let lines: Vec<String> = (0..501).map(|i| format!("line {i}")).collect();
        let (hidden, visible) = visible_output_lines(&lines);
        assert_eq!(hidden, 1);
        assert_eq!(visible.len(), 500);
        assert_eq!(visible[0].as_str(), "line 1");
        assert_eq!(visible[499].as_str(), "line 500");
        let lines: Vec<String> = (0..500).map(|i| format!("line {i}")).collect();
        let (hidden, visible) = visible_output_lines(&lines);
        assert_eq!(hidden, 0);
        assert_eq!(visible.len(), 500);
        let lines: Vec<String> = vec!["a".to_string(), "b".to_string()];
        let (hidden, visible) = visible_output_lines(&lines);
        assert_eq!(hidden, 0);
        assert_eq!(visible.len(), 2);
        let empty: Vec<String> = Vec::new();
        let (hidden, visible) = visible_output_lines(&empty);
        assert_eq!(hidden, 0);
        assert_eq!(visible.len(), 0);
    }
}
