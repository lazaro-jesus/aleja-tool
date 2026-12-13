#![cfg_attr(windows, windows_subsystem = "windows")]
// main.rs — punto de entrada del binario aleja-tool
// (Cargo.toml lo declara con [[bin]] path = "src/main.rs")
// y los módulos viven en src/, en carpetas por funcionalidad:
//   core/ (usb_monitor, bulk_channel, device, gpt),
//   device_info/ (lectores por modo: ADB, Fastboot, MTP,
//   Samsung, AT, Download/Odin, EDL, Spreadtrum, MTK),
//   adb/ (CLI + assets en disco), fastboot/ (CLI), samsung/ (mod, mtp, odin,
//   frp, transport), qualcomm/ (mod, sahara, firehose, transport),
//   spreadtrum/ (mod, protocol, transport, commands), mtk/ (mod, da/), xiaomi/ (mod, bootloader), menu.rs.
//
// Al arrancar lista lo conectado (VID/PID y modo) y abre el menú
// interactivo de consola (menu.rs, con flechas y Enter): listar
// equipos, información por modo, shell/reboot ADB y Fastboot,
// MTP, PIT, Sahara, Spreadtrum,
// BROM y DA, FRP Samsung por AT, y el modo automático de
// vigilancia. En Windows el binario es de subsistema GUI: doble
// clic desde el Explorador abre la GUI directa, y desde una
// terminal (cmd/PowerShell) se anexa a esa consola y sale el
// menú (ver console_startup en este fichero).
//   cargo run -- --frp    salta directo al flujo FRP de Samsung.
//   cargo run -- --gui    abre la interfaz gráfica (egui/eframe).
//   cargo run -- --watch  salta directo al modo automático:
//                        vigila y prueba cada equipo al conectar
//                        (ADB/Fastboot por platform-tools, MTP, Download,
//                        EDL, Spreadtrum y MTK con DA del catálogo
//                        embebido (o el fichero elegido por el usuario)).

mod adb;
mod core;
mod device_info;
mod fastboot;
mod gui;
mod huawei;
mod iphone;
mod menu;
mod mtk;
mod navigation;
mod qualcomm;
mod samsung;
mod spreadtrum;
mod xiaomi;

use std::thread;
use std::time::Duration;

// `clog!` (core/file_log.rs, #[macro_export]) vive en la
// raíz del crate y se usa sin importar en este fichero;
// menu.rs sí lo importa con `use crate::clog;`.

use adb::transport::{open_adb_shell, AdbShell};
use core::bulk_channel::ChannelError;
use core::port_wait::PortAppearance;
use core::usb_monitor::{
    find_device_info, format_table, list_devices, spawn_usb_watcher, DeviceMode, UsbDevice,
    UsbEvent,
};
use device_info::{
    read_adb_info, read_at_info, read_edl_info, read_fastboot_info, read_mtk_info, read_odin_info,
    read_samsung_device_info, read_samsung_mtp_info, read_spd_info,
};
use fastboot::FastbootCli;
use mtk::da_chain::{run_da_chain_preconnected, ChainLang};
use mtk::{open_mtk_brom, MtkBromSession};
use qualcomm::SaharaSession;
use samsung::frp::{
    adb_connect_hint, find_devices_with_adb_interface, run_manual_frp_bypass, AtStatus,
    FrpAtSession, MAX_ENABLE_ADB_ROUNDS,
};
use samsung::{MtpSession, OdinOpener, MTP_PARENT_ROOT};
use spreadtrum::SpdSession;

