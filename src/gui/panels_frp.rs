// Paneles FRP de la GUI (egui): Samsung por AT y TalkBack/Chrome
// (Android 14/15).
//
// Espejo de main.rs::probe_samsung_frp y menu.rs::frp14_guide:
// llaman a las MISMAS APIs (samsung::frp::FrpAtSession,
// run_manual_frp_bypass; samsung::frp::frp14::{Frp14Guide,
// talkback_chrome_steps, probe_android_version,
// run_frp14_adb_bypass, verify_setup_flags, Frp14AttemptLog}),
// pero todo el trabajo que bloquea (serie, USB, ADB) va por
// GuiApp::spawn_job, nunca en el hilo de UI.
//
// Los jobs mandan eventos estructurados al log (JobEvent):
// el estado que depende del resultado de un job viaja tipado
// en el evento (FrpAtPhase) y GuiApp lo aplica al vaciar el
// canal (apply_frp_at_phase), antes de cualquier truncado,
// para que la fase no se pueda perder. La línea de texto
// legible ("[frp-at] waiting for ADB: ...") sigue saliendo
// igual en el registro. Los resultados completos se muestran
// en la salida propia del panel. JobEvent::Done lo manda solo
// spawn_job al salir del hilo (DoneGuard en app.rs): los jobs
// no lo mandan.
//
// El flujo FRP por AT es UNO SOLO, sin fases: el botón
// "Enable ADB (MTP) (Test Mode)" abre una ventana emergente
// que indica activar el test mode marcando *#0*# en el
// teléfono; al pulsar Continuar, un solo job abre el puerto
// módem, sondea (el sondeo NO es puerta: en el A505G contesta
// ERROR aunque el exploit funcione, y SamFw ni lo comprueba —
// si dice ERROR se avisa y se sigue), lee la info por AT y
// manda la secuencia que activa ADB en modo rápido (hasta 10
// rondas, parando al aparecer el ADB). La sesión vive solo
// dentro de ese job: al terminar — éxito o fallo — se suelta y
// el puerto se cierra; el bypass va por ADB, no por el módem.
// Un reintento vuelve a pulsar el botón, no reusa nada.
//
// Visibilidad ADB: la lista de la app (app.devices) se
// refresca cada 2 s desde GuiApp::logic y en la vigilancia, así
// que estando en este panel estaría obsoleta — este panel
// escanea en vivo cada 2 s con find_devices_with_adb_interface
// (frp/mod.rs) y refresca app.devices con la misma enumeración.
// Y la detección es POR INTERFAZ, no por mode: un Samsung
// compuesto en AT+MTP+ADB se clasifica como MTP y el filtro
// mode==Adb no lo ve (ver frp/mod.rs, "Visibilidad ADB"). El
// botón de bypass usa ese escaneo; la conexión y los comandos
// se ejecutan mediante adb.exe.

use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::{list_devices, DeviceMode, UsbDevice};
use crate::device_info::read_at_info;
use crate::samsung::frp::frp14::{
    probe_android_version, run_frp14_adb_bypass, verify_setup_flags, Frp14AttemptLog, Frp14Guide,
    Frp14StepStatus, FRP14_NOTES,
};
use crate::samsung::frp::{
    filter_devices_with_adb_interface, find_devices_with_adb_interface, run_manual_frp_bypass,
    AtStatus, EnableAdbReport, FrpAtSession, MAX_ENABLE_ADB_ROUNDS,
};

use super::panels_adb::{open_adb_shell_for, send_block, send_event, send_line};
use super::panels_devices::selected_device;
use super::theme::{error_text_color, warning_text_color};
use crate::gui::app::{
    panel_button_enabled, row_button, row_button_enabled, GuiApp, JobEvent, JobOutput,
};

/// Estado propio de los paneles FRP. Vive en GuiApp::frp_state.
#[derive(Default)]
pub struct FrpState {
    /// Guía TalkBack -> Chrome con el estado de cada paso.
    pub guide: Frp14Guide,
    /// Intentos FRP 14/15 de hoy (máximo 3 por equipo y día).
    pub attempts: Frp14AttemptLog,
    /// Ventana emergente del test mode abierta (el botón
    /// "Enable ADB (MTP) (Test Mode)" la abre; Continuar
    /// lanza el job y la cierra, Cancelar solo la cierra).
    pub test_mode_popup: bool,
    /// El bypass por ADB se entregó (fase
    /// FrpAtPhase::BypassOk): el panel muestra la confirmación
    /// y el paso manual siguiente (factory reset).
    pub bypass_done: bool,
    /// True mientras el job espera a que aparezca la interfaz
    /// ADB: el panel muestra entonces el aviso visible
    /// (revisar la pantalla del teléfono, tocar Permitir en
    /// el diálogo de depuración USB; si no aparece,
    /// desconectar y volver a conectar el cable). Lo pone y
    /// lo quita el job con las fases FrpAtPhase::WaitingForAdb
    /// / FrpAtPhase::AdbFound (y FrpAtPhase::SessionLost /
    /// FrpAtPhase::BypassOk al terminar el flujo).
    pub at_waiting_for_adb: bool,
    /// Último escaneo en vivo de la interfaz ADB en este panel.
    pub adb_last_scan: Option<Instant>,
    /// Equipos con interfaz ADB del último escaneo en vivo
    /// (detección por interfaz, no por `mode`: ver la cabecera).
    pub adb_devices: Vec<UsbDevice>,
    /// Salida propia del último job FRP 14/15.
    pub frp14_output: Vec<String>,
}

