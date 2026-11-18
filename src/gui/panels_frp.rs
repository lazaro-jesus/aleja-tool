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
// Los jobs solo pueden mandar líneas de texto al log (Sender),
// así que el estado que depende del resultado de un job se
// deriva al recibir cada línea: cada job manda una línea
// centinela legible ("[frp-at] phase 1 OK: ...") y GuiApp la
// registra al vaciar el canal (note_frp_at_line), antes de
// cualquier truncado, para que el centinela no se pueda perder.
// Los resultados completos se muestran en la salida propia del
// panel. JOB_DONE lo manda solo spawn_job al salir del hilo
// (DoneGuard en app.rs): los jobs no lo mandan.
//
// La sesión AT vive SOLO ENTRE la fase 1 y la fase 2: no se
// puede guardar en FrpState como FrpAtSession a secas, porque
// cada fase corre en su propio hilo de trabajo (spawn_job) y la
// sesión tiene que moverse entre hilos. Por eso FrpState guarda
// un Arc<Mutex<Option<FrpAtSession>>>: el job de la fase 1 abre
// el puerto, sondea y DEJA la sesión en ese hueco; el job de
// la fase 2 la SACA de ahí y llama a enable_adb() sobre esa
// misma sesión ya sondeada, sin reabrir el puerto ni volver
// a sondear. Al TERMINAR la fase 2 — éxito o fallo — la sesión
// se SUELTA y el puerto serie se cierra: el bypass va por ADB,
// no por el módem, y un reintento vuelve a la fase 1 (no hay
// "Retry phase 2" que reuse la sesión). El Mutex solo se
// bloquea para sacar o guardar la sesión, nunca durante la E/S
// serie: mientras un job usa la sesión, el hueco está vacío
// y nadie más puede tocarla.
//
// Visibilidad ADB: la lista de la app (app.devices) solo se
// refresca en el panel de dispositivos y en la vigilancia, así
// que estando en este panel estaría obsoleta — este panel
// escanea en vivo cada 2 s con find_devices_with_adb_interface
// (frp/mod.rs) y refresca app.devices con la misma enumeración.
// Y la detección es POR INTERFAZ, no por mode: un Samsung
// compuesto en AT+MTP+ADB se clasifica como MTP y el filtro
// mode==Adb no lo ve (ver frp/mod.rs, "Visibilidad ADB"). El
// botón de bypass usa ese escaneo; si la conexión luego se
// niega por WrongMode o por driver, el job lo dice claro en
// vez de fingir que no hay nada.

use std::sync::{Arc, Mutex, mpsc::Sender};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::adb::{AdbAuthOptions, AdbConnection};
use crate::adb::auth::AdbKey;
use crate::core::device_info::read_at_info;
use crate::core::usb_monitor::{DeviceMode, UsbDevice, list_devices};
use crate::samsung::frp::{
    EnableAdbReport, FrpAtSession, adb_connect_hint, filter_devices_with_adb_interface,
    find_devices_with_adb_interface, run_manual_frp_bypass,
};
use crate::samsung::frp::frp14::{
    FRP14_NOTES, Frp14AttemptLog, Frp14Guide, Frp14StepStatus, probe_android_version,
    run_frp14_adb_bypass, verify_setup_flags,
};

use crate::gui::app::{GuiApp, JobOutput};

/// Fase del flujo FRP por AT. El paso manual *#0*# es del
/// usuario, en el teléfono: la fase 1 sondea el modo test y la
/// fase 2 (tras el *#0*#) activa ADB y corre el bypass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FrpAtPhase {
    /// Nada hecho aún (o la fase 1 falló).
    #[default]
    Idle,
    /// La fase 1 contestó: el módem está en modo test.
    Probed,
    /// El sondeo de la fase 1 contestó ERROR (transporte bien,
    /// modo de prueba no confirmado). La sesión queda guardada
    /// en el hueco — enable_adb() solo exige que el sondeo se
    /// haya mandado en la sesión, no que contestara OK — y el
    /// panel ofrece "Continuar igualmente" como decisión
    /// explícita del usuario, con el aviso de que el exploit
    /// puede fallar sin modo de prueba. No se avanza solo.
    ProbeFailed,
    /// La fase 2 mandó la secuencia AT que activa ADB. La
    /// sesión ya se soltó y el puerto se cerró: un reintento
    /// vuelve a la fase 1, no reusa la sesión.
    AdbEnabled,
    /// El bypass manual por ADB se entregó.
    BypassDone,
}

/// Estado propio de los paneles FRP. Vive en GuiApp::frp_state.
#[derive(Default)]
pub struct FrpState {
    /// Guía TalkBack -> Chrome con el estado de cada paso.
    pub guide: Frp14Guide,
    /// Intentos FRP 14/15 de hoy (máximo 3 por equipo y día).
    pub attempts: Frp14AttemptLog,
    /// Fase actual del flujo FRP por AT.
    pub at_phase: FrpAtPhase,
    /// Puerto módem de la fase 1 (p. ej. COM3).
    pub at_port: String,
    /// Sesión AT viva solo entre la fase 1 y la fase 2 (ver la
    /// cabecera del fichero): la fase 1 la deja aquí ya sondeada
    /// y la fase 2 la saca de aquí. Vacía fuera del flujo, mientras
    /// un job la está usando o después de la fase 2 (la fase 2
    /// siempre la suelta al terminar). Soltar la sesión cierra el
    /// puerto (RAII de serialport).
    pub at_session: Arc<Mutex<Option<FrpAtSession>>>,
    /// True mientras el job de la fase 2 espera a que aparezca
    /// la interfaz ADB: el panel muestra entonces el aviso
    /// visible (revisar la pantalla del teléfono, tocar Permitir
    /// en el diálogo de depuración USB; si no aparece,
    /// desconectar y volver a conectar el cable). Lo pone y lo
    /// quita el job con los centinelas FRP_AT_WAITING_FOR_ADB /
    /// FRP_AT_ADB_FOUND (y FRP_AT_SESSION_LOST / FRP_AT_BYPASS_OK
    /// al terminar el flujo).
    pub at_waiting_for_adb: bool,
    /// Último escaneo en vivo de la interfaz ADB en este panel.
    pub adb_last_scan: Option<Instant>,
    /// Equipos con interfaz ADB del último escaneo en vivo
    /// (detección por interfaz, no por `mode`: ver la cabecera).
    pub adb_devices: Vec<UsbDevice>,
    /// Salida propia del último job FRP por AT (vacía = aún no
    /// se ha corrido nada).
    pub at_output: Vec<String>,
    /// Salida propia del último job FRP 14/15.
    pub frp14_output: Vec<String>,
}