/// Arranque en Windows (solo cfg(windows); en Linux este módulo
/// no existe y main() sigue el camino de siempre).
///
/// El binario es de subsistema GUI en Windows (ver el atributo
/// #![cfg_attr(...)] al inicio de este fichero), así que al
/// lanzarlo no se crea ninguna consola: hay que anexarse a la
/// del proceso padre o crear una, ANTES de cualquier uso de
/// stdin/stdout — los handles de stdio de Rust se resuelven en
/// el primer uso, y si se imprime antes del attach la consola
/// no se conecta.
///
/// Comportamiento conocido de Windows: un binario de subsistema
/// GUI lanzado desde cmd no bloquea el prompt (cmd vuelve
/// enseguida); el menú sigue funcionando en la consola anexada,
/// solo que el prompt queda libre mientras el programa corre.
#[cfg(windows)]
mod console_startup {
    use std::fs::OpenOptions;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Console::{
        AllocConsole, AttachConsole, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    /// Intenta anexarse a la consola del proceso padre (cmd /
    /// PowerShell). Si lo consigue, reabre CONIN$/CONOUT$ y
    /// reasigna los handles estándar, y devuelve true. Si no
    /// hay consola padre (doble clic desde el Explorador),
    /// devuelve false.
    pub fn attach_parent_console() -> bool {
        // AttachConsole devuelve distinto de cero si se anexó.
        if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
            return false;
        }
        reopen_standard_handles();
        true
    }

    /// Para los modos de consola (--frp / --watch): anexa la
    /// consola del padre si la hay; si no, crea una ventana de
    /// consola nueva con AllocConsole. Si también falla (p. ej.
    /// el proceso ya tiene consola), se sigue sin consola: los
    /// println se pierden, pero el modo corre igual.
    pub fn ensure_console() {
        if attach_parent_console() {
            return;
        }
        if unsafe { AllocConsole() } != 0 {
            reopen_standard_handles();
        }
    }

    /// Reabre CONIN$/CONOUT$ y los pone como handles estándar
    /// con SetStdHandle: es lo que conecta de verdad stdin /
    /// stdout / stderr con la consola anexada o creada. Los
    /// File se olvidan a propósito (mem::forget): el handle
    /// pasa a ser del proceso y cerrarlo al salir del ámbito
    /// dejaría los handles estándar colgando.
    fn reopen_standard_handles() {
        if let Ok(stdin) = OpenOptions::new().read(true).write(true).open("CONIN$") {
            unsafe { SetStdHandle(STD_INPUT_HANDLE, stdin.as_raw_handle() as HANDLE) };
            std::mem::forget(stdin);
        }
        if let Ok(stdout) = OpenOptions::new().read(true).write(true).open("CONOUT$") {
            unsafe { SetStdHandle(STD_OUTPUT_HANDLE, stdout.as_raw_handle() as HANDLE) };
            std::mem::forget(stdout);
        }
        if let Ok(stderr) = OpenOptions::new().read(true).write(true).open("CONOUT$") {
            unsafe { SetStdHandle(STD_ERROR_HANDLE, stderr.as_raw_handle() as HANDLE) };
            std::mem::forget(stderr);
        }
    }
}

fn main() {
    // Registro persistente en archivo (core/file_log.rs):
    // se inicializa UNA vez aquí, antes de despachar a GUI
    // o consola (los dos modos son excluyentes y comparten
    // el mismo archivo de sesión). Si no se puede crear,
    // el programa sigue sin registro en archivo.
    crate::core::file_log::init_global_file_log();
    // Arranque en Windows (ver console_startup): decide GUI o
    // consola ANTES de cualquier uso de stdin/stdout. En Linux
    // este bloque no existe y se sigue el camino de siempre.
    //   --gui            -> GUI directa, sin consola.
    //   --frp / --watch  -> consola: anexa la del padre o crea
    //                       una nueva, y sigue con el modo pedido.
    //   sin argumentos   -> si hay consola padre (terminal),
    //                       menú de consola; si no (doble clic
    //                       desde el Explorador), GUI directa.
    #[cfg(windows)]
    let args: Vec<String> = std::env::args().collect();
    #[cfg(windows)]
    let has_flag = |flag: &str| args.iter().any(|arg| arg == flag);
    #[cfg(windows)]
    {
        if has_flag("--gui") {
            crate::gui::run_gui();
            crate::core::file_log::flush_global_file_log();
            return;
        }
        if has_flag("--frp") || has_flag("--watch") {
            console_startup::ensure_console();
        } else if !console_startup::attach_parent_console() {
            crate::gui::run_gui();
            crate::core::file_log::flush_global_file_log();
            return;
        }
        // Con consola padre: se sigue al menú de consola de abajo.
    }

    // Lista inicial: VID/PID y modo de todo lo conectado ahora mismo.
    let devices = list_devices();
    clog!("Connected USB devices ({}):", devices.len());
    clog!("{}", format_table(&devices));

    // --frp: bypass FRP de Samsung por comandos AT (puerto módem) y
    // luego por ADB; sale al terminar, no vigila.
    if std::env::args().any(|arg| arg == "--frp") {
        probe_samsung_frp();
        crate::core::file_log::flush_global_file_log();
        return;
    }

    // --watch: modo automático (sin menú): vigila y prueba cada
    // equipo al conectar, como hacía main() antes del menú.
    if std::env::args().any(|arg| arg == "--watch") {
        watch_mode();
        return;
    }

    // --gui: abre la interfaz gráfica (egui/eframe, src/gui/);
    // al cerrar la ventana el programa termina (no vuelve al
    // menú de consola). La GUI no guarda la clave ADB: solo
    // recibe su ruta y cada trabajo la carga en su hilo.
    if std::env::args().any(|arg| arg == "--gui") {
        crate::gui::run_gui();
        crate::core::file_log::flush_global_file_log();
        return;
    }

    // Por defecto: menú interactivo de consola (menu.rs).
    menu::run();
    crate::core::file_log::flush_global_file_log();
}