/// Textos de log de las fases FRP por AT (P1-4): el job
/// manda la fase como evento estructurado y GuiApp renderiza
/// esta misma línea en el registro, así que el log no cambia.
/// Ver FrpAtPhase::log_line.
const FRP_AT_ADB_ENABLED: &str = "[frp-at] ADB enabled: enable-ADB sequence sent";
/// El bypass por settings NO se verifica aquí (los comandos
/// solo saltan el Setup Wizard en este arranque): la línea lo
/// dice a propósito, para no declarar un éxito que no se
/// comprobó. Caso real: SM-G532M, log 2026-12-08 19:37 UTC —
/// entró a Ajustes y al reiniciar volvió la pantalla de
/// configuración; se resolvió con Z3X con el modelo exacto.
const FRP_AT_BYPASS_OK: &str = "[frp-at] bypass NOT verified: settings commands sent; it only counts if the setup screen does NOT come back after the reboot (known on SM-G532M)";
/// El flujo terminó sin bypass (sin ADB, parado por el usuario
/// o sesión perdida): el panel quita el aviso de espera; el
/// reintento es volver a pulsar "Enable ADB (MTP) (Test
/// Mode)", no hay fase a la que volver.
const FRP_AT_SESSION_LOST: &str = "[frp-at] flow ended: run Enable ADB again to retry";
/// El job entró en la espera del ADB (modo rápido): el panel
/// muestra el aviso visible de revisar la pantalla del
/// teléfono. Sufijo: la instrucción legible.
const FRP_AT_WAITING_FOR_ADB: &str = "[frp-at] waiting for ADB: ";
/// La interfaz ADB apareció en el bus: se quita el aviso de
/// espera. Sufijo: el equipo encontrado y su clasificación.
const FRP_AT_ADB_FOUND: &str = "[frp-at] ADB found: ";
/// Instrucción legible que acompaña a la espera del ADB (la
/// que el panel muestra en el aviso visible).
const FRP_AT_WAITING_INSTRUCTION: &str = "check the phone screen and tap Allow on the USB debugging dialog. If it does not appear, unplug the cable and plug it back in.";

/// Tope de rondas del modo rápido: `MAX_ENABLE_ADB_ROUNDS`
/// de frp/mod.rs (única fuente; SamFw manda la secuencia ~18
/// veces seguidas en su "rapid mode"). El duplicado local se
/// eliminó al unificarlo (2026-11-19): el usuario bajó el tope
/// de 15 a 10 en 76eb53f9 y la GUI lo sigue desde el núcleo.
/// Queda visible en el registro ("Ronda X/10").
/// Espera por ronda del modo rápido, comprobando cada 250 ms si
/// ya apareció la interfaz ADB (ver wait_for_adb_interface).
const RAPID_ROUND_WAIT: Duration = Duration::from_secs(2);

/// Contador de rondas del modo rápido: 1-based, con tope en
/// MAX_ENABLE_ADB_ROUNDS. Puro (sin E/S), para poder probarlo.
#[derive(Debug, Default, Clone, Copy)]
struct RapidRounds {
    done: u8,
}

impl RapidRounds {
    fn new() -> Self {
        Self::default()
    }

    /// La siguiente ronda si queda alguna, o None al llegar al
    /// tope.
    fn next_round(&mut self) -> Option<u8> {
        if self.done >= MAX_ENABLE_ADB_ROUNDS {
            None
        } else {
            self.done += 1;
            Some(self.done)
        }
    }

    /// Rondas hechas hasta ahora.
    fn done(&self) -> u8 {
        self.done
    }
}

/// Resultado de una ronda del modo rápido (ver rapid_round).
enum RapidRoundOutcome {
    /// La secuencia se mandó (o se reintentó tras reabrir el
    /// puerto): seguir con la espera de esta ronda.
    Sent,
    /// La interfaz ADB ya está en el bus: pasar a la conexión
    /// con este equipo, sin esperar más rondas.
    AdbFound(UsbDevice),
}

/// Vuelve el flujo FRP por AT a su estado inicial (el usuario
/// abandona el flujo o quiere empezar de nuevo): sin sesión
/// que cerrar — la sesión vive solo dentro del job —, solo se
/// limpian los flags del panel.
pub(crate) fn reset_frp_at(app: &mut GuiApp) {
    app.frp_state.test_mode_popup = false;
    app.frp_state.bypass_done = false;
    app.frp_state.at_waiting_for_adb = false;
}

/// El equipo seleccionado, exigiendo que esté en modo ADB.
/// Devuelve un mensaje de error legible si no lo está.
fn selected_adb_device(app: &GuiApp) -> Result<UsbDevice, String> {
    let Some(device) = selected_device(app) else {
        return Err("No device selected: pick one in the device list first.".to_string());
    };
    if device.mode != DeviceMode::Adb {
        return Err(format!(
            "Selected device is in mode {} ({}), expected ADB.",
            device.mode.label(),
            device.display()
        ));
    }
    Ok(device)
}