/// Centinelas que los jobs de FRP por AT mandan al log para que
/// el panel avance de fase (ver la cabecera del fichero).
const FRP_AT_PHASE1_OK: &str = "[frp-at] phase 1 OK: probe answered on ";
const FRP_AT_PHASE2_OK: &str = "[frp-at] phase 2 OK: ADB enable sequence sent";
const FRP_AT_BYPASS_OK: &str = "[frp-at] bypass OK: manual FRP bypass delivered";
/// La fase 2 no encontró la sesión de la fase 1 (o el puerto
/// murió): el panel vuelve a Idle y hay que empezar de nuevo
/// desde la fase 1.
const FRP_AT_SESSION_LOST: &str = "[frp-at] session lost: restart from phase 1";
/// El sondeo de la fase 1 contestó ERROR (transporte bien): el
/// panel pasa a ProbeFailed con la sesión guardada, para el
/// camino "Continuar igualmente". Sufijo: el puerto módem.
const FRP_AT_PHASE1_PROBE_FAILED: &str = "[frp-at] phase 1 probe failed: ";
/// El job de la fase 2 entró en la espera del ADB (modo rápido):
/// el panel muestra el aviso visible de revisar la pantalla del
/// teléfono. Sufijo: la instrucción legible.
const FRP_AT_WAITING_FOR_ADB: &str = "[frp-at] waiting for ADB: ";
/// La interfaz ADB apareció en el bus: se quita el aviso de
/// espera. Sufijo: el equipo encontrado y su clasificación.
const FRP_AT_ADB_FOUND: &str = "[frp-at] ADB found: ";

/// Tope de rondas del modo rápido de la fase 2 (ver
/// frp_at_enable_adb_job): la secuencia enable-ADB se repite
/// hasta que aparece el ADB o hasta aquí, nunca sin tope.
/// SamFw manda la secuencia ~18 veces seguidas en su "rapid
/// mode"; aquí el tope es 15 y queda visible en el registro
/// ("Ronda X/15").
const RAPID_ROUNDS_MAX: u8 = 15;
/// Espera por ronda del modo rápido, comprobando cada 250 ms si
/// ya apareció la interfaz ADB (ver wait_for_adb_interface).
const RAPID_ROUND_WAIT: Duration = Duration::from_secs(2);

/// Contador de rondas del modo rápido: 1-based, con tope en
/// RAPID_ROUNDS_MAX. Puro (sin E/S), para poder probarlo.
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
        if self.done >= RAPID_ROUNDS_MAX {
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

/// Saca la sesión AT guardada del hueco compartido, si hay
/// una. El bloqueo del Mutex es solo para el intercambio:
/// nunca se mantiene durante la E/S serie. Si el Mutex quedó
/// envenenado (un job anterior entró en pánico con el
/// bloqueo tomado), se recupera el interior en vez de
/// fallar: la sesión sigue ahí dentro.
fn take_at_session(slot: &Arc<Mutex<Option<FrpAtSession>>>) -> Option<FrpAtSession> {
    let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.take()
}

/// Guarda la sesión AT en el hueco compartido para la
/// siguiente fase. Si había una sesión vieja, se suelta aquí
/// y su puerto se cierra.
fn store_at_session(slot: &Arc<Mutex<Option<FrpAtSession>>>, session: FrpAtSession) {
    let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(session);
}

/// Cierra la sesión AT guardada, si hay una: sacarla del
/// hueco y soltarla cierra el puerto serie.
fn close_at_session(slot: &Arc<Mutex<Option<FrpAtSession>>>) {
    let _ = take_at_session(slot);
}

/// Vuelve el flujo FRP por AT a su estado inicial y cierra
/// la sesión guardada, si hay una (el usuario abandona el
/// flujo o quiere empezar de nuevo).
fn reset_frp_at(app: &mut GuiApp) {
    close_at_session(&app.frp_state.at_session);
    app.frp_state.at_phase = FrpAtPhase::Idle;
    app.frp_state.at_port.clear();
    app.frp_state.at_waiting_for_adb = false;
}

/// Manda una línea al log (por el canal del job). Si el receptor
/// ya no está, se ignora: el job sigue su curso.
fn send_line(tx: &Sender<String>, line: &str) {
    let _ = tx.send(line.to_string());
}

/// Manda un bloque de texto línea a línea, para que cada línea
/// sea una entrada propia del log.
fn send_block(tx: &Sender<String>, block: &str) {
    for line in block.lines() {
        send_line(tx, line);
    }
}

/// El equipo seleccionado en la lista de la app, si hay alguno.
fn selected_device(app: &GuiApp) -> Option<UsbDevice> {
    app.selected
        .and_then(|index| app.devices.get(index))
        .cloned()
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

/// Muestra la salida propia del último job de este panel, en
/// un área de solo lectura con scroll. Vacía: aún no se ha
/// corrido nada (o el trabajo está en curso, si `running`).
fn show_output(ui: &mut egui::Ui, output: &[String], running: bool) {
    ui.separator();
    ui.label("Output:");
    if output.is_empty() {
        if running {
            ui.label("Running...");
        } else {
            ui.label("Nothing run yet.");
        }
        return;
    }
    let text = output.join("\n");
    egui::ScrollArea::vertical()
        .max_height(220.0)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut text.clone())
                    .desired_width(f32::INFINITY)
                    .desired_rows(10)
                    .interactive(false),
            );
        });
}

