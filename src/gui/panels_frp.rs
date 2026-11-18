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
// La sesión AT vive ENTRE fases: no se puede guardar en
// FrpState como FrpAtSession a secas, porque cada fase corre
// en su propio hilo de trabajo (spawn_job) y la sesión tiene
// que moverse entre hilos. Por eso FrpState guarda un
// Arc<Mutex<Option<FrpAtSession>>>: el job de la fase 1 abre
// el puerto, sondea y DEJA la sesión en ese hueco; el job de
// la fase 2 la SACA de ahí y llama a enable_adb() sobre esa
// misma sesión ya sondeada, sin reabrir el puerto ni volver
// a sondear. El puerto serie queda abierto entre fases (es
// lo que se quiere: el *#0*# manual ocurre entre medias y
// el equipo sigue en modo módem). El Mutex solo se bloquea
// para sacar o guardar la sesión, nunca durante la E/S
// serie: mientras un job usa la sesión, el hueco está vacío
// y nadie más puede tocarla.

use std::sync::{Arc, Mutex, mpsc::Sender};
use std::time::Duration;

use eframe::egui;

use crate::adb::{AdbAuthOptions, AdbConnection, find_adb_devices};
use crate::adb::auth::AdbKey;
use crate::core::device_info::read_at_info;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::samsung::frp::{FrpAtSession, run_manual_frp_bypass};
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
    /// La fase 2 mandó la secuencia AT que activa ADB.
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
    /// Sesión AT viva entre fases (ver la cabecera del
    /// fichero): la fase 1 la deja aquí ya sondeada y la fase
    /// 2 la saca de aquí. Vacío fuera del flujo o mientras
    /// un job la está usando. Soltar la sesión cierra el
    /// puerto (RAII de serialport).
    pub at_session: Arc<Mutex<Option<FrpAtSession>>>,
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
            None
        }
    }
}