/// FRP Samsung por AT, en UN SOLO flujo (sin fases): el
/// botón "Enable ADB (MTP) (Test Mode)" abre una ventana
/// emergente que indica activar el test mode marcando *#0*#
/// en el teléfono; el botón de confirmación inicia un solo job
/// que abre el puerto módem, sondea (el sondeo no confirma por
/// sí solo el modo), lee la info por AT y manda la secuencia
/// que activa ADB en modo
/// rápido: repite la secuencia hasta MAX_ENABLE_ADB_ROUNDS rondas
/// (10) o hasta que aparece la interfaz ADB, informando
/// "Ronda X/10" en el registro; cada ronda espera unos 2 s
/// comprobando si aparece el ADB. Mientras espera, el panel
/// muestra el aviso visible de revisar la pantalla del
/// teléfono y tocar Permitir en el diálogo de depuración USB
/// (si no aparece, desconectar y volver a conectar el cable).
/// Si una ronda falla por transporte (el puerto desaparece
/// durante la re-enumeración al activarse el ADB), se
/// comprueba primero si ya hay interfaz ADB y, si no la hay,
/// se reabre el puerto y se vuelve a sondear UNA vez por
/// ronda, sin abortar el flujo. Al terminar — éxito o fallo —
/// la sesión se SUELTA y el puerto se cierra; el bypass va por
/// ADB, no por el módem. Después corre el bypass por
/// settings. Cada paso muestra su informe en el panel y el
/// log. No escribe flash: solo comandos AT y de settings.
///
/// Además, el panel tiene su propia sección de bypass por ADB
/// (show_adb_bypass_section): un botón explícito que corre el
/// bypass sobre el equipo ADB detectado en vivo, sin pasar por
/// el flujo AT. Sirve cuando el ADB ya está activo (por ejemplo
/// tras un flujo anterior) y el usuario no quiere repetir el
/// flujo AT entero.
///
/// Ventana emergente del test mode: indica activar el test
/// mode marcando *#0*# en el marcador de emergencia del
/// teléfono y, al pulsar Continuar, lanza el job FRP (abrir
/// el módem, sondear, leer info por AT, modo rápido hasta
/// que aparezca el ADB y bypass por ADB). Cancelar solo la
/// cierra, sin tocar nada.
pub(crate) fn show_test_mode_popup(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.frp_state.test_mode_popup {
        return;
    }
    let mut open = true;
    let mut start = false;
    // `open` lo toma prestado `.open(&mut open)`: dentro del
    // closure no se puede tocar, así que Cancelar usa su
    // propio flag y se aplica fuera.
    let mut cancelled = false;
    egui::Window::new("Enable ADB (MTP) (Test Mode)")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                "On the phone, open the emergency dialer and type *#0*# to open the test mode.",
            );
            ui.label("Keep *#0*# active on the phone, then confirm below: the tool opens the modem port, sends the enable-ADB sequence (rapid mode, up to 10 rounds) and runs the FRP bypass over ADB when it appears.");
            ui.label(            "The phone must already expose its modem/AT port (modem mode).");
            ui.horizontal(|ui| {
                if row_button(ui, "I opened *#0*# — Continue").clicked() {
                    start = true;
                }
                if row_button(ui, "Cancel").clicked() {
                    cancelled = true;
                }
            });
        });
    if !open || cancelled {
        app.frp_state.test_mode_popup = false;
    }
    if start {
        app.frp_state.test_mode_popup = false;
        app.frp_state.bypass_done = false;
        let port = app.selected_samsung_port();
        app.spawn_job(
            "FRP: Enable ADB (MTP) (Test Mode)",
            JobOutput::Mtp,
            move |tx| {
                frp_at_enable_adb_job(&tx, port);
            },
        );
    }
}

/// Escaneo en vivo (cada 2 s) de los equipos con interfaz ADB y
/// refresco de la lista de la app con la misma enumeración: la
/// lista solo se refresca en el panel de dispositivos y en la
/// vigilancia, así que sin esto, estando en el panel FRP, la
/// app no vería ni el ADB recién activado ni ningún otro
/// dispositivo nuevo. La selección se conserva por DeviceId,
/// como en panels_devices::refresh_devices.
pub(crate) fn refresh_adb_scan(app: &mut GuiApp) {
    let due = match app.frp_state.adb_last_scan {
        None => true,
        Some(last) => last.elapsed() >= Duration::from_secs(2),
    };
    if !due {
        return;
    }
    let selected_id = app
        .selected
        .and_then(|index| app.devices.get(index))
        .map(|device| device.id);
    let devices = list_devices();
    app.frp_state.adb_devices = filter_devices_with_adb_interface(devices.clone());
    app.devices = devices;
    app.selected = selected_id.and_then(|id| app.devices.iter().position(|device| device.id == id));
    app.frp_state.adb_last_scan = Some(Instant::now());
}

/// Sección del bypass por ADB, independiente del flujo
/// AT: un botón explícito que corre el bypass sobre el equipo
/// ADB detectado en vivo. La detección es por interfaz
/// (frp/mod.rs), no por `mode`: un Samsung compuesto se
/// clasifica como MTP y el filtro mode==Adb no lo vería.
///
/// Sin interfaz ADB a la vista, el botón sale deshabilitado y el
/// panel indica que el teléfono aún no expuso ADB.
pub(crate) fn show_adb_bypass_section(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.separator();
    ui.heading("FRP bypass over ADB");
    ui.label("Runs the settings bypass on a device that already exposes ADB using the bundled or installed adb.exe.");
    let adb_devices = app.frp_state.adb_devices.clone();
    if adb_devices.is_empty() {
        ui.colored_label(
            warning_text_color(ui.visuals().dark_mode),
            "No ADB device detected by this app (live scan, refreshed every 2 s).",
        );
        ui.label("If the phone already exposes ADB, verify its USB interface and serial; the job uses the embedded or installed adb.exe.");
        panel_button_enabled(ui, false, "FRP (ADB)");
        return;
    }
    for device in &adb_devices {
        if device.mode == DeviceMode::Adb {
            ui.label(format!("ADB device: {}", device.display()));
        } else {
            // Interfaz ADB presente pero `mode` distinto: el
            // interfaz presente aunque el modo principal sea otro.
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                format!(
                    "ADB interface found on {} but the app classifies it as {} (not ADB): the bypass attempt below will report why it cannot be opened.",
                    device.display(),
                    device.mode.label()
                ),
            );
        }
    }
    let busy = app.is_busy();
    if panel_button_enabled(ui, !busy, "FRP (ADB)").clicked() {
        if let Some(device) = adb_devices.into_iter().next() {
            app.spawn_job("FRP (ADB)", JobOutput::SamsungAdb, move |tx| {
                frp_at_adb_bypass_job(&tx, device);
            });
        }
    }
}

/// Fase del flujo FRP por AT (P1-4): el job la manda como
/// evento estructurado (`JobEvent::FrpAtPhase`) y la UI
/// actualiza el estado del panel desde ella, sin parsear el
/// texto del log. `log_line()` da la línea que el evento deja
/// en el registro: la misma que mandaba el job antes.
#[derive(Clone, Debug)]
pub(crate) enum FrpAtPhase {
    /// El job entró en la espera del ADB (modo rápido): el
    /// panel muestra el aviso visible de revisar la pantalla
    /// del teléfono.
    WaitingForAdb,
    /// La interfaz ADB apareció en el bus: se quita el aviso
    /// de espera.
    AdbFound {
        /// Equipo encontrado (`UsbDevice::display()`).
        device: String,
        /// Clasificación del equipo (`DeviceMode::label()`).
        classification: String,
    },
    /// La secuencia enable-ADB se mandó: se quita el aviso.
    AdbEnabled,
    /// El bypass por ADB se entregó: el panel muestra
    /// la confirmación y el paso manual siguiente.
    BypassOk,
    /// El flujo terminó sin bypass (sin ADB, parado por el
    /// usuario o sesión perdida): se quita el aviso de
    /// espera; el reintento es volver a pulsar el botón.
    SessionLost,
}