/// Conecta por ADB al equipo dado, con la clave RSA del host.
/// La clave se carga dentro del job (hilo de trabajo), desde el
/// PathBuf clonado antes de spawn_job: nunca se toma de GuiApp
/// en el hilo de UI. Devuelve None (tras mandar el error al log)
/// si no hay ruta de clave, si no se pudo cargar ni generar, o
/// si la conexión falló.
fn connect_adb_in_job(
    tx: &Sender<String>,
    device: &UsbDevice,
    key_path: &Option<std::path::PathBuf>,
) -> Option<AdbConnection> {
    let Some(path) = key_path else {
        send_line(tx, "ADB key unavailable: cannot open the ADB connection");
        return None;
    };
    let key = match AdbKey::load_or_generate(path) {
        Ok(key) => key,
        Err(error) => {
            send_line(tx, &format!("Could not load or generate the ADB key: {error}"));
            return None;
        }
    };
    match AdbConnection::connect_with_auth_by_id(device.id, &key, AdbAuthOptions::default()) {
        Ok(connection) => Some(connection),
        Err(error) => {
            send_line(tx, &format!("ADB connect failed: {error}"));
            // Pista que distingue los dos casos: la app clasifica
            // el equipo como no-ADB (detect_mode) o el driver no
            // se puede usar (WinUSB con Zadig). Ver frp/mod.rs.
            if let Some(hint) = adb_connect_hint(&error) {
                send_line(tx, hint);
            }
            None
        }
    }
}

/// FRP Samsung por AT, en DOS fases porque el paso manual *#0*#
/// es del usuario, en el teléfono.
///
/// El *#0*# es el PASO 1, en grande y antes del sondeo: el
/// usuario lo marca en el marcador de emergencia y LUEGO pulsa
/// "Probe test mode". El sondeo confirma el modo de prueba y
/// solo entonces el panel avanza a Probed. Si el sondeo dice
/// ERROR/FAIL, el panel NO avanza solo: pasa a ProbeFailed con
/// la sesión guardada y ofrece "Continuar igualmente" como
/// botón explícito, con el aviso de que el exploit puede fallar
/// sin modo de prueba (en el log real el sondeo dio ERROR antes
/// del *#0*# y el flujo funcionó después de entrarlo; SamFw ni
/// siquiera comprueba el modo de prueba, manda la secuencia
/// directamente). La recomendación sigue siendo entrar *#0*#
/// primero y repetir la fase 1.
///
/// Fase 1: abre el puerto módem (el equipo debe estar ya en modo
/// módem), sondea el modo de test (AT+KSTRINGB=0,3) y DEJA la
/// sesión abierta y guardada en FrpState::at_session, ya sondeada,
/// para que la fase 2 la reuse sin reabrir el puerto. La sesión
/// se guarda también cuando el sondeo contesta ERROR (el
/// transporte fue bien): enable_adb() solo exige que el sondeo
/// se haya MANDADO en la sesión, no que contestara OK (ver
/// frp/mod.rs probe_test_mode), así que la sesión sirve para el
/// camino "Continuar igualmente".
///
/// Fase 2: SACA esa misma sesión del hueco y manda la secuencia
/// AT que activa ADB con enable_adb(), sin reabrir el puerto ni
/// volver a sondear (la guarda de enable_adb() ya está
/// satisfecha: es la misma sesión que la fase 1 sondeó). En modo
/// rápido: repite la secuencia hasta RAPID_ROUNDS_MAX rondas
/// (15) o hasta que aparece la interfaz ADB, informando
/// "Ronda X/15" en el registro; cada ronda espera unos 2 s
/// comprobando si aparece el ADB. Mientras espera, el panel
/// muestra el aviso visible de revisar la pantalla del teléfono
/// y tocar Permitir en el diálogo de depuración USB (si no
/// aparece, desconectar y volver a conectar el cable). Si una
/// ronda falla por transporte (el puerto desaparece durante la
/// re-enumeración al activarse el ADB), se comprueba primero si
/// ya hay interfaz ADB y, si no la hay, se reabre el puerto y se
/// vuelve a sondear UNA vez por ronda, sin abortar el flujo. Al
/// terminar — éxito o fallo — la sesión se SUELTA y el puerto se
/// cierra; el bypass va por ADB, no por el módem. Después corre
/// el bypass manual por settings. Cada fase muestra su
/// informe en el panel y el log. No escribe flash: solo comandos
/// AT y de settings.
///
/// Además, el panel tiene su propia sección de bypass por ADB
/// (show_adb_bypass_section): un botón explícito que corre el
/// bypass sobre el equipo ADB detectado en vivo, sin pasar por
/// las fases AT. Sirve cuando el ADB ya está activo (por ejemplo
/// tras una fase 2 anterior) y el usuario no quiere repetir el
/// flujo AT entero.
pub fn show_frp_at(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("FRP Samsung (AT commands)");
    ui.label("The device must already expose its modem/AT port (modem mode). Tested by the original authors on Android 13.");
    // Escaneo en vivo de la interfaz ADB (cada 2 s, con repintado
    // programado): estando en este panel, el panel de dispositivos
    // no corre y app.devices estaría obsoleta.
    refresh_adb_scan(app);
    ui.ctx().request_repaint_after(Duration::from_secs(2));
    // Aviso VISIBLE mientras la fase 2 espera al ADB (no solo
    // una línea del registro): lo pone y lo quita el job con los
    // centinelas FRP_AT_WAITING_FOR_ADB / FRP_AT_ADB_FOUND.
    // SamFw muestra este mismo aviso como popup ("Please click
    // to the allow USB Debugging on the screen. If not appear,
    // unplug and replug the cable"); aquí va como rótulo fijo
    // en el panel, en cualquier fase, mientras dure la espera.
    if app.frp_state.at_waiting_for_adb {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Waiting for ADB: check the phone screen and tap Allow on the USB debugging dialog. If it does not appear, unplug the cable and plug it back in.",
        );
    }
    // El avance de fase lo hace GuiApp al recibir cada línea del
    // job (note_frp_at_line): aquí solo se lee at_phase.
    match app.frp_state.at_phase {
        FrpAtPhase::Idle => {
            ui.heading("STEP 1 — Enter *#0*# on the phone");
            ui.colored_label(
                egui::Color32::YELLOW,
                "In the emergency dialer, type *#0*# to open the test mode, THEN press \"Probe test mode\" below. The probe confirms the test mode.",
            );
            ui.label("Test mode: not detected yet (the probe below will confirm it).");
            ui.label("If the probe answers ERROR, the test mode was not active yet: enter *#0*# and repeat phase 1.");
            let busy = app.is_busy();
            if ui
                .add_enabled(!busy, egui::Button::new("Probe test mode"))
                .clicked()
            {
                let session_slot = app.frp_state.at_session.clone();
                app.spawn_job("FRP AT probe test mode", JobOutput::FrpAt, move |tx| {
                    frp_at_probe_job(&tx, session_slot);
                });
            }
        }
        FrpAtPhase::Probed => {
            ui.heading("STEP 2 — Test mode detected");
            ui.colored_label(
                egui::Color32::LIGHT_GREEN,
                format!(
                    "Test mode confirmed: modem port {} answered the test-mode probe. Keep *#0*# active on the phone.",
                    app.frp_state.at_port
                ),
            );
            ui.label("Phase 2: enable ADB with the AT sequence, then run the manual bypass over ADB.");
            let busy = app.is_busy();
            if ui
                .add_enabled(!busy, egui::Button::new("Enable ADB (phase 2)"))
                .clicked()
            {
                let key_path = app.key_path.clone();
                let session_slot = app.frp_state.at_session.clone();
                app.spawn_job("FRP AT enable ADB + bypass", JobOutput::FrpAt, move |tx| {
                    // Camino normal: el sondeo confirmó el modo de
                    // prueba, así que una reapertura del puerto
                    // exige que el nuevo sondeo también lo confirme.
                    frp_at_enable_adb_job(&tx, key_path, session_slot, false);
                });
            }
            if ui.button("Restart from phase 1").clicked() {
                reset_frp_at(app);
            }
        }
        FrpAtPhase::ProbeFailed => {
            ui.heading("STEP 1 — Test mode NOT detected");
            ui.colored_label(
                egui::Color32::YELLOW,
                format!(
                    "The probe on modem port {} answered ERROR: the test mode may not be active yet. Recommended first: enter *#0*# on the phone and repeat phase 1.",
                    app.frp_state.at_port
                ),
            );
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                "Warning: continuing without confirmed test mode may fail — the enable-ADB sequence usually needs *#0*# active.",
            );
            ui.label("STEP 2 — Enable ADB (phase 2) is available below, but only as an explicit choice: \"Continue anyway\" runs it with the probed session (rapid mode, up to 15 rounds).");
            let busy = app.is_busy();
            if ui
                .add_enabled(!busy, egui::Button::new("Continue anyway (phase 2)"))
                .clicked()
            {
                let key_path = app.key_path.clone();
                let session_slot = app.frp_state.at_session.clone();
                app.spawn_job("FRP AT enable ADB + bypass", JobOutput::FrpAt, move |tx| {
                    // El usuario eligió continuar sin modo de
                    // prueba confirmado: una reapertura del
                    // puerto tampoco exige que el nuevo sondeo
                    // conteste OK, solo que el transporte vaya bien.
                    frp_at_enable_adb_job(&tx, key_path, session_slot, true);
                });
            }
            if ui.button("Repeat phase 1").clicked() {
                reset_frp_at(app);
            }
        }
        FrpAtPhase::AdbEnabled => {
            ui.colored_label(
                egui::Color32::LIGHT_GREEN,
                "Phase 2 OK: the AT sequence was sent and ADB should be enabled.",
            );
            ui.label("The modem port was released when phase 2 finished; to retry, run phase 1 again.");
            if ui.button("Start again from phase 1").clicked() {
                reset_frp_at(app);
            }
        }
        FrpAtPhase::BypassDone => {
            ui.colored_label(
                egui::Color32::LIGHT_GREEN,
                "Manual FRP bypass delivered over ADB; the device rebooted.",
            );
            ui.label("Manual next step on the device: Backup and reset > Factory data reset.");
            if ui.button("Restart from phase 1").clicked() {
                reset_frp_at(app);
            }
        }
    }
    show_adb_bypass_section(app, ui);
    show_output(ui, &app.frp_state.at_output, app.is_busy());
}