/// FRP Samsung por AT, en DOS fases porque el paso manual *#0*#
/// es del usuario, en el teléfono.
///
/// Fase 1: abre el puerto módem (el equipo debe estar ya en modo
/// módem), sondea el modo de test (AT+KSTRINGB=0,3) y DEJA la
/// sesión abierta y guardada en FrpState::at_session. Si contesta,
/// el panel muestra la instrucción de entrar *#0*# en el
/// marcador de emergencia.
///
/// Fase 2: tras el *#0*#, SACA esa misma sesión del hueco y
/// manda la secuencia AT que activa ADB con enable_adb(), sin
/// reabrir el puerto ni volver a sondear (la guarda de
/// enable_adb() ya está satisfecha: es la misma sesión que la
/// fase 1 sondeó). Después espera al equipo por ADB (hasta 60 s)
/// y corre el bypass manual por settings. Cada fase muestra su
/// informe en el panel y el log. No escribe flash: solo comandos
/// AT y de settings.
pub fn show_frp_at(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("FRP Samsung (AT commands)");
    ui.label("The device must already expose its modem/AT port (modem mode). Tested by the original authors on Android 13.");
    // El avance de fase lo hace GuiApp al recibir cada línea del
    // job (note_frp_at_line): aquí solo se lee at_phase.
    match app.frp_state.at_phase {
        FrpAtPhase::Idle => {
            ui.label("Phase 1: probe the test mode on the modem port.");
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
            ui.colored_label(
                egui::Color32::LIGHT_GREEN,
                format!(
                    "Phase 1 OK: modem port {} answered the test-mode probe.",
                    app.frp_state.at_port
                ),
            );
            ui.label("Now enter *#0*# in the emergency dialer on the phone, then press the button below.");
            let busy = app.is_busy();
            if ui
                .add_enabled(!busy, egui::Button::new("I already entered *#0*#"))
                .clicked()
            {
                let key_path = app.key_path.clone();
                let session_slot = app.frp_state.at_session.clone();
                app.spawn_job("FRP AT enable ADB + bypass", JobOutput::FrpAt, move |tx| {
                    frp_at_enable_adb_job(&tx, key_path, session_slot);
                });
            }
            if ui.button("Restart from phase 1").clicked() {
                reset_frp_at(app);
            }
        }
        FrpAtPhase::AdbEnabled => {
            ui.colored_label(
                egui::Color32::LIGHT_GREEN,
                "Phase 2 OK: the AT sequence was sent and ADB should be enabled.",
            );
            ui.label("If the manual bypass did not run yet, press \"I already entered *#0*#\" again to retry phase 2.");
            // El reintento reusa la sesión guardada: el job de
            // la fase 2 la devuelve al hueco cuando el fallo
            // no es de transporte, así que no hace falta
            // reabrir el puerto ni volver a sondear.
            let busy = app.is_busy();
            if ui
                .add_enabled(!busy, egui::Button::new("Retry phase 2"))
                .clicked()
            {
                app.frp_state.at_phase = FrpAtPhase::Probed;
            }
            if ui.button("Restart from phase 1").clicked() {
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
    show_output(ui, &app.frp_state.at_output, app.is_busy());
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
    } else if line.starts_with(FRP_AT_PHASE2_OK) {
        state.at_phase = FrpAtPhase::AdbEnabled;
    } else if line.starts_with(FRP_AT_BYPASS_OK) {
        state.at_phase = FrpAtPhase::BypassDone;
    } else if line.starts_with(FRP_AT_SESSION_LOST) {
        // La sesión murió o no estaba: vuelta a Idle y
        // cierre por si quedó algo en el hueco.
        state.at_phase = FrpAtPhase::Idle;
        state.at_port.clear();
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
    match session.probe_test_mode() {
        Ok(result) => send_line(tx, &result.display()),
        Err(error) => {
            // Fallo de transporte: la sesión se suelta al
            // salir y su puerto se cierra; no se guarda nada.
            send_line(tx, &format!("test mode probe failed: {error}"));
            return;
        }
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
/// la sondeada). Después espera al equipo por ADB (hasta 60 s)
/// y corre el bypass manual por settings. Espejo de la segunda
/// mitad de main.rs::probe_samsung_frp.
///
/// Destino de la sesión al salir del job: se DEVUELVE al hueco
/// cuando el fallo no es de transporte (comandos AT con
/// respuesta ERROR, sin equipo por ADB, bypass fallido), para
/// que "Retry phase 2" pueda reintentarlo sin reabrir nada;
/// se SUELTA (puerto cerrado) si el transporte falló — la
/// sesión ya no sirve — o si el bypass se entregó (el equipo
/// reinicia y el puerto desaparece).
fn frp_at_enable_adb_job(
    tx: &Sender<String>,
    key_path: Option<std::path::PathBuf>,
    session_slot: Arc<Mutex<Option<FrpAtSession>>>,
) {
    let Some(mut session) = take_at_session(&session_slot) else {
        send_line(tx, "FRP AT failed: no probed session found (run phase 1 again)");
        send_line(tx, FRP_AT_SESSION_LOST);
        return;
    };
    send_line(tx, &format!("modem port: {}", session.port_name()));
    // Sin FrpAtSession::open() y sin probe_test_mode(): esta es
    // la sesión de la fase 1, con el puerto ya abierto y el
    // sondeo ya hecho; el *#0*# manual ya ocurrió en el
    // teléfono entre las dos fases.
    match session.enable_adb() {
        Ok(report) => {
            send_line(tx, "enable-ADB report:");
            send_block(tx, &report.display());
            if !report.all_succeeded() {
                send_line(tx, "some AT commands failed — ADB may not be enabled");
                store_at_session(&session_slot, session);
                return;
            }
        }
        Err(error) => {
            // Fallo de transporte (puerto cerrado,
            // desconexión): la sesión se suelta al salir y su
            // puerto se cierra; el panel vuelve a Idle.
            send_line(tx, &format!("enable ADB failed: {error}"));
            send_line(tx, FRP_AT_SESSION_LOST);
            return;
        }
    }
    send_line(tx, FRP_AT_PHASE2_OK);
    // Espera a que el equipo aparezca por ADB (hasta 60 s) y
    // corre el bypass manual por settings con la conexión ADB.
    send_line(tx, "waiting for the device to appear over ADB...");
    let mut adb_device = None;
    for _ in 0..30 {
        if let Some(device) = find_adb_devices().into_iter().next() {
            adb_device = Some(device);
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    let Some(device) = adb_device else {
        send_line(
            tx,
            "no ADB device appeared (unplug/replug the USB cable and retry)",
        );
        store_at_session(&session_slot, session);
        return;
    };
    let Some(mut connection) = connect_adb_in_job(tx, &device, &key_path) else {
        store_at_session(&session_slot, session);
        return;
    };
    match run_manual_frp_bypass(&mut connection) {
        Ok(report) => {
            send_block(tx, &report.display());
            send_line(tx, FRP_AT_BYPASS_OK);
            // Bypass entregado: la sesión se suelta al salir
            // (el equipo reinicia); no se devuelve al hueco.
        }
        Err(error) => {
            send_line(tx, &format!("manual FRP bypass failed: {error}"));
            store_at_session(&session_slot, session);
        }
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