impl FrpAtPhase {
    /// Línea de log del evento: la misma que el job mandaba
    /// antes como centinela de texto.
    pub(crate) fn log_line(&self) -> String {
        match self {
            FrpAtPhase::WaitingForAdb => {
                format!("{FRP_AT_WAITING_FOR_ADB}{FRP_AT_WAITING_INSTRUCTION}")
            }
            FrpAtPhase::AdbFound {
                device,
                classification,
            } => format!("{FRP_AT_ADB_FOUND}{device} (classified as {classification})"),
            FrpAtPhase::AdbEnabled => FRP_AT_ADB_ENABLED.to_string(),
            FrpAtPhase::BypassOk => FRP_AT_BYPASS_OK.to_string(),
            FrpAtPhase::SessionLost => FRP_AT_SESSION_LOST.to_string(),
        }
    }
}

/// Aplica una fase FRP por AT al estado del panel. La llama
/// GuiApp al recibir el evento por el canal, antes de
/// cualquier truncado: la fase no se puede perder por recorte
/// del registro ni de la salida del panel, y no hace falta
/// reescanear el log en cada frame.
pub(crate) fn apply_frp_at_phase(state: &mut FrpState, phase: &FrpAtPhase) {
    match phase {
        FrpAtPhase::WaitingForAdb => {
            // El job entró en la espera del ADB: el aviso
            // visible del panel se enciende hasta que el ADB
            // aparezca o el flujo termine.
            state.at_waiting_for_adb = true;
        }
        FrpAtPhase::AdbFound { .. } | FrpAtPhase::AdbEnabled | FrpAtPhase::SessionLost => {
            // El flujo terminó sin bypass: se quita el aviso
            // de espera; el reintento es volver a pulsar el
            // botón.
            state.at_waiting_for_adb = false;
        }
        FrpAtPhase::BypassOk => {
            state.bypass_done = true;
            state.at_waiting_for_adb = false;
        }
    }
}