/// Escaneo en vivo (cada 2 s) de los equipos con interfaz ADB y
/// refresco de la lista de la app con la misma enumeración: la
/// lista solo se refresca en el panel de dispositivos y en la
/// vigilancia, así que sin esto, estando en el panel FRP, la
/// app no vería ni el ADB recién activado ni ningún otro
/// dispositivo nuevo. La selección se conserva por DeviceId,
/// como en panels_devices::refresh_devices.
fn refresh_adb_scan(app: &mut GuiApp) {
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
    app.selected = selected_id
        .and_then(|id| app.devices.iter().position(|device| device.id == id));
    app.frp_state.adb_last_scan = Some(Instant::now());
}

/// Sección del bypass manual por ADB, independiente de las fases
/// AT: un botón explícito que corre el bypass sobre el equipo
/// ADB detectado en vivo. La detección es por interfaz
/// (frp/mod.rs), no por `mode`: un Samsung compuesto se
/// clasifica como MTP y el filtro mode==Adb no lo vería.
///
/// Sin equipo ADB a la vista, el botón sale deshabilitado y el
/// panel dice por qué puede ser: o el teléfono aún no expuso el
/// ADB (revisar *#0*# y las respuestas AT de arriba), o lo
/// expuso y esta app no lo ve (clasificación / driver — el
/// intento lo dirá en el registro). No se pide platform-tools:
/// el ADB de esta app es propio, puro Rust por USB.
fn show_adb_bypass_section(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.separator();
    ui.heading("Manual FRP bypass over ADB");
    ui.label("Runs the settings bypass on a device that already exposes ADB. No platform-tools needed: this app's ADB is built-in (pure Rust over USB).");
    let adb_devices = app.frp_state.adb_devices.clone();
    if adb_devices.is_empty() {
        ui.colored_label(
            egui::Color32::YELLOW,
            "No ADB device detected by this app (live scan, refreshed every 2 s).",
        );
        ui.label("If the phone already exposes ADB — check with `adb devices` from platform-tools — this app is not seeing it: either the ADB interface is not on the bus yet (check *#0*# and the AT replies above), or the device is misclassified / its driver cannot be opened (see the log after pressing the button).");
        ui.add_enabled(false, egui::Button::new("Ejecutar bypass por ADB"));
        return;
    }
    for device in &adb_devices {
        if device.mode == DeviceMode::Adb {
            ui.label(format!("ADB device: {}", device.display()));
        } else {
            // Interfaz ADB presente pero `mode` distinto: el
            // intento de conexión lo dirá en el registro
            // (WrongMode = clasificación; "incompatible driver"
            // = WinUSB con Zadig). No se finge que no hay nada.
            ui.colored_label(
                egui::Color32::YELLOW,
                format!(
                    "ADB interface found on {} but the app classifies it as {} (not ADB): the bypass attempt below will report why it cannot be opened.",
                    device.display(),
                    device.mode.label()
                ),
            );
        }
    }
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Ejecutar bypass por ADB"))
        .clicked()
    {
        if let Some(device) = adb_devices.into_iter().next() {
            let key_path = app.key_path.clone();
            app.spawn_job("FRP AT ADB bypass", JobOutput::FrpAt, move |tx| {
                frp_at_adb_bypass_job(&tx, device, key_path);
            });
        }
    }
}