/// Modo automático: el watcher USB compartido detecta modos y
/// platform-tools ejecuta las operaciones ADB/Fastboot.
fn watch_mode() {
    let devices = list_devices();
    clog!("Connected USB devices ({}):", devices.len());
    for device in &devices {
        clog!("  {}", device.display_detailed());
    }

    let (usb_tx, usb_rx) = std::sync::mpsc::channel();
    let _usb_handle = spawn_usb_watcher(usb_tx);

    clog!("Monitoring ADB, Fastboot, MTP, Download, EDL, Spreadtrum and MTK. Connect / disconnect a device...");
    loop {
        while let Ok(event) = usb_rx.try_recv() {
            match event {
                UsbEvent::Connected(device) => {
                    if device.mode != DeviceMode::Mtp && device.has_mtp_interface() {
                        probe_mtp(&device);
                    }
                    match device.mode {
                        DeviceMode::Adb => probe_adb_cli(&device),
                        DeviceMode::Fastboot => probe_fastboot_cli(&device),
                        DeviceMode::Mtp => probe_mtp(&device),
                        DeviceMode::DownloadMode => probe_download(&device),
                        DeviceMode::Edl => probe_edl(&device),
                        DeviceMode::Spreadtrum => probe_spreadtrum(&device),
                        DeviceMode::Preloader | DeviceMode::Brom => probe_mediatek(&device),
                        _ => {}
                    }
                }
                UsbEvent::Disconnected(id) => {
                    clog!("[-] USB DISCONNECTED {:?}", id);
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn probe_adb_cli(device: &UsbDevice) {
    clog!("[+] ADB CONNECTED {}", device.display_detailed());
    let serial = device.serial_number.clone().unwrap_or_default();
    let mut log = |line: &str| clog!("    {line}");
    match open_adb_shell(&serial, &mut log) {
        Ok(mut opened) => {
            match opened.shell.shell("getprop ro.product.model") {
                Ok(model) => clog!("    model: {}", model.trim()),
                Err(error) => clog!("    shell failed: {error}"),
            }
            match opened.shell.shell("ls -la /sdcard") {
                Ok(output) => {
                    clog!("    /sdcard:");
                    for line in output.lines().take(10) {
                        clog!("      {line}");
                    }
                }
                Err(error) => clog!("    /sdcard listing failed: {error}"),
            }
            match read_adb_info(&mut opened.shell) {
                Ok(info) => clog!("    device info:\n{}", info.display()),
                Err(error) => clog!("    device info failed: {error}"),
            }
        }
        Err(error) => clog!("    probe failed: {error}"),
    }
}

fn probe_fastboot_cli(device: &UsbDevice) {
    clog!("[+] FASTBOOT CONNECTED {}", device.display_detailed());
    let serial = device.serial_number.as_deref().unwrap_or_default();
    match FastbootCli::connect(serial) {
        Ok(mut client) => match read_fastboot_info(&mut client) {
            Ok(info) => clog!("    device info:\n{}", info.display()),
            Err(error) => clog!("    device info failed: {error}"),
        },
        Err(error) => clog!("    fastboot info open failed: {error}"),
    }
}

fn probe_mtp(device: &UsbDevice) {
    clog!("[+] MTP CONNECTED {}", device.display_detailed());
    match MtpSession::open_by_id(device.id, 1) {
        Ok(mut session) => {
            clog!("    {}", session.device_info.display());
            match session.storages() {
                Ok(storages) => {
                    for storage in &storages {
                        clog!("    {}", storage.display());
                        match session.list_objects(storage.id, MTP_PARENT_ROOT) {
                            Ok(objects) => {
                                for object in objects.iter().take(10) {
                                    clog!("      {} ({} bytes)", object.filename, object.size);
                                }
                            }
                            Err(error) => clog!("    MTP list failed: {error}"),
                        }
                    }
                }
                Err(error) => clog!("    MTP storages failed: {error}"),
            }
            // Como menu.rs y el panel Info: Samsung en MTP,
            // módem AT primero y fusión con MTP; sin módem,
            // aviso y solo MTP. El listado de arriba es aparte.
            // La sesión ya está abierta, así que el fallo de
            // driver no puede ocurrir aquí: se usa la variante
            // con sesión, sin reabrir el MTP.
            match read_samsung_mtp_info(&session) {
                Ok(info) => clog!("    device info:\n{}", info.display()),
                Err(error) => clog!("    device info failed: {error}"),
            }
            let _ = session.close();
        }
        Err(error) => {
            clog!("    MTP failed: {error}");
            // El listado MTP no puede hacerse sin sesión, pero la
            // información del equipo sí: el módem AT no necesita
            // MTP, así que se intenta igual (es el caso del log
            // real: 13 "No se pudo abrir MTP" con COM229 libre).
            match read_samsung_device_info(device) {
                Ok(info) => clog!("    device info (modem AT):\n{}", info.display()),
                Err(error) => clog!("    device info failed: {error}"),
            }
        }
    }
}

fn probe_download(device: &UsbDevice) {
    clog!("[+] DOWNLOAD CONNECTED {}", device.display_detailed());
    match OdinOpener::new().by_id(device.id).open() {
        Ok(mut session) => {
            clog!(
                "    Odin protocol v{} ({})",
                session.protocol_version,
                session.transport_description()
            );
            match read_odin_info(&mut session) {
                Ok(info) => clog!("    device info:\n{}", info.display()),
                Err(error) => clog!("    device info failed: {error}"),
            }
            let _ = session.end_session();
        }
        Err(error) => clog!("    Odin failed: {error}"),
    }
}

fn probe_edl(device: &UsbDevice) {
    clog!("[+] EDL CONNECTED {}", device.display_detailed());
    match SaharaSession::open_by_id(device.id) {
        Ok(mut session) => {
            match read_edl_info(&mut session) {
                Ok(info) => clog!("    device info:\n{}", info.display()),
                Err(error) => clog!("    device info failed: {error}"),
            }
            // El loader (programador Firehose) es específico del SoC;
            // sin él no se puede subir Firehose desde esta herramienta.
        }
        Err(error) => clog!("    Sahara failed: {error}"),
    }
}

fn probe_spreadtrum(device: &UsbDevice) {
    clog!("[+] SPREADTRUM CONNECTED {}", device.display_detailed());
    let Some(info) = find_device_info(device.id) else {
        clog!("    device not found");
        return;
    };
    match SpdSession::connect(&info) {
        Ok(session) => {
            clog!("    version: {}", session.version().unwrap_or("unknown"));
            match read_spd_info(&session) {
                Ok(info) => clog!("    device info:\n{}", info.display()),
                Err(error) => clog!("    device info failed: {error}"),
            }
            // FDL1/FDL2 salen del .pac del equipo; sin ellos no se
            // puede leer ni escribir flash desde esta herramienta.
        }
        Err(error) => clog!("    Spreadtrum failed: {error}"),
    }
}

fn probe_mediatek(device: &UsbDevice) {
    clog!("[+] MTK CONNECTED {}", device.display_detailed());
    match open_mtk_brom(PortAppearance::Usb(device.clone())) {
        Ok(mut session) => {
            match session.handshake() {
                Ok(()) => clog!("    handshake ok ({})", session.display()),
                Err(error) => {
                    clog!("    handshake failed: {error}");
                    return;
                }
            }
            let hw_code = match session.chip_info() {
                Ok(info) => {
                    clog!("    {}", info.display());
                    info.hw_code
                }
                Err(error) => {
                    clog!("    chip info failed: {error}");
                    return;
                }
            };
            match session.target_config() {
                Ok(config) if config.sla || config.daa => {
                    clog!("    locked: {}", config.display());
                }
                Ok(_) => {}
                Err(error) => clog!("    target config failed: {error}"),
            }
            match read_mtk_info(&mut session) {
                Ok(info) => clog!("    device info:\n{}", info.display()),
                Err(error) => clog!("    device info failed: {error}"),
            }
            // La DA en disco (zip) como fichero por defecto (o el
            // nombre histórico si no se encuentra).
            let da_file = crate::mtk::da::assets::default_da_path();
            if let crate::mtk::da::assets::DefaultAssetPath::Missing(name) =
                crate::mtk::da::assets::default_da_status()
            {
                clog!("Aviso: el DA por defecto no está en disco ({name}).");
            }
            probe_da(session, hw_code, &da_file);
        }
        Err(error) => clog!("    MTK failed: {error}"),
    }
}

/// Flujo DA tras el BROM (modo --watch): envoltorio fino
/// de la cadena única (`mtk::da_chain`, la misma que usan
/// la GUI y la consola). La sesión ya viene conectada:
/// probe_mediatek hizo handshake + chip_info y pasa el
/// hw_code leído, así que se usa la entrada preconectada
/// (la cadena no repite el handshake ni la lectura del
/// chip). Sin preloader (sin EMI: el setup va por
/// `send_setup_with_dram` sin blob, que sin DRAM pedida
/// mueve los mismos bytes que el `send_setup` de la copia
/// vieja) y sin auth. Emite en inglés con la sangría de 4
/// espacios de antes: cada línea es la misma que emitía la
/// copia vieja (render inglés + prefijo "    ", que solo se
/// añade cuando la línea no lo trae ya: las de display
/// traen 4 y las de partición 2, y quedan en 4 y 6 como
/// antes). Si la cadena devuelve una sesión DA2 en marcha
/// con su flash info, se termina aquí como antes (finish +
/// "DA finished"); si no, la cadena ya la terminó o la
/// apagó por dentro.
fn probe_da(session: MtkBromSession, hw_code: u16, da_path: &str) {
    let chain = run_da_chain_preconnected(
        &mut |line| {
            if line.starts_with("    ") {
                clog!("{line}");
            } else {
                clog!("    {line}");
            }
        },
        ChainLang::English,
        session,
        hw_code,
        da_path,
        "",
        "",
        "",
        false,
        None,
    );
    if let Some(mut chain) = chain {
        match chain.session.finish() {
            Ok(()) => clog!("    DA finished"),
            Err(error) => clog!("    DA finish failed: {error}"),
        }
    }
}

/// Pregunta sí/no por stdin; por defecto NO: vacío, EOF,
/// error de lectura o cualquier respuesta que no sea sí es no.
/// El prompt se escribe sin salto de línea y con flush, para
/// que se vea antes de bloquear en la lectura.
pub(crate) fn ask_yes_no(question: &str) -> bool {
    use std::io::Write;
    print!("{question} (y/N): ");
    if std::io::stdout().flush().is_err() {
        return false;
    }
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(_) => matches!(
            line.trim().to_lowercase().as_str(),
            "y" | "yes" | "s" | "si" | "sí"
        ),
        Err(_) => false,
    }
}

/// Reabre el puerto módem FRP una sola vez tras perderlo por
/// transporte (re-enumeración al activarse el ADB): primero por
/// el mismo nombre; si desapareció, el COM puede cambiar de
/// número y se busca el único candidato validado como módem
/// Samsung. Otros errores no habilitan una selección distinta.
fn reopen_frp_session(port_name: &str) -> Result<FrpAtSession, ChannelError> {
    match FrpAtSession::open_named(port_name) {
        Ok(session) => Ok(session),
        Err(ChannelError::NotFound(_)) => FrpAtSession::open(),
        Err(error) => Err(error),
    }
}

/// Flujo FRP Samsung por comandos AT (`cargo run -- --frp`): abre
/// el puerto módem, sondea el modo de test, espera a que entres
/// `*#0*#` en el marcador de emergencia, activa ADB y, cuando el
/// equipo aparece por ADB, corre el bypass manual por settings.
/// El equipo debe estar ya en modo módem (su puerto AT expuesto)
/// antes de arrancar; Android 13 es lo probado por los autores
/// originales. No escribe flash: solo comandos AT y de settings.
///
/// El modo rápido (ver `enable_adb_repeated`): la secuencia se
fn probe_samsung_frp() {
    clog!("[*] Samsung FRP (AT): the device must already expose its modem/AT port (modem mode)");
    let mut session = match FrpAtSession::open() {
        Ok(session) => session,
        Err(error) => {
            clog!("    FRP AT failed: {error}");
            return;
        }
    };
    clog!("    modem port: {}", session.port_name());
    match session.probe_test_mode() {
        Ok(result) => {
            clog!("    {}", result.display());
            if result.status != AtStatus::Success {
                clog!("    WARNING: the test-mode probe did not confirm the mode; manually verify *#0*# before continuing");
            }
        }
        Err(error) => {
            clog!("    test mode probe failed: {error}");
            return;
        }
    }
    // Información del equipo por AT antes del bypass: fabricante,
    // modelo, revisión e IMEI si el módem los da.
    match read_at_info(&mut session) {
        Ok(info) => clog!("    device info:\n{}", info.display()),
        Err(error) => clog!("    device info failed: {error}"),
    }
    clog!("    Enter *#0*# in the emergency dialer.");
    if !ask_yes_no("    Confirm that *#0*# is active and continue?") {
        clog!("    stopped: test-mode confirmation is required");
        return;
    }
    if let Err(error) = session.confirm_test_mode_by_user() {
        clog!("    test-mode confirmation failed: {error}");
        return;
    }
    // Modo rápido: rondas de la secuencia hasta que
    // aparece el ADB o se llega al tope (15). El `check_adb`
    // mira el bus por interfaz (ff:42:01), no por `mode`.
    let mut check_adb = || !find_devices_with_adb_interface().is_empty();
    let pause_between_rounds = Duration::from_secs(1);
    let mut on_round = |round: u8| {
        clog!("    Ronda {round}/{MAX_ENABLE_ADB_ROUNDS} — sending enable-ADB sequence...");
    };
    let mut report = session.enable_adb_repeated_up_to(
        MAX_ENABLE_ADB_ROUNDS,
        &mut check_adb,
        pause_between_rounds,
        &mut on_round,
    );
    let mut total_rounds = report.rounds_done;
    let mut adb_appeared = report.adb_appeared;
    if report.transport_failed && !adb_appeared {
        // El puerto se perdió a mitad (el COM desaparece un
        // momento al re-enumerar cuando se activa el ADB):
        // primero se mira si el ADB ya apareció pese al fallo
        // de transporte, y si no, se reabre UNA vez y se sigue
        // con las rondas restantes (nunca más del tope total).
        if !find_devices_with_adb_interface().is_empty() {
            adb_appeared = true;
        } else {
            let remaining = (MAX_ENABLE_ADB_ROUNDS as usize).saturating_sub(total_rounds);
            if remaining > 0 {
                let reason = report
                    .error
                    .clone()
                    .unwrap_or_else(|| "transport error".to_string());
                clog!(
                    "    modem port lost during rounds ({reason}) — reopening once and resuming with the remaining {remaining} round(s)..."
                );
                let port_name = session.port_name().to_string();
                drop(session);
                // La re-enumeración tarda un momento: se espera
                // antes de reabrir, o el puerto aún no existe.
                thread::sleep(Duration::from_secs(2));
                match reopen_frp_session(&port_name) {
                    Ok(mut new_session) => match new_session.probe_test_mode() {
                        Ok(probe) => {
                            if probe.status != AtStatus::Success {
                                clog!("    WARNING: test mode was not confirmed by the probe after reopen");
                            }
                            if let Err(error) = new_session.confirm_test_mode_by_user() {
                                clog!("    test-mode confirmation after reopen failed: {error}");
                                return;
                            }
                            let done_before = total_rounds;
                            let mut on_round_resumed = move |round: u8| {
                                clog!(
                                    "    Ronda {}/{MAX_ENABLE_ADB_ROUNDS} — sending enable-ADB sequence...",
                                    done_before + round as usize
                                );
                            };
                            let resumed = new_session.enable_adb_repeated_up_to(
                                remaining as u8,
                                &mut check_adb,
                                pause_between_rounds,
                                &mut on_round_resumed,
                            );
                            total_rounds += resumed.rounds_done;
                            if resumed.adb_appeared {
                                adb_appeared = true;
                            }
                            report = resumed;
                        }
                        Err(error) => {
                            clog!("    probe after reopen failed: {error}");
                        }
                    },
                    Err(error) => {
                        clog!("    could not reopen modem port {port_name}: {error}");
                    }
                }
            }
        }
    }
    if !adb_appeared && find_devices_with_adb_interface().is_empty() {
        clog!("    ADB was not enabled after {total_rounds} round(s)");
        clog!("    last rounds report:\n{}", report.display());
        return;
    }
    clog!("    ADB appeared after {total_rounds} round(s)");
    wait_for_adb_and_run_bypass(
        "Check *#0*# and the AT replies above; if `adb devices` (platform-tools) does see it, this app is not seeing the interface (mode detection / driver)",
    );
}

/// Espera a que el equipo aparezca por ADB (hasta 60 s) y corre
/// el bypass manual por settings con la conexión ADB. La espera
/// es POR INTERFAZ (ff:42:01), no por `mode`: un Samsung
/// compuesto se clasifica como MTP y el filtro mode==Adb no lo
/// vería aunque el ADB esté activo (ver frp/mod.rs).
/// `no_adb_hint` es la pista que se imprime si no aparece
/// ningún ADB (distinta si el método usaba *#0*# o no).
fn wait_for_adb_and_run_bypass(no_adb_hint: &str) {
    clog!("    waiting for the device to appear over ADB...");
    clog!("    Check the phone screen: tap Allow on the USB debugging authorization dialog. If the dialog does not appear, unplug the USB cable and plug it back in.");
    let mut adb_device = None;
    for _ in 0..30 {
        if let Some(device) = find_devices_with_adb_interface().into_iter().next() {
            adb_device = Some(device);
            break;
        }
        thread::sleep(Duration::from_secs(2));
    }
    let Some(device) = adb_device else {
        clog!("    no ADB device appeared: no ADB interface (ff:42:01) was seen on the bus — the phone did not expose ADB. {no_adb_hint}");
        return;
    };
    clog!(
        "    ADB interface found: {} (classified as {})",
        device.display(),
        device.mode.label()
    );
    let serial = device.serial_number.clone().unwrap_or_default();
    let mut log = |line: &str| clog!("    {line}");
    match open_adb_shell(&serial, &mut log) {
        Ok(mut opened) => {
            clog!("    ADB por adb.exe (serie {})", opened.serial);
            match run_manual_frp_bypass(&mut opened.shell) {
                Ok(report) => clog!("    {}", report.display()),
                Err(error) => clog!("    manual FRP bypass failed: {error}"),
            }
        }
        Err(error) => {
            clog!("    ADB connect failed: {error}");
            if let Some(hint) = adb_connect_hint(&error) {
                clog!("    {hint}");
            }
        }
    }
}