/// Trabajo del job FRP (hilo de trabajo, nunca UI): abre el
/// puerto módem, sondea el modo de test, lee la información
/// del equipo por AT y manda la secuencia que activa ADB en
/// modo rápido, hasta que aparece el ADB o se agota el tope
/// de rondas; después corre el bypass manual por settings.
/// Espejo de main.rs::probe_samsung_frp (allí el usuario
/// entra *#0*# y pulsa Enter en la consola; aquí la ventana
/// emergente del panel hace ese papel antes de lanzar el
/// job). La sesión vive solo dentro de este job: al salir se
/// suelta y el puerto se cierra, en todos los caminos.
///
/// El sondeo no confirma por sí solo el modo: se informa el
/// resultado, pero el usuario debe confirmar manualmente *#0*#
/// antes de continuar. Solo un fallo de transporte aborta.
///
/// Modo rápido: la secuencia se repite hasta MAX_ENABLE_ADB_ROUNDS
/// rondas (10) o hasta que aparece la interfaz ADB, como el
/// "rapid mode" de SamFw, que la manda ~18 veces seguidas sin
/// comprobar el modo de prueba. Cada ronda informa "Ronda X/10"
/// en el registro y espera unos 2 s comprobando si aparece el
/// ADB (wait_for_adb_interface); un comando AT con ERROR en una
/// ronda no aborta el flujo: lo que decide es si aparece el
/// ADB. Al final se informa cuántas rondas se hicieron.
///
/// Tolerancia al puerto: si una ronda falla por transporte (el
/// puerto COM desaparece durante la re-enumeración al activarse
/// el ADB), se comprueba primero si ya hay interfaz ADB y, si
/// no la hay, se reabre el puerto y se vuelve a sondear UNA vez
/// por ronda (ver rapid_round), sin abortar el flujo. Los
/// reintentos de reapertura también tienen tope: una reapertura
/// por ronda, y 10 rondas como máximo.
///
/// Mientras dura la espera del ADB, el panel muestra el aviso
/// visible de revisar la pantalla del teléfono (fase
/// FrpAtPhase::WaitingForAdb); se quita cuando el ADB aparece
/// o el flujo termina.
fn frp_at_enable_adb_job(tx: &Sender<JobEvent>, port: Option<String>) {
    send_line(
        tx,
        "FRP AT: the device must already expose its modem/AT port (modem mode)",
    );
    if let Some(name) = &port {
        send_line(tx, &format!("modem port chosen in the top bar: {name}"));
    }
    let opened = match &port {
        Some(name) => FrpAtSession::open_named(name),
        None => FrpAtSession::open(),
    };
    let mut session = match opened {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("FRP AT failed: {error}"));
            return;
        }
    };
    let port_name = session.port_name().to_string();
    send_line(tx, &format!("modem port: {port_name}"));
    // El sondeo se registra pero NO es puerta: si contesta
    // ERROR se avisa y se sigue (el sondeo no es fiable en
    // todos los Samsung; SamFw ni lo comprueba). Solo un fallo
    // de transporte aborta el flujo.
    match session.probe_test_mode() {
        Ok(result) => {
            send_line(tx, &result.display());
            if result.status != AtStatus::Success {
                send_line(
                    tx,
                    "test mode not confirmed by the probe; the probe is inconclusive on some Samsung devices. Continue only if you manually confirmed *#0*# on the phone.",
                );
            }
        }
        Err(error) => {
            send_line(tx, &format!("test mode probe failed: {error}"));
            return;
        }
    }
    if let Err(error) = session.confirm_test_mode_by_user() {
        send_line(tx, &format!("test mode confirmation failed: {error}"));
        return;
    }
    // Información del equipo por AT antes del bypass: fabricante,
    // modelo, revisión e IMEI si el módem los da. No es fatal.
    match read_at_info(&mut session) {
        Ok(info) => {
            send_line(tx, "device info:");
            send_block(tx, &info.display());
        }
        Err(error) => send_line(tx, &format!("device info failed: {error}")),
    }
    let mut session = Some(session);
    send_event(tx, JobEvent::FrpAtPhase(FrpAtPhase::WaitingForAdb));
    let mut rounds = RapidRounds::new();
    let mut adb_device = None;
    let mut stopped = false;
    while let Some(round) = rounds.next_round() {
        if crate::core::cancel::cancel_requested() {
            stopped = true;
            break;
        }
        send_line(
            tx,
            &format!("rapid mode: round {round}/{MAX_ENABLE_ADB_ROUNDS} — sending the enable-ADB sequence"),
        );
        match rapid_round(tx, &mut session, &port_name, round) {
            RapidRoundOutcome::AdbFound(device) => {
                adb_device = Some(device);
                break;
            }
            RapidRoundOutcome::Sent => {}
        }
        // Espera de la ronda: el ADB puede aparecer a mitad
        // (la re-enumeración al activarse) y no hay que esperar
        // el plazo entero. La espera es POR INTERFAZ (ff:42:01),
        // no por `mode`: un Samsung compuesto se clasifica como
        // MTP y el filtro mode==Adb no lo vería aunque el ADB
        // esté activo.
        if let Some(device) = wait_for_adb_interface(RAPID_ROUND_WAIT) {
            adb_device = Some(device);
            break;
        }
        if crate::core::cancel::cancel_requested() {
            stopped = true;
            break;
        }
    }
    // A partir de aquí la sesión YA NO se usa en ningún camino:
    // el flujo terminó y el puerto se cierra al soltarla; el
    // bypass va por ADB, no por el módem.
    drop(session.take());
    if stopped {
        send_line(tx, "stopped by user");
        send_event(tx, JobEvent::FrpAtPhase(FrpAtPhase::SessionLost));
        return;
    }
    send_line(
        tx,
        &format!(
            "rapid mode finished: {} of {} rounds used",
            rounds.done(),
            MAX_ENABLE_ADB_ROUNDS
        ),
    );
    let Some(device) = adb_device else {
        // Caso (a): no hay interfaz ADB en el bus — el teléfono
        // no expuso el ADB. Revisar *#0*# y las respuestas AT
        // de arriba. Se detecta la interfaz antes de consultar
        // `adb.exe`, que usa la serie reportada por el dispositivo.
        send_line(
            tx,
            "no ADB device appeared: no ADB interface (ff:42:01) was seen on the bus — the phone did not expose ADB. Check *#0*# was entered and the AT replies above.",
        );
        send_event(tx, JobEvent::FrpAtPhase(FrpAtPhase::SessionLost));
        return;
    };
    send_event(
        tx,
        JobEvent::FrpAtPhase(FrpAtPhase::AdbFound {
            device: device.display(),
            classification: device.mode.label().to_string(),
        }),
    );
    send_event(tx, JobEvent::FrpAtPhase(FrpAtPhase::AdbEnabled));
    let Ok(mut opened) = open_adb_shell_for(&device, tx) else {
        // open_adb_shell_for ya registró el error y el reintento CLI.
        send_event(tx, JobEvent::FrpAtPhase(FrpAtPhase::SessionLost));
        return;
    };
    match run_manual_frp_bypass(&mut opened.shell) {
        Ok(report) => {
            send_block(tx, &report.display());
            send_event(tx, JobEvent::FrpAtPhase(FrpAtPhase::BypassOk));
        }
        Err(error) => {
            send_line(tx, &format!("manual FRP bypass failed: {error}"));
            send_event(tx, JobEvent::FrpAtPhase(FrpAtPhase::SessionLost));
        }
    }
}

/// Una ronda del modo rápido: manda la secuencia enable-ADB en
/// la sesión viva y, si el transporte falla, tolera la
/// desaparición transitoria del puerto (re-enumeración al
/// activarse el ADB): primero comprueba si el ADB ya apareció
/// y, si no, reabre el puerto y vuelve a sondear UNA vez en
/// esta ronda (reopen_round), mandando la secuencia en la sesión
/// nueva. El informe de cada ronda queda en el registro; un
/// comando con ERROR no aborta la ronda: lo que decide es si
/// aparece el ADB. Si no hay sesión viva (la ronda anterior la
/// perdió), la ronda es solo el intento de reapertura.
fn rapid_round(
    tx: &Sender<JobEvent>,
    session: &mut Option<FrpAtSession>,
    port_name: &str,
    round: u8,
) -> RapidRoundOutcome {
    let Some(mut current) = session.take() else {
        // Sin sesión viva: reabrir UNA vez en esta ronda.
        return reopen_round(tx, session, port_name, round);
    };
    match current.enable_adb() {
        Ok(report) => {
            send_line(tx, &format!("round {round}: enable-ADB report:"));
            send_block(tx, &report.display());
            if !report.all_succeeded() {
                let failed = report.failed().len();
                let unconfirmed = report.unconfirmed().len();
                send_line(
                    tx,
                    &format!("round {round}: AT responses: {failed} failed, {unconfirmed} unconfirmed — ADB may not be enabled yet, continuing with the next round"),
                );
            }
            *session = Some(current);
            RapidRoundOutcome::Sent
        }
        Err(error) => {
            send_line(tx, &format!("round {round}: enable ADB failed: {error}"));
            // El puerto pudo desaparecer porque el ADB se activó
            // y el teléfono re-enumeró: antes de dar nada por
            // perdido, mirar si la interfaz ADB ya está en el bus.
            if let Some(device) = find_devices_with_adb_interface().into_iter().next() {
                // La sesión vieja se suelta aquí (puerto
                // cerrado): el bypass va por ADB, no por el módem.
                drop(current);
                return RapidRoundOutcome::AdbFound(device);
            }
            // Sin ADB a la vista: reabrir el puerto UNA vez en
            // esta ronda y mandar la secuencia en la sesión nueva.
            drop(current);
            reopen_round(tx, session, port_name, round)
        }
    }
}