/// Registra una línea del trabajo FRP por AT: si es un
/// centinela de fase, avanza `at_phase` (y `at_port`). La llama
/// GuiApp al recibir la línea por el canal, antes de cualquier
/// truncado: el centinela no se puede perder por recorte del
/// registro ni de la salida del panel, y no hace falta
/// reescanear el log en cada frame.
pub(crate) fn note_frp_at_line(state: &mut FrpState, line: &str) {
    if let Some(port) = line.strip_prefix(FRP_AT_PHASE1_OK) {
        state.at_phase = FrpAtPhase::Probed;
        state.at_port = port.trim().to_string();
    } else if let Some(port) = line.strip_prefix(FRP_AT_PHASE1_PROBE_FAILED) {
        // Sondeo con ERROR pero transporte bien: la sesión quedó
        // guardada para "Continuar igualmente"; el panel no
        // avanza solo a Probed, espera la decisión del usuario.
        state.at_phase = FrpAtPhase::ProbeFailed;
        state.at_port = port.trim().to_string();
    } else if line.starts_with(FRP_AT_WAITING_FOR_ADB) {
        // La fase 2 entró en la espera del ADB: el aviso visible
        // del panel se enciende hasta que el ADB aparezca o el
        // flujo termine.
        state.at_waiting_for_adb = true;
    } else if line.starts_with(FRP_AT_ADB_FOUND) {
        state.at_waiting_for_adb = false;
    } else if line.starts_with(FRP_AT_PHASE2_OK) {
        state.at_phase = FrpAtPhase::AdbEnabled;
        state.at_waiting_for_adb = false;
    } else if line.starts_with(FRP_AT_BYPASS_OK) {
        state.at_phase = FrpAtPhase::BypassDone;
        state.at_waiting_for_adb = false;
    } else if line.starts_with(FRP_AT_SESSION_LOST) {
        // La sesión murió o no estaba: vuelta a Idle y
        // cierre por si quedó algo en el hueco.
        state.at_phase = FrpAtPhase::Idle;
        state.at_port.clear();
        state.at_waiting_for_adb = false;
        close_at_session(&state.at_session);
    }
}

/// Trabajo del job de la fase 1 (hilo de trabajo, nunca UI):
/// abre el puerto módem, sondea el modo de test, lee la
/// información del equipo por AT y DEJA la sesión abierta y
/// guardada en `session_slot`, ya sondeada, para que la fase 2
/// la reuse sin reabrir el puerto. Espejo de la primera mitad
/// de main.rs::probe_samsung_frp (allí la sesión vive en la
/// pila de main mientras el usuario entra *#0*#; aquí vive en
/// el hueco compartido entre los dos jobs).
fn frp_at_probe_job(tx: &Sender<String>, session_slot: Arc<Mutex<Option<FrpAtSession>>>) {
    send_line(tx, "FRP AT: the device must already expose its modem/AT port (modem mode)");
    // Defensa: si quedó una sesión vieja de un flujo anterior
    // (abandonado sin pasar por "Restart from phase 1"), se
    // cierra antes de abrir otra: nunca hay dos puertos
    // abiertos para este flujo.
    close_at_session(&session_slot);
    let mut session = match FrpAtSession::open() {
        Ok(session) => session,
        Err(error) => {
            send_line(tx, &format!("FRP AT failed: {error}"));
            return;
        }
    };
    send_line(tx, &format!("modem port: {}", session.port_name()));
    // El sondeo CONFIRMA el modo de prueba: solo con success
    // se avanza a Probed. Si dice ERROR/FAIL, el modo de prueba
    // no estaba activo (en el log real dio ERROR antes del
    // *#0*#): no se avanza solo, pero la sesión SÍ se guarda —
    // enable_adb() solo exige que el sondeo se haya MANDADO en
    // la sesión, no que contestara OK — para el camino
    // "Continuar igualmente" del panel.
    let probe_ok = match session.probe_test_mode() {
        Ok(result) => {
            send_line(tx, &result.display());
            result.success
        }
        Err(error) => {
            // Fallo de transporte: la sesión se suelta al
            // salir y su puerto se cierra; no se guarda nada.
            send_line(tx, &format!("test mode probe failed: {error}"));
            return;
        }
    };
    // Información del equipo por AT antes del bypass: fabricante,
    // modelo, revisión e IMEI si el módem los da. No es fatal.
    match read_at_info(&mut session) {
        Ok(info) => {
            send_line(tx, "device info:");
            send_block(tx, &info.display());
        }
        Err(error) => send_line(tx, &format!("device info failed: {error}")),
    }
    if !probe_ok {
        let port_name = session.port_name().to_string();
        // La sesión se guarda ANTES del centinela, como en el
        // camino OK: el centinela hace que el panel pase a
        // ProbeFailed y el usuario puede pulsar "Continuar
        // igualmente" enseguida; la sesión ya tiene que estar
        // en el hueco cuando ese job la busque.
        store_at_session(&session_slot, session);
        send_line(
            tx,
            "test mode not detected: enter *#0*# on the phone and repeat phase 1, or continue anyway from the panel",
        );
        send_line(
            tx,
            &format!("{FRP_AT_PHASE1_PROBE_FAILED}{port_name}"),
        );
        return;
    }
    // La sesión se guarda ANTES del centinela: el centinela
    // hace que el panel pase a Probed y el usuario puede pulsar
    // la fase 2 enseguida; la sesión ya tiene que estar en el
    // hueco cuando ese job la busque.
    let port_name = session.port_name().to_string();
    store_at_session(&session_slot, session);
    send_line(tx, &format!("{FRP_AT_PHASE1_OK}{port_name}"));
}