/// Intento de reapertura de UNA ronda: reabre el puerto por
/// nombre, vuelve a sondear y manda enable_adb() sobre la sesión
/// nueva (ver reopen_probe_enable). Si algo falla, la sesión
/// queda vacía y la ronda siguiente lo vuelve a intentar — una
/// reapertura por ronda, con el tope de rondas del modo rápido.
fn reopen_round(
    tx: &Sender<JobEvent>,
    session: &mut Option<FrpAtSession>,
    port_name: &str,
    round: u8,
) -> RapidRoundOutcome {
    match reopen_probe_enable(tx, port_name) {
        Some((report, new_session)) => {
            send_line(
                tx,
                &format!("round {round}: enable-ADB report (reopened port):"),
            );
            send_block(tx, &report.display());
            if !report.all_succeeded() {
                let failed = report.failed().len();
                let unconfirmed = report.unconfirmed().len();
                send_line(
                    tx,
                    &format!("round {round}: AT responses on reopened port: {failed} failed, {unconfirmed} unconfirmed — ADB may not be enabled yet, continuing with the next round"),
                );
            }
            *session = Some(new_session);
        }
        None => {
            send_line(
                tx,
                &format!("round {round}: could not reopen the modem port — continuing with the next round"),
            );
        }
    }
    RapidRoundOutcome::Sent
}

/// Espera hasta `wait` a que aparezca un equipo con interfaz
/// ADB, comprobando cada 250 ms: el ADB puede aparecer a mitad
/// de la espera (la re-enumeración al activarse) y no hay que
/// esperar el plazo entero. None si el plazo se agota sin ADB.
fn wait_for_adb_interface(wait: Duration) -> Option<UsbDevice> {
    let deadline = Instant::now() + wait;
    loop {
        if crate::core::cancel::cancel_requested() {
            return None;
        }
        if let Some(device) = find_devices_with_adb_interface().into_iter().next() {
            return Some(device);
        }
        if Instant::now() >= deadline {
            return None;
        }
        // Espera corta que se corta con Stop (el llamador
        // distingue "parado" de "no apareció" por el token).
        if crate::core::cancel::sleep_or_cancel(Duration::from_millis(250)) {
            return None;
        }
    }
}

/// Reapertura del puerto en una ronda del modo rápido: reabre el
/// puerto por nombre (con respaldo sin comprobar: el nombre ya
/// se validó como módem Samsung al abrirlo el job), vuelve a sondear
/// y manda enable_adb() sobre la sesión nueva — la guarda de
/// enable_adb() exige el sondeo previo por sesión, así que la
/// sesión nueva necesita su propio sondeo. Devuelve None (tras
/// registrar el motivo) si algo falla: la ronda siguiente lo
/// vuelve a intentar, una reapertura por ronda.
///
/// El sondeo tampoco es puerta aquí: si el nuevo sondeo contesta
/// ERROR pero el transporte va bien, se avisa y se manda la
/// secuencia igualmente (el sondeo no es fiable en todos los
/// Samsung).
fn reopen_probe_enable(
    tx: &Sender<JobEvent>,
    port_name: &str,
) -> Option<(EnableAdbReport, FrpAtSession)> {
    let mut session = match FrpAtSession::open_named(port_name) {
        Ok(session) => session,
        Err(ChannelError::WrongMode(_)) => match FrpAtSession::open_named_unchecked(port_name) {
            Ok(session) => session,
            Err(error) => {
                send_line(
                    tx,
                    &format!("could not reopen the modem port {port_name}: {error}"),
                );
                return None;
            }
        },
        Err(error) => {
            send_line(
                tx,
                &format!("could not reopen the modem port {port_name}: {error}"),
            );
            return None;
        }
    };
    match session.probe_test_mode() {
        Ok(result) => {
            send_line(tx, &result.display());
            if result.status != AtStatus::Success {
                send_line(
                    tx,
                    "test mode not confirmed by the probe on the reopened port; continuing only on the user's earlier manual confirmation",
                );
            }
        }
        Err(error) => {
            send_line(tx, &format!("test mode probe failed on the retry: {error}"));
            return None;
        }
    }
    if let Err(error) = session.confirm_test_mode_by_user() {
        send_line(
            tx,
            &format!("test mode confirmation failed on the retry: {error}"),
        );
        return None;
    }
    match session.enable_adb() {
        Ok(report) => Some((report, session)),
        Err(error) => {
            send_line(tx, &format!("enable ADB failed on the retry: {error}"));
            None
        }
    }
}

/// Trabajo del job del botón "FRP (ADB)" (hilo de trabajo,
/// trabajo, nunca UI): conecta por ADB al equipo detectado en
/// vivo y corre el bypass por settings. Sin sesión AT:
/// el ADB ya está activo y el módem no pinta nada aquí. Si la
/// conexión se niega, open_adb_shell_for registra el error y la
/// pista sobre adb.exe o la autorización USB.
fn frp_at_adb_bypass_job(tx: &Sender<JobEvent>, device: UsbDevice) {
    send_line(tx, &format!("ADB bypass: device {}", device.display()));
    if device.mode != DeviceMode::Adb {
        send_line(
            tx,
            &format!(
                "note: the app classifies this device as {} even though it exposes the ADB interface (ff:42:01); the connection below may refuse it for that reason",
                device.mode.label()
            ),
        );
    }
    let Ok(mut opened) = open_adb_shell_for(&device, tx) else {
        return;
    };
    match run_manual_frp_bypass(&mut opened.shell) {
        Ok(report) => {
            send_block(tx, &report.display());
            send_event(tx, JobEvent::FrpAtPhase(FrpAtPhase::BypassOk));
        }
        Err(error) => send_line(tx, &format!("manual FRP bypass failed: {error}")),
    }
}

/// FRP Samsung TalkBack -> Chrome (Android 14/15): muestra la
/// guía paso a paso como lista de verificación (la mayor parte
/// es manual, en el teléfono), con el paso 2 (diagnóstico
/// go/no-go) destacado; sonda la versión por ADB, corre la mitad
/// por ADB cuando hay acceso y verifica los flags tras
/// reconectar. Espejo de menu.rs::frp14_guide. No escribe flash:
/// solo guía y comandos `settings` por ADB. Límite de 3 intentos
/// por equipo y día.
pub fn show_frp14(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("FRP Samsung TalkBack / Chrome (Android 14/15)");
    egui::CollapsingHeader::new("Notes: what is verified and what is not").show(ui, |ui| {
        ui.label(FRP14_NOTES);
    });
    ui.label(app.frp_state.attempts.display());
    if app.frp_state.attempts.attempts_left() == 0 {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            "Attempt limit reached: 3 attempts per device per day; try again tomorrow.",
        );
    }
    if app.frp_state.guide.diagnostic_failed() {
        ui.colored_label(
            error_text_color(ui.visuals().dark_mode),
            "Diagnostic FAILED: this method is patched on this device. Stop here; the ADB half will not help.",
        );
    }
    ui.separator();
    ui.label("Guide (TalkBack -> Chrome):");
    // Lista de verificación: un renglón por paso, con botones
    // para marcarlo hecho, fallido o saltado, y sus instrucciones
    // plegadas. El paso 2 (diagnóstico go/no-go) va destacado:
    // decide si merece la pena seguir.
    for index in 0..app.frp_state.guide.steps().len() {
        let (id, summary, instructions, uncertainty, is_diagnostic) = {
            let step = &app.frp_state.guide.steps()[index];
            (
                step.id,
                step.summary(),
                step.instructions,
                step.uncertainty,
                step.id == "diagnostic",
            )
        };
        if is_diagnostic {
            ui.colored_label(
                warning_text_color(ui.visuals().dark_mode),
                format!("GO/NO-GO diagnostic (step {}):", index + 1),
            );
        }
        ui.horizontal(|ui| {
            let busy = app.is_busy();
            if row_button_enabled(ui, !busy, "[x] done").clicked() {
                app.frp_state.guide.mark(id, Frp14StepStatus::Done);
            }
            if row_button_enabled(ui, !busy, "[!] failed").clicked() {
                app.frp_state.guide.mark(id, Frp14StepStatus::Failed);
            }
            if row_button_enabled(ui, !busy, "[-] skip").clicked() {
                app.frp_state.guide.mark(id, Frp14StepStatus::Skipped);
            }
            ui.label(summary);
        });
        egui::CollapsingHeader::new(format!("Instructions: step {}", index + 1)).show(ui, |ui| {
            ui.label(instructions);
            if let Some(uncertainty) = uncertainty {
                ui.colored_label(
                    warning_text_color(ui.visuals().dark_mode),
                    format!("Not verified: {uncertainty}"),
                );
            }
        });
    }
    ui.separator();
    ui.label("ADB half (needs USB debugging already enabled, e.g. by step 8):");
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if row_button_enabled(ui, !busy, "Check Android version").clicked() {
            match selected_adb_device(app) {
                Ok(device) => {
                    app.spawn_job("FRP 14/15 probe version", JobOutput::Frp14, move |tx| {
                        frp14_probe_version_job(&tx, device);
                    });
                }
                Err(message) => app.log_line(message),
            }
        }
        // El bypass por ADB se anota ANTES de la mitad ADB
        // (máximo 3 por equipo y día), como en menu.rs.
        let bypass_blocked =
            app.frp_state.guide.diagnostic_failed() || app.frp_state.attempts.attempts_left() == 0;
        if row_button_enabled(ui, !busy && !bypass_blocked, "Run ADB bypass").clicked() {
            match selected_adb_device(app) {
                Ok(device) => match app.frp_state.attempts.record_attempt() {
                    Ok(()) => {
                        app.spawn_job("FRP 14/15 ADB bypass", JobOutput::Frp14, move |tx| {
                            frp14_adb_bypass_job(&tx, device);
                        });
                    }
                    Err(message) => app.log_line(message),
                },
                Err(message) => app.log_line(message),
            }
        }
        if row_button_enabled(ui, !busy, "Verify setup flags").clicked() {
            match selected_adb_device(app) {
                Ok(device) => {
                    app.spawn_job("FRP 14/15 verify flags", JobOutput::Frp14, move |tx| {
                        frp14_verify_flags_job(&tx, device);
                    });
                }
                Err(message) => app.log_line(message),
            }
        }
    });
    ui.label("If the bypass reboots the device, reconnect it over ADB and press \"Verify setup flags\": that readback is the only real confirmation.");
}

/// Vigilar conexiones: delega en panels_devices::show_watch.
/// La vigilancia vive en DevicesState (lista anterior, registro
/// de conexiones/desconexiones), no en FrpState; app.rs cablea
/// Panel::Watch a panels_frp::show_watch, así que este
/// envoltorio es su punto de entrada. Espejo del modo
/// automático de main.rs (watch_mode).
pub fn show_watch(app: &mut GuiApp, ui: &mut egui::Ui) {
    crate::gui::panels_devices::show_watch(app, ui);
}

/// Trabajo del job de sonda de versión (hilo de trabajo, nunca
/// UI): lee release, SDK y parche de seguridad por ADB.
fn frp14_probe_version_job(tx: &Sender<JobEvent>, device: UsbDevice) {
    let Ok(mut opened) = open_adb_shell_for(&device, tx) else {
        return;
    };
    match probe_android_version(&mut opened.shell) {
        Ok(version) => {
            send_line(tx, &format!("device: {}", version.display()));
            if version.is_14_or_15() {
                send_line(tx, "Android 14/15: the TalkBack/Chrome guide applies.");
            } else {
                send_line(
                    tx,
                    "device does not report Android 14/15: the TalkBack/Chrome guide may not apply",
                );
            }
        }
        Err(error) => send_line(tx, &format!("Could not probe Android version: {error}")),
    }
}