/// Trabajo del job de la fase 2 (hilo de trabajo, nunca UI):
/// SACA la sesión que la fase 1 dejó guardada y manda la
/// secuencia que activa ADB con enable_adb() sobre ESA MISMA
/// sesión: no reabre el puerto ni vuelve a sondear. La guarda
/// de enable_adb() ya está satisfecha porque es la sesión que
/// la fase 1 sondeó (frp/mod.rs no cambia: la guarda sigue
/// exigiendo el sondeo previo por sesión, y aquí la sesión ES
/// la sondeada). Espejo de la segunda mitad de
/// main.rs::probe_samsung_frp.
///
/// Modo rápido: la secuencia se repite hasta RAPID_ROUNDS_MAX
/// rondas (15) o hasta que aparece la interfaz ADB, como el
/// "rapid mode" de SamFw, que la manda ~18 veces seguidas sin
/// comprobar el modo de prueba. Cada ronda informa "Ronda X/15"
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
/// por ronda, y 15 rondas como máximo.
///
/// Mientras dura la espera del ADB, el panel muestra el aviso
/// visible de revisar la pantalla del teléfono (centinela
/// FRP_AT_WAITING_FOR_ADB); se quita cuando el ADB aparece o el
/// flujo termina.
///
/// Destino de la sesión al salir del job: SIEMPRE se suelta
/// (puerto cerrado). La fase 2 terminó — rondas agotadas sin
/// ADB, bypass entregado o fallido — y el bypass va por ADB, no
/// por el módem. No hay ningún camino que la devuelva al hueco:
/// un reintento vuelve a la fase 1 y el panel lo dice así.
///
/// `allow_failed_probe`: true solo cuando el usuario pulsó
/// "Continuar igualmente" (el sondeo de la fase 1 contestó
/// ERROR): una reapertura del puerto tampoco exige entonces que
/// el nuevo sondeo conteste OK, solo que el transporte vaya
/// bien. En el camino normal (sondeo OK) la reapertura sigue
/// exigiendo el sondeo OK.
fn frp_at_enable_adb_job(
    tx: &Sender<String>,
    key_path: Option<std::path::PathBuf>,
    session_slot: Arc<Mutex<Option<FrpAtSession>>>,
    allow_failed_probe: bool,
) {
    let Some(session) = take_at_session(&session_slot) else {
        send_line(tx, "FRP AT failed: no probed session found (run phase 1 again)");
        send_line(tx, FRP_AT_SESSION_LOST);
        return;
    };
    let port_name = session.port_name().to_string();
    let mut session = Some(session);
    send_line(tx, &format!("modem port: {port_name}"));
    // Sin FrpAtSession::open() y sin probe_test_mode() en la
    // primera ronda: esta es la sesión de la fase 1, con el
    // puerto ya abierto y el sondeo ya hecho; el *#0*# manual ya
    // ocurrió en el teléfono entre las dos fases.
    send_line(
        tx,
        &format!(
            "{FRP_AT_WAITING_FOR_ADB}check the phone screen and tap Allow on the USB debugging dialog. If it does not appear, unplug the cable and plug it back in."
        ),
    );
    let mut rounds = RapidRounds::new();
    let mut adb_device = None;
    while let Some(round) = rounds.next_round() {
        send_line(
            tx,
            &format!("rapid mode: round {round}/{RAPID_ROUNDS_MAX} — sending the enable-ADB sequence"),
        );
        match rapid_round(tx, &mut session, &port_name, round, allow_failed_probe) {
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
    }
    // A partir de aquí la sesión YA NO se devuelve al hueco en
    // ningún camino: la fase 2 terminó y el puerto se cierra al
    // soltarla; el bypass va por ADB, no por el módem.
    drop(session.take());
    send_line(
        tx,
        &format!(
            "rapid mode finished: {} of {} rounds used",
            rounds.done(),
            RAPID_ROUNDS_MAX
        ),
    );
    let Some(device) = adb_device else {
        // Caso (a): no hay interfaz ADB en el bus — el teléfono
        // no expuso el ADB. Revisar *#0*# y las respuestas AT
        // de arriba. Si `adb devices` (platform-tools) sí lo ve,
        // esta app no está viendo la interfaz (clasificación /
        // driver): eso es el caso (b) y lo diría el intento de
        // conexión, que aquí ni llega a ocurrir.
        send_line(
            tx,
            "no ADB device appeared: no ADB interface (ff:42:01) was seen on the bus — the phone did not expose ADB. Check *#0*# was entered and the AT replies above; if `adb devices` (platform-tools) does see it, this app is not seeing the interface (mode detection / driver).",
        );
        send_line(tx, FRP_AT_SESSION_LOST);
        return;
    };
    send_line(
        tx,
        &format!(
            "{FRP_AT_ADB_FOUND}{} (classified as {})",
            device.display(),
            device.mode.label()
        ),
    );
    send_line(tx, FRP_AT_PHASE2_OK);
    let Some(mut connection) = connect_adb_in_job(tx, &device, &key_path) else {
        // Caso (b): hay interfaz ADB pero no se puede abrir o
        // conectar — connect_adb_in_job ya registró el error y
        // la pista (clasificación o driver WinUSB/Zadig).
        send_line(tx, FRP_AT_SESSION_LOST);
        return;
    };
    match run_manual_frp_bypass(&mut connection) {
        Ok(report) => {
            send_block(tx, &report.display());
            send_line(tx, FRP_AT_BYPASS_OK);
            // Bypass entregado: la sesión ya se soltó arriba
            // (el equipo reinicia); no se devuelve al hueco.
        }
        Err(error) => {
            send_line(tx, &format!("manual FRP bypass failed: {error}"));
            send_line(tx, FRP_AT_SESSION_LOST);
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
    tx: &Sender<String>,
    session: &mut Option<FrpAtSession>,
    port_name: &str,
    round: u8,
    allow_failed_probe: bool,
) -> RapidRoundOutcome {
    let Some(mut current) = session.take() else {
        // Sin sesión viva: reabrir UNA vez en esta ronda.
        return reopen_round(tx, session, port_name, round, allow_failed_probe);
    };
    match current.enable_adb() {
        Ok(report) => {
            send_line(tx, &format!("round {round}: enable-ADB report:"));
            send_block(tx, &report.display());
            if !report.all_succeeded() {
                send_line(
                    tx,
                    &format!("round {round}: some AT commands failed — ADB may not be enabled yet, continuing with the next round"),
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
            reopen_round(tx, session, port_name, round, allow_failed_probe)
        }
    }
}

/// Intento de reapertura de UNA ronda: reabre el puerto por
/// nombre, vuelve a sondear y manda enable_adb() sobre la sesión
/// nueva (ver reopen_probe_enable). Si algo falla, la sesión
/// queda vacía y la ronda siguiente lo vuelve a intentar — una
/// reapertura por ronda, con el tope de rondas del modo rápido.
fn reopen_round(
    tx: &Sender<String>,
    session: &mut Option<FrpAtSession>,
    port_name: &str,
    round: u8,
    allow_failed_probe: bool,
) -> RapidRoundOutcome {
    match reopen_probe_enable(tx, port_name, allow_failed_probe) {
        Some((report, new_session)) => {
            send_line(
                tx,
                &format!("round {round}: enable-ADB report (reopened port):"),
            );
            send_block(tx, &report.display());
            if !report.all_succeeded() {
                send_line(
                    tx,
                    &format!("round {round}: some AT commands failed on the reopened port — ADB may not be enabled yet, continuing with the next round"),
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
        if let Some(device) = find_devices_with_adb_interface().into_iter().next() {
            return Some(device);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Reapertura del puerto en una ronda del modo rápido: reabre el
/// puerto por nombre (con respaldo sin comprobar: el nombre ya
/// se validó como módem Samsung en la fase 1), vuelve a sondear
/// y manda enable_adb() sobre la sesión nueva — la guarda de
/// enable_adb() exige el sondeo previo por sesión, así que la
/// sesión nueva necesita su propio sondeo. Devuelve None (tras
/// registrar el motivo) si algo falla: la ronda siguiente lo
/// vuelve a intentar, una reapertura por ronda.
///
/// `allow_failed_probe`: true solo en el camino "Continuar
/// igualmente" (el usuario aceptó correr sin modo de prueba
/// confirmado): si el nuevo sondeo contesta ERROR pero el
/// transporte va bien, se registra el aviso y se manda la
/// secuencia igualmente. En false (camino normal), un sondeo
/// con ERROR no manda la secuencia: se aborta la reapertura y
/// la ronda siguiente lo reintenta.
fn reopen_probe_enable(
    tx: &Sender<String>,
    port_name: &str,
    allow_failed_probe: bool,
) -> Option<(EnableAdbReport, FrpAtSession)> {
    let mut session = match FrpAtSession::open_named(port_name)
        .or_else(|_| FrpAtSession::open_named_unchecked(port_name))
    {
        Ok(session) => session,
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
            if !result.success {
                if allow_failed_probe {
                    send_line(
                        tx,
                        "test mode not detected on the reopened port: continuing anyway, as the user chose",
                    );
                } else {
                    send_line(
                        tx,
                        "test mode not detected on the reopened port: enter *#0*# on the phone and repeat phase 1",
                    );
                    return None;
                }
            }
        }
        Err(error) => {
            send_line(tx, &format!("test mode probe failed on the retry: {error}"));
            return None;
        }
    }
    match session.enable_adb() {
        Ok(report) => Some((report, session)),
        Err(error) => {
            send_line(tx, &format!("enable ADB failed on the retry: {error}"));
            None
        }
    }
}

/// Trabajo del job del botón "Ejecutar bypass por ADB" (hilo de
/// trabajo, nunca UI): conecta por ADB al equipo detectado en
/// vivo y corre el bypass manual por settings. Sin sesión AT:
/// el ADB ya está activo y el módem no pinta nada aquí. Si la
/// conexión se niega, connect_adb_in_job registra el error y la
/// pista (clasificación WrongMode o driver WinUSB/Zadig).
fn frp_at_adb_bypass_job(
    tx: &Sender<String>,
    device: UsbDevice,
    key_path: Option<std::path::PathBuf>,
) {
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
    let Some(mut connection) = connect_adb_in_job(tx, &device, &key_path) else {
        return;
    };
    match run_manual_frp_bypass(&mut connection) {
        Ok(report) => {
            send_block(tx, &report.display());
            send_line(tx, FRP_AT_BYPASS_OK);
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
    egui::CollapsingHeader::new("Notes: what is verified and what is not")
        .show(ui, |ui| {
            ui.label(FRP14_NOTES);
        });
    ui.label(app.frp_state.attempts.display());
    if app.frp_state.attempts.attempts_left() == 0 {
        ui.colored_label(
            egui::Color32::LIGHT_RED,
            "Attempt limit reached: 3 attempts per device per day; try again tomorrow.",
        );
    }
    if app.frp_state.guide.diagnostic_failed() {
        ui.colored_label(
            egui::Color32::LIGHT_RED,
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
                egui::Color32::YELLOW,
                format!("GO/NO-GO diagnostic (step {}):", index + 1),
            );
        }
        ui.horizontal(|ui| {
            let busy = app.is_busy();
            if ui
                .add_enabled(!busy, egui::Button::new("[x] done"))
                .clicked()
            {
                app.frp_state.guide.mark(id, Frp14StepStatus::Done);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("[!] failed"))
                .clicked()
            {
                app.frp_state.guide.mark(id, Frp14StepStatus::Failed);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("[-] skip"))
                .clicked()
            {
                app.frp_state.guide.mark(id, Frp14StepStatus::Skipped);
            }
            ui.label(summary);
        });
        egui::CollapsingHeader::new(format!("Instructions: step {}", index + 1)).show(ui, |ui| {
            ui.label(instructions);
            if let Some(uncertainty) = uncertainty {
                ui.colored_label(
                    egui::Color32::YELLOW,
                    format!("Not verified: {uncertainty}"),
                );
            }
        });
    }
    ui.separator();
    ui.label("ADB half (needs USB debugging already enabled, e.g. by step 8):");
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Check Android version"))
            .clicked()
        {
            match selected_adb_device(app) {
                Ok(device) => {
                    let key_path = app.key_path.clone();
                    app.spawn_job("FRP 14/15 probe version", JobOutput::Frp14, move |tx| {
                        frp14_probe_version_job(&tx, device, key_path);
                    });
                }
                Err(message) => app.log_line(message),
            }
        }
        // El bypass por ADB se anota ANTES de la mitad ADB
        // (máximo 3 por equipo y día), como en menu.rs.
        let bypass_blocked =
            app.frp_state.guide.diagnostic_failed() || app.frp_state.attempts.attempts_left() == 0;
        if ui
            .add_enabled(!busy && !bypass_blocked, egui::Button::new("Run ADB bypass"))
            .clicked()
        {
            match selected_adb_device(app) {
                Ok(device) => match app.frp_state.attempts.record_attempt() {
                    Ok(()) => {
                        let key_path = app.key_path.clone();
                        app.spawn_job("FRP 14/15 ADB bypass", JobOutput::Frp14, move |tx| {
                            frp14_adb_bypass_job(&tx, device, key_path);
                        });
                    }
                    Err(message) => app.log_line(message),
                },
                Err(message) => app.log_line(message),
            }
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Verify setup flags"))
            .clicked()
        {
            match selected_adb_device(app) {
                Ok(device) => {
                    let key_path = app.key_path.clone();
                    app.spawn_job("FRP 14/15 verify flags", JobOutput::Frp14, move |tx| {
                        frp14_verify_flags_job(&tx, device, key_path);
                    });
                }
                Err(message) => app.log_line(message),
            }
        }
    });
    ui.label("After the bypass reboots the device, reconnect it over ADB and press \"Verify setup flags\": that readback is the only real confirmation.");
    show_output(ui, &app.frp_state.frp14_output, app.is_busy());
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
fn frp14_probe_version_job(
    tx: &Sender<String>,
    device: UsbDevice,
    key_path: Option<std::path::PathBuf>,
) {
    let Some(mut connection) = connect_adb_in_job(tx, &device, &key_path) else {
        return;
    };
    match probe_android_version(&mut connection) {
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
fn frp14_adb_bypass_job(
    tx: &Sender<String>,
    device: UsbDevice,
    key_path: Option<std::path::PathBuf>,
) {
    let Some(mut connection) = connect_adb_in_job(tx, &device, &key_path) else {
        return;
    };
    match run_frp14_adb_bypass(&mut connection) {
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
fn frp14_verify_flags_job(
    tx: &Sender<String>,
    device: UsbDevice,
    key_path: Option<std::path::PathBuf>,
) {
    let Some(mut connection) = connect_adb_in_job(tx, &device, &key_path) else {
        return;
    };
    match verify_setup_flags(&mut connection) {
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
        assert_eq!(seen, (1..=RAPID_ROUNDS_MAX).collect::<Vec<u8>>());
        assert_eq!(rounds.done(), RAPID_ROUNDS_MAX);
        assert_eq!(rounds.next_round(), None);
        assert_eq!(rounds.done(), RAPID_ROUNDS_MAX);
    }

    #[test]
    fn rapid_rounds_cap_is_fifteen() {
        // El tope es explícito y visible ("Ronda X/15"): si el
        // coordinador lo unifica con frp/mod.rs, este test marca
        // el cambio.
        assert_eq!(RAPID_ROUNDS_MAX, 15);
    }

    #[test]
    fn phase1_ok_still_reaches_probed() {
        let mut state = FrpState::default();
        note_frp_at_line(&mut state, "[frp-at] phase 1 OK: probe answered on COM3");
        assert_eq!(state.at_phase, FrpAtPhase::Probed);
        assert_eq!(state.at_port, "COM3");
    }

    #[test]
    fn probe_failed_sentinel_keeps_phase_and_port() {
        let mut state = FrpState::default();
        note_frp_at_line(&mut state, "[frp-at] phase 1 probe failed: COM3");
        assert_eq!(state.at_phase, FrpAtPhase::ProbeFailed);
        assert_eq!(state.at_port, "COM3");
    }

    #[test]
    fn probe_failed_does_not_clear_a_previous_port() {
        // El centinela trae el puerto: si la fase 1 sondeó en
        // COM150, el panel lo muestra en ProbeFailed.
        let mut state = FrpState::default();
        note_frp_at_line(&mut state, "[frp-at] phase 1 probe failed: COM150");
        assert_eq!(state.at_port, "COM150");
    }

    #[test]
    fn waiting_for_adb_sentinel_shows_and_clears_the_banner() {
        let mut state = FrpState::default();
        assert!(!state.at_waiting_for_adb);
        note_frp_at_line(
            &mut state,
            "[frp-at] waiting for ADB: check the phone screen",
        );
        assert!(state.at_waiting_for_adb);
        note_frp_at_line(&mut state, "[frp-at] ADB found: device (classified as ADB)");
        assert!(!state.at_waiting_for_adb);
    }

    #[test]
    fn phase2_ok_clears_the_waiting_banner() {
        let mut state = FrpState::default();
        note_frp_at_line(&mut state, "[frp-at] waiting for ADB: check the phone screen");
        assert!(state.at_waiting_for_adb);
        note_frp_at_line(&mut state, FRP_AT_PHASE2_OK);
        assert!(!state.at_waiting_for_adb);
        assert_eq!(state.at_phase, FrpAtPhase::AdbEnabled);
    }

    #[test]
    fn session_lost_clears_the_waiting_banner_and_resets() {
        let mut state = FrpState::default();
        state.at_phase = FrpAtPhase::Probed;
        state.at_port = "COM3".to_string();
        state.at_waiting_for_adb = true;
        note_frp_at_line(&mut state, FRP_AT_SESSION_LOST);
        assert!(!state.at_waiting_for_adb);
        assert_eq!(state.at_phase, FrpAtPhase::Idle);
        assert!(state.at_port.is_empty());
    }

    #[test]
    fn bypass_ok_clears_the_waiting_banner() {
        let mut state = FrpState::default();
        state.at_waiting_for_adb = true;
        note_frp_at_line(&mut state, FRP_AT_BYPASS_OK);
        assert!(!state.at_waiting_for_adb);
        assert_eq!(state.at_phase, FrpAtPhase::BypassDone);
    }

    #[test]
    fn unrelated_lines_do_not_change_the_phase() {
        let mut state = FrpState::default();
        state.at_phase = FrpAtPhase::ProbeFailed;
        state.at_port = "COM3".to_string();
        note_frp_at_line(&mut state, "round 1: enable-ADB report:");
        note_frp_at_line(&mut state, "rapid mode finished: 3 of 15 rounds used");
        assert_eq!(state.at_phase, FrpAtPhase::ProbeFailed);
        assert_eq!(state.at_port, "COM3");
    }

}