/// Trabajo del job del bypass por ADB (hilo de trabajo, nunca
/// UI): sonda la versión y reutiliza el bypass manual por
/// settings de frp/mod.rs. El reinicio corta la conexión ADB: la
/// verificación de lectura la hace el usuario tras reconectar.
fn frp14_adb_bypass_job(tx: &Sender<JobEvent>, device: UsbDevice) {
    let Ok(mut opened) = open_adb_shell_for(&device, tx) else {
        return;
    };
    match run_frp14_adb_bypass(&mut opened.shell) {
        Ok(report) => {
            send_block(tx, &report.display());
            if !report.all_settings_delivered() {
                send_line(
                    tx,
                    "Not all settings were delivered; the bypass may not have applied.",
                );
            }
        }
        Err(error) => send_line(tx, &format!("FRP 14/15 bypass failed: {error}")),
    }
}

/// Trabajo del job de verificación de flags (hilo de trabajo,
/// nunca UI): lee los flags de setup tras reconectar después del
/// reinicio. Solo lectura.
fn frp14_verify_flags_job(tx: &Sender<JobEvent>, device: UsbDevice) {
    let Ok(mut opened) = open_adb_shell_for(&device, tx) else {
        return;
    };
    match verify_setup_flags(&mut opened.shell) {
        Ok(checks) => {
            for check in checks {
                send_line(tx, &format!("  {}", check.display()));
            }
        }
        Err(error) => send_line(tx, &format!("Could not read setup flags: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapid_rounds_start_at_one() {
        let mut rounds = RapidRounds::new();
        assert_eq!(rounds.next_round(), Some(1));
        assert_eq!(rounds.done(), 1);
    }

    #[test]
    fn rapid_rounds_stop_at_the_cap() {
        let mut rounds = RapidRounds::new();
        let mut seen = Vec::new();
        while let Some(round) = rounds.next_round() {
            seen.push(round);
        }
        assert_eq!(seen, (1..=MAX_ENABLE_ADB_ROUNDS).collect::<Vec<u8>>());
        assert_eq!(rounds.done(), MAX_ENABLE_ADB_ROUNDS);
        assert_eq!(rounds.next_round(), None);
        assert_eq!(rounds.done(), MAX_ENABLE_ADB_ROUNDS);
    }

    #[test]
    fn rapid_rounds_cap_is_ten() {
        // El tope es explícito y visible ("Ronda X/10") y es
        // LA constante del núcleo, no un duplicado local: el
        // usuario lo bajó de 15 a 10 en 76eb53f9.
        assert_eq!(MAX_ENABLE_ADB_ROUNDS, 10);
    }

    #[test]
    fn frp_state_starts_with_popup_closed_and_no_bypass() {
        // Sin fases: el estado inicial es popup cerrado, sin
        // bypass entregado y sin aviso de espera.
        let state = FrpState::default();
        assert!(!state.test_mode_popup);
        assert!(!state.bypass_done);
        assert!(!state.at_waiting_for_adb);
    }

    #[test]
    fn waiting_for_adb_phase_shows_and_clears_the_banner() {
        let mut state = FrpState::default();
        assert!(!state.at_waiting_for_adb);
        apply_frp_at_phase(&mut state, &FrpAtPhase::WaitingForAdb);
        assert!(state.at_waiting_for_adb);
        apply_frp_at_phase(
            &mut state,
            &FrpAtPhase::AdbFound {
                device: "device".to_string(),
                classification: "ADB".to_string(),
            },
        );
        assert!(!state.at_waiting_for_adb);
    }

    #[test]
    fn adb_enabled_clears_the_waiting_banner() {
        let mut state = FrpState::default();
        apply_frp_at_phase(&mut state, &FrpAtPhase::WaitingForAdb);
        assert!(state.at_waiting_for_adb);
        apply_frp_at_phase(&mut state, &FrpAtPhase::AdbEnabled);
        assert!(!state.at_waiting_for_adb);
        assert!(!state.bypass_done);
    }

    #[test]
    fn session_lost_clears_the_waiting_banner() {
        let mut state = FrpState::default();
        state.at_waiting_for_adb = true;
        apply_frp_at_phase(&mut state, &FrpAtPhase::SessionLost);
        assert!(!state.at_waiting_for_adb);
        assert!(!state.bypass_done);
    }

    #[test]
    fn bypass_ok_marks_bypass_done_and_clears_the_waiting_banner() {
        let mut state = FrpState::default();
        state.at_waiting_for_adb = true;
        apply_frp_at_phase(&mut state, &FrpAtPhase::BypassOk);
        assert!(!state.at_waiting_for_adb);
        assert!(state.bypass_done);
    }

    #[test]
    fn phase_log_lines_match_the_old_sentinel_text() {
        // La línea que cada fase deja en el registro es la
        // misma que el job mandaba antes como centinela de
        // texto: el log no cambia al migrar a eventos. La
        // excepción es BypassOk: su texto cambió a propósito
        // (2026-12-10, SM-G532M) para no declarar un éxito
        // que no se verificó.
        assert_eq!(
            FrpAtPhase::WaitingForAdb.log_line(),
            "[frp-at] waiting for ADB: check the phone screen and tap Allow on the USB debugging dialog. If it does not appear, unplug the cable and plug it back in."
        );
        assert_eq!(
            FrpAtPhase::AdbFound {
                device: "device".to_string(),
                classification: "ADB".to_string(),
            }
            .log_line(),
            "[frp-at] ADB found: device (classified as ADB)"
        );
        assert_eq!(
            FrpAtPhase::AdbEnabled.log_line(),
            "[frp-at] ADB enabled: enable-ADB sequence sent"
        );
        assert_eq!(
            FrpAtPhase::BypassOk.log_line(),
            "[frp-at] bypass NOT verified: settings commands sent; it only counts if the setup screen does NOT come back after the reboot (known on SM-G532M)"
        );
        assert_eq!(
            FrpAtPhase::SessionLost.log_line(),
            "[frp-at] flow ended: run Enable ADB again to retry"
        );
    }
}
