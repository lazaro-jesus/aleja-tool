// Menú interactivo de consola (CMD) para la herramienta de
// desbloqueo y gestión de móviles.
//
// Selección con flechas y Enter (dialoguer 0.12.0), en DOS
// NIVELES: el menú principal lista las secciones de
// navigation.rs (General, ADB, Fastboot, Samsung, Qualcomm
// EDL, Spreadtrum, MTK, Xiaomi); elegir una abre un submenú
// con sus acciones + "Volver". Esc en el principal sale; Esc
// en un submenú vuelve al principal. Solo pregunta, elige y
// despacha: toda la lógica de cada operación vive en los
// módulos (adb/, adb/sync.rs, fastboot/, samsung/, qualcomm/,
// spreadtrum/, mtk/, xiaomi/, mtk/da/, core/device_info.rs),
// así la futura interfaz gráfica puede llamar a las mismas
// funciones. Ninguna operación cierra el programa: si algo falla
// se imprime el error y se vuelve al menú. Sin unwrap/expect/
// panic: Esc, Ctrl+C, línea vacía o equipo desconectado a mitad
// de operación solo vuelven al menú (o salen limpio si no hay
// terminal interactiva).

use dialoguer::{Input, Select};

use crate::clog;
use crate::adb::cli::{self, AdbRebootMode};
use crate::adb::test::run_adb_tests;
use crate::adb::{AdbAuthOptions, AdbConnection};
use crate::adb::auth::AdbKey;
use crate::adb::transport::{AdbShell, OpenedAdbShell, open_adb_shell};
use crate::adb::sync::SyncClient;
use crate::adb::sync2::SyncClientV2;
use crate::core::bulk_channel::ChannelError;
use crate::core::device_info::{
    read_adb_info, read_at_only_info, read_edl_info, read_fastboot_info, read_mtk_info,
    read_odin_info, read_samsung_device_info, read_spd_info,
};
use crate::fastboot::FastbootConnection;
use crate::mtk::BromSerialSession;
use crate::mtk::BromSession;
use crate::navigation::Section;
use crate::qualcomm::SaharaSession;
use crate::samsung::{MTP_PARENT_ROOT, MtpSession, OdinSession};
use crate::samsung::{
    Frp14AttemptLog, Frp14Guide, run_frp14_adb_bypass, verify_setup_flags,
};
use crate::spreadtrum::SpdSession;
use crate::core::usb_monitor::{DeviceMode, UsbDevice, find_device_info, format_table, list_devices};
use crate::xiaomi::{
    anti_rollback, device_info as xiaomi_device_info, enter_edl_via_adb,
    enter_edl_via_fastboot, is_xiaomi_device,
};

/// Bucle principal del menú. `key` es la clave RSA del host para
/// ADB (None si no se pudo cargar ni generar: las operaciones ADB
/// se intentan sin autenticar y el equipo puede rechazarlas).
pub fn run(key: Option<&AdbKey>) {
    // El dry-run se activa desde el menú principal y se pasa
    // a las operaciones de escritura que lo soportan (hoy, el
    // flasheo Odin y el borrado Spreadtrum): con dry-run, la
    // operación valida y anota el plan sin escribir nada en
    // el equipo. Nace desactivado.
    let mut dry_run = false;
    // Intentos FRP 14/15 de hoy (máximo 3 por equipo y día,
    // práctica del PRD de frp-freedom): vive en el bucle del
    // menú para que no se reinicie en cada uso.
    let mut frp14_attempts = Frp14AttemptLog::new();
    loop {
        clog!();
        clog!("================ ALEJA Tool ================");
        // Menú principal: las secciones, el toggle de dry-run
        // (global, no de ninguna sección), la GUI y Salir.
        let mut items: Vec<String> = Section::ALL
            .iter()
            .map(|section| {
                format!("{} ({} acciones)", section.label(), section.console_items().len())
            })
            .collect();
        items.push(format!(
            "Modo dry-run: {}",
            if dry_run { "ACTIVADO" } else { "desactivado" }
        ));
        items.push("Abrir interfaz gráfica (GUI)".to_string());
        items.push("Salir".to_string());
        let selection = Select::new()
            .with_prompt("Elige una sección (flechas + Enter, Esc para salir)")
            .items(&items)
            .default(0)
            .interact_opt();
        let index = match selection {
            Ok(Some(index)) => index,
            // Esc: salir limpio.
            Ok(None) => {
                clog!("Adiós.");
                return;
            }
            // Sin terminal interactiva (o Ctrl+C): salir limpio
            // en vez de quedarse en un bucle sin entrada.
            Err(_) => {
                clog!("Sin terminal interactiva, saliendo.");
                return;
            }
        };
        let section_count = Section::ALL.len();
        if index < section_count {
            // Submenú de la sección; al volver se sigue en el
            // principal, y solo se sale si no hay terminal.
            if run_section(Section::ALL[index], key, &mut dry_run, &mut frp14_attempts) {
                clog!("Sin terminal interactiva, saliendo.");
                return;
            }
        } else if index == section_count {
            dry_run = !dry_run;
            clog!(
                "Modo dry-run {}.",
                if dry_run {
                    "ACTIVADO: las operaciones de escritura validan y anotan el plan sin tocar el equipo"
                } else {
                    "desactivado: las operaciones de escritura escriben de verdad"
                }
            );
        } else if index == section_count + 1 {
            // La GUI vuelve al menú al cerrar su ventana; la
            // clave ADB no se pasa: la GUI solo recibe su ruta
            // (AdbKey::default_path) y cada trabajo la carga
            // dentro de su hilo.
            crate::gui::run_gui(AdbKey::default_path());
        } else {
            clog!("Adiós.");
            return;
        }
    }
}

/// Lo que devuelve un submenú de sección: false = volver al
/// menú principal, true = salir del programa (sin terminal
/// interactiva: no tiene sentido volver a preguntar).
fn run_section(
    section: Section,
    key: Option<&AdbKey>,
    dry_run: &mut bool,
    frp14_attempts: &mut Frp14AttemptLog,
) -> bool {
    loop {
        clog!();
        clog!("--- {} ---", section.label());
        let mut items: Vec<String> = section
            .console_items()
            .iter()
            .map(|item| item.to_string())
            .collect();
        items.push("Volver al menú principal".to_string());
        let selection = Select::new()
            .with_prompt("Elige una acción (flechas + Enter, Esc para volver)")
            .items(&items)
            .default(0)
            .interact_opt();
        let index = match selection {
            Ok(Some(index)) => index,
            // Esc: volver al menú principal.
            Ok(None) => return false,
            // Sin terminal interactiva (o Ctrl+C): salir.
            Err(_) => return true,
        };
        if index == items.len() - 1 {
            return false;
        }
        run_section_action(section, index, key, *dry_run, frp14_attempts);
    }
}

/// Despacha una acción de un submenú por (sección, índice):
/// el índice es la posición en Section::console_items(). Tras
/// la acción se vuelve al submenú (salvo Vigilar, que no
/// vuelve nunca: vigila hasta Ctrl+C).
fn run_section_action(
    section: Section,
    index: usize,
    key: Option<&AdbKey>,
    dry_run: bool,
    frp14_attempts: &mut Frp14AttemptLog,
) {
    match (section, index) {
        (Section::General, 0) => list_usb_devices(),
        (Section::General, 1) => show_device_info(key),
        // El modo automático no vuelve: vigila hasta Ctrl+C.
        (Section::General, 2) => crate::watch_mode(key),
        (Section::Adb, 0) => adb_shell(key),
        (Section::Adb, 1) => adb_shell_v2(key),
        (Section::Adb, 2) => adb_list_sdcard(key),
        (Section::Adb, 3) => adb_test(),
        (Section::Adb, 4) => adb_reboot(),
        (Section::Fastboot, 0) => fastboot_getvar(),
        (Section::Samsung, 0) => mtp_list_root(),
        (Section::Samsung, 1) => odin_dump_pit(),
        (Section::Samsung, 2) => odin_flash_lz4(dry_run),
        (Section::Samsung, 3) => crate::probe_samsung_frp(key),
        (Section::Samsung, 4) => frp14_guide(key, frp14_attempts),
        (Section::QualcommEdl, 0) => edl_sahara_hello(),
        (Section::Spreadtrum, 0) => spd_version(),
        (Section::Spreadtrum, 1) => spd_partitions(),
        (Section::Spreadtrum, 2) => spd_erase(dry_run),
        (Section::Mtk, 0) => mtk_brom_info(),
        (Section::Mtk, 1) => mtk_brom_serial_info(),
        (Section::Mtk, 2) => mtk_da_flash_info(),
        (Section::Xiaomi, 0) => xiaomi_device_info_action(),
        (Section::Xiaomi, 1) => xiaomi_anti_action(),
        (Section::Xiaomi, 2) => xiaomi_enter_edl_action(key),
        // Índice fuera de rango: no debería pasar (el submenú
        // solo ofrece los índices de console_items), pero si
        // pasa, se ignora en vez de cerrar el programa.
        _ => clog!("Acción no válida."),
    }
}

/// Elige un Xiaomi en el modo dado (VID 0x2717). Si no hay
/// ningún Xiaomi en ese modo, lo dice y devuelve None (los
/// comandos de xiaomi/ solo tienen sentido en un Xiaomi).
fn pick_xiaomi_device(mode: DeviceMode) -> Option<UsbDevice> {
    let devices: Vec<UsbDevice> = list_devices()
        .into_iter()
        .filter(|device| device.mode == mode && is_xiaomi_device(device.vendor_id))
        .collect();
    if devices.is_empty() {
        clog!("No hay ningún Xiaomi (VID 0x2717) en modo {}.", mode.label());
        return None;
    }
    pick_device(&devices)
}

/// Pregunta un texto y devuelve la respuesta recortada. Si se
/// cancela (Esc/Ctrl+C) o la lectura falla, devuelve vacío.
fn ask(prompt: &str) -> String {
    match Input::<String>::new()
        .with_prompt(prompt)
        .allow_empty(true)
        .interact_text()
    {
        Ok(text) => text.trim().to_string(),
        Err(_) => String::new(),
    }
}

/// Pregunta un texto con un valor por defecto ya escrito (Enter
/// lo acepta). Devuelve None si se cancela (Esc/Ctrl+C).
fn ask_or_cancel(prompt: &str, default: &str) -> Option<String> {
    match Input::<String>::new()
        .with_prompt(prompt)
        .with_initial_text(default)
        .allow_empty(true)
        .interact_text()
    {
        Ok(text) => {
            let text = text.trim().to_string();
            Some(if text.is_empty() {
                default.to_string()
            } else {
                text
            })
        }
        Err(_) => None,
    }
}

/// Lista los dispositivos dados y deja elegir uno con las
/// flechas. Esc o "Cancelar" no elige ninguno. Devuelve una
/// copia del equipo elegido.
fn pick_device(devices: &[UsbDevice]) -> Option<UsbDevice> {
    if devices.is_empty() {
        clog!("No hay dispositivos conectados.");
        return None;
    }
    let mut items: Vec<String> = devices
        .iter()
        .map(|device| device.display_detailed())
        .collect();
    items.push("Cancelar".to_string());
    let selection = Select::new()
        .with_prompt("Elige un dispositivo (Esc para cancelar)")
        .items(&items)
        .default(0)
        .interact_opt();
    match selection {
        Ok(Some(index)) => devices.get(index).cloned(),
        _ => None,
    }
}

/// Elige un dispositivo de un modo concreto; si no hay ninguno
/// de ese modo, lo dice y devuelve None.
fn pick_device_by_mode(mode: DeviceMode) -> Option<UsbDevice> {
    let devices: Vec<UsbDevice> = list_devices()
        .into_iter()
        .filter(|device| device.mode == mode)
        .collect();
    if devices.is_empty() {
        clog!("No hay ningún dispositivo en modo {}.", mode.label());
        return None;
    }
    pick_device(&devices)
}

/// Elige un dispositivo de cualquiera de los modos dados.
fn pick_device_by_modes(modes: &[DeviceMode]) -> Option<UsbDevice> {
    let devices: Vec<UsbDevice> = list_devices()
        .into_iter()
        .filter(|device| modes.contains(&device.mode))
        .collect();
    if devices.is_empty() {
        clog!("No hay ningún dispositivo en esos modos.");
        return None;
    }
    pick_device(&devices)
}

/// Elige un dispositivo que exponga MTP: o su modo es Mtp, o su
/// resumen trae una interfaz de clase 0x06. Un Samsung compuesto
/// AT+MTP+ADB ya no se clasifica Mtp (detect_mode prefiere el
/// ADB), pero su MTP sigue ahí y MtpSession::open_by_id lo abre
/// por id, sin mirar el modo. Sin esto, el compuesto dejaba de
/// aparecer en "MTP: listar" al reclasificarse como Adb.
fn pick_device_with_mtp() -> Option<UsbDevice> {
    let devices: Vec<UsbDevice> = list_devices()
        .into_iter()
        .filter(|device| device.mode == DeviceMode::Mtp || device.has_mtp_interface())
        .collect();
    if devices.is_empty() {
        clog!("No hay ningún dispositivo con MTP.");
        return None;
    }
    pick_device(&devices)
}

/// Abre una conexión ADB al equipo elegido: con autenticación
/// RSA si hay clave, sin ella si no. SOLO para lo que es
/// intrínsecamente USB: shell v2 (protocolo propio) y sync
/// (listar /sdcard). Todo lo demás usa la cadena completa
/// (open_adb_shell_console, abajo).
fn connect_adb(device: &UsbDevice, key: Option<&AdbKey>) -> Result<AdbConnection, ChannelError> {
    match key {
        Some(key) => AdbConnection::connect_with_auth_by_id(
            device.id,
            key,
            AdbAuthOptions::default(),
        ),
        None => AdbConnection::connect_by_id(device.id),
    }
}

/// Abre una shell ADB para el equipo elegido con la cadena
/// completa (transport::open_adb_shell): adb.exe primero
/// (embebido o instalado), USB propio de respaldo, recuperación
/// automática con kill-server/start-server + reintento. La clave
/// RSA solo la usa el USB propio (el CLI no la necesita, así
/// que None no bloquea nada). Los intentos quedan en el log.
fn open_adb_shell_console(
    device: &UsbDevice,
    key: Option<&AdbKey>,
) -> Result<OpenedAdbShell, ChannelError> {
    let serial = device.serial_number.clone().unwrap_or_default();
    let mut log = |line: &str| clog!("    {line}");
    let opened = open_adb_shell(device.id, &serial, key, &mut log)?;
    clog!(
        "ADB por {} (serie {})",
        opened.via.label(),
        opened.serial
    );
    Ok(opened)
}

/// 1. Lista lo conectado ahora mismo (VID/PID y modo).
fn list_usb_devices() {
    let devices = list_devices();
    clog!("Dispositivos USB conectados ({}):", devices.len());
    clog!("{}", format_table(&devices));
}

/// 2. Información del equipo: abre el equipo elegido con el
/// lector de su modo (ADB, Fastboot, MTP, Download, EDL,
/// Spreadtrum o BROM/Preloader) e imprime lo que se pudo leer.
fn show_device_info(key: Option<&AdbKey>) {
    let devices = list_devices();
    let Some(device) = pick_device(&devices) else {
        return;
    };
    match device.mode {
        DeviceMode::Adb => {
            match open_adb_shell_console(&device, key) {
                Ok(mut opened) => match read_adb_info(&mut opened.shell) {
                    Ok(info) => clog!("{}", info.display()),
                    Err(error) => clog!("No se pudo leer la información: {error}"),
                },
                Err(error) => clog!("No se pudo conectar por ADB: {error}"),
            }
            // Samsung compuesto AT+MTP+ADB: antes se clasificaba
            // Mtp y caía en la rama de abajo; ahora es Adb y la
            // info por ADB no trae el IMEI ni la revisión de
            // firmware, que solo salen del módem AT. Se añade esa
            // lectura (módem primero, MTP de relleno, por id y sin
            // mirar el modo) para que siga alcanzable, sin tocar
            // la de ADB.
            if device.vendor_id == 0x04e8 && device.has_mtp_interface() {
                clog!("--- Información Samsung por módem/MTP ---");
                match read_samsung_device_info(&device) {
                    Ok(info) => clog!("{}", info.display()),
                    Err(error) => {
                        clog!("No se pudo leer la información por módem/MTP: {error}")
                    }
                }
            }
        }
        DeviceMode::Fastboot => match FastbootConnection::open_by_id(device.id) {
            Ok(mut connection) => match read_fastboot_info(&mut connection) {
                Ok(info) => clog!("{}", info.display()),
                Err(error) => clog!("No se pudo leer la información: {error}"),
            },
            Err(error) => clog!("No se pudo conectar por Fastboot: {error}"),
        },
        DeviceMode::Mtp => {
            // Samsung en MTP: módem AT primero y fusión con MTP
            // (read_samsung_device_info abre lo que haga falta);
            // si el MTP no abre, la info AT sale igual con aviso.
            // El listado de archivos sigue aparte.
            match read_samsung_device_info(&device) {
                Ok(info) => clog!("{}", info.display()),
                Err(error) => clog!("No se pudo leer la información: {error}"),
            }
        }
        DeviceMode::DownloadMode => match OdinSession::begin_by_id(device.id) {
            Ok(mut session) => {
                match read_odin_info(&mut session) {
                    Ok(info) => clog!("{}", info.display()),
                    Err(error) => clog!("No se pudo leer la información: {error}"),
                }
                let _ = session.end_session();
            }
            Err(error) => clog!("No se pudo abrir Download/Odin: {error}"),
        },
        DeviceMode::Edl => match SaharaSession::open_by_id(device.id) {
            Ok(mut session) => match read_edl_info(&mut session) {
                Ok(info) => clog!("{}", info.display()),
                Err(error) => clog!("No se pudo leer la información: {error}"),
            },
            Err(error) => clog!("No se pudo abrir EDL: {error}"),
        },
        DeviceMode::Spreadtrum => {
            let Some(info) = find_device_info(device.id) else {
                clog!("El dispositivo se desconectó.");
                return;
            };
            match SpdSession::connect(&info) {
                Ok(session) => match read_spd_info(&session) {
                    Ok(info) => clog!("{}", info.display()),
                    Err(error) => clog!("No se pudo leer la información: {error}"),
                },
                Err(error) => clog!("No se pudo conectar a Spreadtrum: {error}"),
            }
        }
        DeviceMode::Preloader | DeviceMode::Brom => {
            let Some(info) = find_device_info(device.id) else {
                clog!("El dispositivo se desconectó.");
                return;
            };
            match BromSession::open(&info) {
                Ok(mut session) => {
                    if let Err(error) = session.handshake() {
                        clog!("Handshake BROM falló: {error}");
                    } else {
                        match read_mtk_info(&mut session) {
                            Ok(info) => clog!("{}", info.display()),
                            Err(error) => {
                                clog!("No se pudo leer la información: {error}")
                            }
                        }
                    }
                }
                Err(error) => clog!("No se pudo abrir BROM: {error}"),
            }
        }
        DeviceMode::Serial | DeviceMode::Unknown => match read_at_only_info() {
            // Sin lector propio: un Samsung que solo expone el
            // módem aparece como Serial, y sin interfaces legibles
            // como Unknown. Se intenta la lectura por AT.
            Ok(info) => clog!("{}", info.display()),
            Err(error) => clog!(
                "El modo {} no tiene lector de información directo. Tampoco se pudo leer por el módem AT ({}); revisa que el equipo exponga el puerto módem Samsung y que ningún programa lo tenga abierto.",
                device.mode.label(),
                error
            ),
        },
        _ => clog!(
            "El modo {} no tiene lector de información.",
            device.mode.label()
        ),
    }
}

/// 3. Shell ADB interactiva: conecta una vez y ejecuta los
/// comandos que escribas hasta dejar la línea vacía.
fn adb_shell(key: Option<&AdbKey>) {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut opened = match open_adb_shell_console(&device, key) {
        Ok(opened) => opened,
        Err(error) => {
            clog!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    clog!("Conectado a {}. Línea vacía para salir.", device.display());
    loop {
        let command = ask("shell> ");
        if command.is_empty() {
            return;
        }
        match opened.shell.shell(&command) {
            Ok(output) => clog!("{output}"),
            Err(error) => clog!("shell falló: {error}"),
        }
    }
}

/// 3. Shell ADB v2 (un solo comando): stdout y stderr por
/// separado y el exit code del equipo (Android 7+). Si el
/// equipo no anuncia shell_v2, lo dice y no intenta nada.
/// USB propio SIEMPRE (shell_v2 es una característica del
/// protocolo USB, no del CLI): no pasa por la cadena completa.
fn adb_shell_v2(key: Option<&AdbKey>) {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut connection = match connect_adb(&device, key) {
        Ok(connection) => connection,
        Err(error) => {
            clog!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    if !connection.has_feature("shell_v2") {
        clog!("El equipo no anuncia shell_v2; usa la shell v1 (sección ADB).");
        return;
    }
    let command = ask("Comando shell v2: ");
    if command.is_empty() {
        return;
    }
    match connection.shell_v2(&command) {
        Ok(result) => {
            clog!("stdout:");
            clog!("{}", result.stdout_string());
            let stderr = result.stderr_string();
            if !stderr.is_empty() {
                clog!("stderr:");
                clog!("{stderr}");
            }
            match result.exit_code {
                Some(code) => clog!("exit code: {code}"),
                None => clog!("exit code: sin respuesta del equipo"),
            }
        }
        Err(error) => clog!("shell v2 falló: {error}"),
    }
}

/// Test ADB: prueba cada método de trabajar con ADB en
/// este PC (USB propio, adb.exe embebido, adb.exe instalado,
/// kill-server/start-server + reintento, cliente 5037,
/// fastboot, estado del driver) e imprime el informe con
/// pasa/falla y motivo de cada uno. No necesita equipo: si no
/// hay ninguno, cada método lo dice y falla con su motivo.
fn adb_test() {
    let mut log = |line: &str| clog!("{line}");
    let report = run_adb_tests(&mut log);
    clog!("{}", report.display());
}

/// ADB reboot: reinicia el equipo en el modo elegido
/// (system, bootloader, recovery, download, sideload,
/// fastboot) con `adb reboot <modo>` por adb.exe (embebido
/// primero, instalado después). NUNCA por USB propio: el
/// comando es del CLI, no del protocolo. El reinicio corta la
/// conexión ADB: es el efecto buscado, no un fallo.
fn adb_reboot() {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let serial = device.serial_number.clone().unwrap_or_default();
    let labels: Vec<&str> = AdbRebootMode::ALL
        .iter()
        .map(|mode| mode.label())
        .collect();
    let selection = Select::new()
        .with_prompt("Reiniciar en modo")
        .items(&labels)
        .default(0)
        .interact_opt();
    let mode = match selection {
        Ok(Some(index)) => AdbRebootMode::ALL[index],
        // Esc o sin terminal: volver sin reiniciar nada.
        _ => return,
    };
    let Some(location) = cli::find_adb() else {
        clog!("No hay adb.exe (ni embebido ni instalado).");
        return;
    };
    clog!(
        "Reiniciando {} en modo {} (adb.exe {})...",
        device.display(),
        mode.label(),
        location.source.label()
    );
    match cli::reboot(&location.adb, &serial, mode) {
        Ok(()) => clog!("Reboot enviado: el equipo se reinicia en modo {}.", mode.label()),
        Err(error) => clog!("Reboot falló: {error}"),
    }
}

/// 4. Lista un directorio del equipo por sync (por defecto
/// /sdcard). USB propio SIEMPRE (el sync es protocolo propio):
/// no pasa por la cadena completa.
fn adb_list_sdcard(key: Option<&AdbKey>) {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut connection = match connect_adb(&device, key) {
        Ok(connection) => connection,
        Err(error) => {
            clog!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    let Some(path) = ask_or_cancel("Ruta a listar", "/sdcard") else {
        return;
    };
    // sync v2 si el equipo lo anuncia (modo/tamaño/mtime de
    // 64 bits y error por entrada); si falla, se cae a v1.
    if connection.has_feature("ls_v2") {
        match SyncClientV2::open(&mut connection) {
            Ok(mut sync) => {
                match sync.list_dir(&path) {
                    Ok(entries) => {
                        clog!("{path} ({} entradas, sync v2):", entries.len());
                        for entry in &entries {
                            let kind = if entry.is_dir() { "dir" } else { "archivo" };
                            let mark = if entry.has_error() {
                                " (error de stat)"
                            } else {
                                ""
                            };
                            clog!(
                                "  {} ({} bytes, {}){mark}",
                                entry.name, entry.size, kind
                            );
                        }
                    }
                    Err(error) => clog!("No se pudo listar {path} (sync v2): {error}"),
                }
                let _ = sync.quit();
                return;
            }
            Err(error) => clog!("sync v2 falló ({error}); probando sync v1."),
        }
    }
    match SyncClient::open(&mut connection) {
        Ok(mut sync) => {
            match sync.list_dir(&path) {
                Ok(entries) => {
                    clog!("{path} ({} entradas):", entries.len());
                    for entry in &entries {
                        let kind = if entry.is_dir() { "dir" } else { "archivo" };
                        clog!("  {} ({} bytes, {})", entry.name, entry.size, kind);
                    }
                }
                Err(error) => clog!("No se pudo listar {path}: {error}"),
            }
            let _ = sync.quit();
        }
        Err(error) => clog!("No se pudo abrir sync: {error}"),
    }; // El ; hace que el temporal del Result se suelte antes
    // que `connection` (si el match es la última expresión,
    // el temporal viviría hasta el final de la función).
}

/// 5. Fastboot getvar: una variable que escribas, o las
/// habituales si dejas la línea vacía.
fn fastboot_getvar() {
    let Some(device) = pick_device_by_mode(DeviceMode::Fastboot) else {
        return;
    };
    let mut connection = match FastbootConnection::open_by_id(device.id) {
        Ok(connection) => connection,
        Err(error) => {
            clog!("No se pudo conectar por Fastboot: {error}");
            return;
        }
    };
    let name = ask("Variable (vacío para las habituales): ");
    if name.is_empty() {
        const COMMON_VARS: &[&str] = &[
            "product",
            "version",
            "version-bootloader",
            "version-baseband",
            "serialno",
            "secure",
            "unlocked",
            "battery-voltage",
            "current-slot",
        ];
        for var in COMMON_VARS {
            match connection.get_var(var) {
                Ok(value) => clog!("  {var} = {value}"),
                Err(error) => clog!("  {var}: {error}"),
            }
        }
    } else {
        match connection.get_var(&name) {
            Ok(value) => clog!("  {name} = {value}"),
            Err(error) => clog!("  {name}: {error}"),
        }
    }
}

/// 6. MTP: información del equipo, almacenamientos y la raíz de
/// cada uno (hasta 50 objetos por almacenamiento).
fn mtp_list_root() {
    let Some(device) = pick_device_with_mtp() else {
        return;
    };
    let mut session = match MtpSession::open_by_id(device.id, 1) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir MTP: {error}");
            return;
        }
    };
    clog!("{}", session.device_info.display());
    match session.storages() {
        Ok(storages) => {
            for storage in &storages {
                clog!("  {}", storage.display());
                match session.list_objects(storage.id, MTP_PARENT_ROOT) {
                    Ok(objects) => {
                        for object in objects.iter().take(50) {
                            clog!("    {} ({} bytes)", object.filename, object.size);
                        }
                        if objects.len() > 50 {
                            clog!("    ... y {} más", objects.len() - 50);
                        }
                    }
                    Err(error) => clog!("    No se pudo listar: {error}"),
                }
            }
        }
        Err(error) => clog!("No se pudo leer los almacenamientos: {error}"),
    }
    let _ = session.close();
}

/// 7. Download/Odin: vuelca el PIT del equipo.
fn odin_dump_pit() {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let mut session = match OdinSession::begin_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir Download/Odin: {error}");
            return;
        }
    };
    clog!("Odin protocol v{}", session.protocol_version);
    match session.dump_pit() {
        Ok(pit) => clog!("{}", pit.display()),
        Err(error) => clog!("No se pudo volcar el PIT: {error}"),
    }
    let _ = session.end_session();
}

/// 7b. Download/Odin: flashea una partición desde un fichero
/// .lz4 (frame LZ4). Pide la partición (por nombre del PIT),
/// el fichero y el tamaño descomprimido esperado (vacío si no
/// se conoce; solo hace falta en el camino de descompresión en
/// el host). Si el equipo anuncia LZ4 y el frame cumple el
/// sobre, se manda comprimido y LOKE descomprime en el equipo;
/// si no, se descomprime en el host como antes. Con dry-run
/// activado solo valida y anota el plan, sin escribir en el
/// equipo. No reinicia el equipo: tras un flasheo real hay que
/// reiniciarlo a mano.
fn odin_flash_lz4(dry_run: bool) {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let mut session = match OdinSession::begin_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir Download/Odin: {error}");
            return;
        }
    };
    clog!("Odin protocol v{}", session.protocol_version);
    session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se escribe nada en el equipo.");
    }
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            clog!("No se pudo volcar el PIT: {error}");
            let _ = session.end_session();
            return;
        }
    };
    clog!("{}", pit.display());
    let name = ask("Partición a flashear (nombre del PIT, p. ej. BOOT): ");
    if name.is_empty() {
        let _ = session.end_session();
        return;
    }
    let Some(entry) = pit.find_entry(&name) else {
        clog!("No hay ninguna partición {name} en el PIT.");
        let _ = session.end_session();
        return;
    };
    let path = ask("Fichero .lz4: ");
    if path.is_empty() {
        let _ = session.end_session();
        return;
    }
    let compressed = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            clog!("No se pudo leer {path}: {error}");
            let _ = session.end_session();
            return;
        }
    };
    // Si el equipo anuncia LZ4 y el frame cumple el sobre, se
    // manda comprimido y LOKE descomprime en el equipo (sin
    // descomprimir en el host y sin pedir el tamaño esperado:
    // lo dice el frame). Si no, se descomprime en el host como
    // antes, y ahí sí hace falta el tamaño esperado.
    let passthrough = session.accepts_lz4_passthrough(&compressed);
    if passthrough {
        clog!("  LZ4 passthrough: el equipo lo soporta y el frame cumple el sobre; LOKE descomprime.");
    } else {
        clog!("  Sin passthrough: se descomprime en el host.");
    }
    let expected_size = if passthrough {
        None
    } else {
        let expected_text =
            ask("Tamaño descomprimido esperado en bytes (vacío si no lo conoces): ");
        if expected_text.is_empty() {
            None
        } else {
            match expected_text.parse::<u64>() {
                Ok(size) => Some(size),
                Err(_) => {
                    clog!("Tamaño no válido: {expected_text}");
                    let _ = session.end_session();
                    return;
                }
            }
        }
    };
    clog!("  {}", entry.display());
    clog!("  fichero: {path} ({} bytes comprimidos)", compressed.len());
    if let Some(size) = expected_size {
        clog!("  tamaño descomprimido esperado: {size} bytes");
    }
    clog!(
        "  {}",
        if dry_run {
            "dry-run: solo se valida y se anota el plan"
        } else {
            "ATENCIÓN: se flashea de verdad"
        }
    );
    let answer = ask("¿Flashear? (s para sí): ");
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        clog!("Cancelado.");
        let _ = session.end_session();
        return;
    }
    let result = if passthrough {
        session.flash_lz4_compressed(entry, &compressed)
    } else {
        session.flash_lz4(entry, &compressed, expected_size)
    };
    match result {
        Ok(()) => {
            if dry_run {
                clog!("Dry-run OK (nada escrito):");
                clog!("{}", session.dry_run_plan());
            } else {
                clog!("Flasheo OK. Reinicia el teléfono a mano para aplicar el cambio.");
            }
        }
        Err(error) => clog!("Flasheo falló: {error}"),
    }
    let _ = session.end_session();
}

/// 13. FRP Samsung TalkBack/Chrome (Android 14/15): imprime la
/// guía paso a paso (la mayor parte es manual en el teléfono)
/// y, cuando el usuario confirma que el equipo ya tiene ADB
/// activo, corre la mitad por ADB (sondeo de versión + bypass
/// por settings + reinicio). El intento se anota antes de la
/// mitad ADB (máximo 3 por equipo y día). Tras el reinicio hay
/// que reconectar y verificar los flags de setup, que es la
/// única confirmación real de que el bypass aplicó.
fn frp14_guide(key: Option<&AdbKey>, attempts: &mut Frp14AttemptLog) {
    let guide = Frp14Guide::new();
    clog!("{}", guide.display());
    clog!("{}", attempts.display());
    let answer = ask(
        "¿Completaste los pasos manuales y el equipo tiene ADB activo? (s para seguir): ",
    );
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        clog!("Cuando el equipo tenga ADB activo, vuelve a entrar aquí.");
        return;
    }
    if let Err(message) = attempts.record_attempt() {
        clog!("{message}");
        return;
    }
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut opened = match open_adb_shell_console(&device, key) {
        Ok(opened) => opened,
        Err(error) => {
            clog!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    match run_frp14_adb_bypass(&mut opened.shell) {
        Ok(report) => {
            clog!("{}", report.display());
            if !report.all_settings_delivered() {
                clog!("No todos los ajustes se entregaron; el bypass puede no haber aplicado.");
                return;
            }
        }
        Err(error) => {
            clog!("Bypass FRP 14/15 falló: {error}");
            return;
        }
    }
    // El bypass reinicia el equipo y corta la conexión ADB: la
    // verificación es otra conexión, tras reconectar.
    let answer = ask(
        "¿Reconectaste el equipo tras el reinicio y quieres verificar los flags? (s para sí): ",
    );
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        clog!("Verifica los flags cuando reconectes: vuelve aquí y elige esta opción.");
        return;
    }
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut opened = match open_adb_shell_console(&device, key) {
        Ok(opened) => opened,
        Err(error) => {
            clog!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    match verify_setup_flags(&mut opened.shell) {
        Ok(checks) => {
            for check in checks {
                clog!("  {}", check.display());
            }
        }
        Err(error) => clog!("No se pudieron leer los flags: {error}"),
    }
}

/// 8. EDL: handshake Sahara (HELLO) e imprime la respuesta.
fn edl_sahara_hello() {
    let Some(device) = pick_device_by_mode(DeviceMode::Edl) else {
        return;
    };
    let mut session = match SaharaSession::open_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir EDL: {error}");
            return;
        }
    };
    match session.hello_handshake() {
        Ok(hello) => {
            clog!("Sahara HELLO:");
            clog!("  versión: {}", hello.version);
            clog!("  compatible: {}", hello.compatible);
            clog!("  paquete máximo: {}", hello.max_length);
            clog!("  modo: {:?}", hello.mode);
        }
        Err(error) => clog!("Handshake Sahara falló: {error}"),
    }
}

/// 9. Spreadtrum: conecta y pide la versión del BootROM/FDL.
fn spd_version() {
    let Some(device) = pick_device_by_mode(DeviceMode::Spreadtrum) else {
        return;
    };
    let Some(info) = find_device_info(device.id) else {
        clog!("El dispositivo se desconectó.");
        return;
    };
    match SpdSession::connect(&info) {
        Ok(session) => {
            let version = session.version().unwrap_or("desconocida");
            clog!("Versión Spreadtrum: {version}");
            clog!("Fase: {:?}", session.stage());
        }
        Err(error) => clog!("No se pudo conectar a Spreadtrum: {error}"),
    }
}

/// 11. Spreadtrum: lista las particiones del FDL (solo lectura,
/// sin escribir nada). El tamaño a veces viene en sectores de
/// 4 KiB según el FDL: contrasta con la GPT del equipo.
fn spd_partitions() {
    let Some(device) = pick_device_by_mode(DeviceMode::Spreadtrum) else {
        return;
    };
    let Some(info) = find_device_info(device.id) else {
        clog!("El dispositivo se desconectó.");
        return;
    };
    match SpdSession::connect(&info) {
        Ok(mut session) => match session.partition_list() {
            Ok(partitions) => {
                clog!("Particiones Spreadtrum ({}):", partitions.len());
                for part in &partitions {
                    clog!("  {} ({} bytes)", part.name, part.size);
                }
            }
            Err(error) => clog!("No se pudo listar particiones: {error}"),
        },
        Err(error) => clog!("No se pudo conectar a Spreadtrum: {error}"),
    }
}

/// Parsea un u32 en hexadecimal (0x...) o decimal.
fn parse_u32(text: &str) -> Option<u32> {
    let text = text.trim();
    if let Some(hex) = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok()
    } else {
        text.parse::<u32>().ok()
    }
}

/// 12. Spreadtrum: borra una zona de flash por dirección y
/// tamaño. Pide confirmación; con dry-run solo valida y anota
/// el plan. No borra por nombre. Nunca borres el bootloader
/// (splloader/uboot): deja el equipo sin arranque. Lee la zona
/// de vuelta tras borrar para confirmar.
fn spd_erase(dry_run: bool) {
    let Some(device) = pick_device_by_mode(DeviceMode::Spreadtrum) else {
        return;
    };
    let Some(info) = find_device_info(device.id) else {
        clog!("El dispositivo se desconectó.");
        return;
    };
    let mut session = match SpdSession::connect(&info) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo conectar a Spreadtrum: {error}");
            return;
        }
    };
    session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se escribe nada en el equipo.");
    }
    let address_text = ask("Dirección (hex 0x... o decimal): ");
    if address_text.is_empty() {
        return;
    }
    let size_text = ask("Tamaño en bytes (hex 0x... o decimal): ");
    if size_text.is_empty() {
        return;
    }
    let address = match parse_u32(&address_text) {
        Some(value) => value,
        None => {
            clog!("Dirección no válida: {address_text}");
            return;
        }
    };
    let size = match parse_u32(&size_text) {
        Some(value) => value,
        None => {
            clog!("Tamaño no válido: {size_text}");
            return;
        }
    };
    clog!(
        "  borrar 0x{address:08x} (+{size} bytes) {}",
        if dry_run { "(dry-run)" } else { "DE VERDAD" }
    );
    let answer = ask("¿Borrar? (s para sí): ");
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        clog!("Cancelado.");
        return;
    }
    match session.erase(address, size) {
        Ok(()) => {
            if dry_run {
                clog!("Dry-run OK (nada escrito):");
                clog!("{}", session.dry_run_plan());
            } else {
                clog!("Borrado OK. Lee la zona de vuelta para confirmar.");
            }
        }
        Err(error) => clog!("Borrado falló: {error}"),
    }
}

/// 10. MTK: handshake BROM, chip info, target config, ME ID e
/// información del equipo.
fn mtk_brom_info() {
    let Some(device) = pick_device_by_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) else {
        return;
    };
    let Some(info) = find_device_info(device.id) else {
        clog!("El dispositivo se desconectó.");
        return;
    };
    let mut session = match BromSession::open(&info) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir BROM: {error}");
            return;
        }
    };
    if let Err(error) = session.handshake() {
        clog!("Handshake BROM falló: {error}");
        return;
    }
    clog!("Handshake BROM ok ({})", session.display());
    match session.chip_info() {
        Ok(info) => clog!("{}", info.display()),
        Err(error) => {
            clog!("chip info falló: {error}");
            return;
        }
    }
    match session.target_config() {
        Ok(config) => clog!("target config: {}", config.display()),
        Err(error) => clog!("target config falló: {error}"),
    }
    match session.me_id() {
        Ok(me_id) => {
            let hex: String = me_id.iter().map(|byte| format!("{byte:02x}")).collect();
            clog!("ME ID: {hex}");
        }
        Err(error) => clog!("ME ID falló: {error}"),
    }
    match read_mtk_info(&mut session) {
        Ok(info) => clog!("{}", info.display()),
        Err(error) => clog!("Información del equipo falló: {error}"),
    }
}

/// 14. MTK: handshake BROM por puerto serie COM (para equipos
/// que no enumeran por USB o van con el driver VCOM). Conecta
/// el equipo apagado: el puerto aparece al enchufarlo. La
/// auto-detección puntúa por VID/PID; si no aparece ningún
/// puerto, pide el nombre a mano (p. ej. COM3). El handshake
/// se lanza en cuanto se abre el puerto: el preloader solo
/// escucha al arrancar. 115200 8N1, sin tocar RTS/DTR.
fn mtk_brom_serial_info() {
    let mut session = match BromSerialSession::open() {
        Ok(session) => session,
        Err(error) => {
            clog!("No se encontró ningún puerto serie MTK: {error}");
            let name = ask("Puerto COM a mano (p. ej. COM3, vacío para cancelar): ");
            if name.is_empty() {
                return;
            }
            match BromSerialSession::open_named_unchecked(&name) {
                Ok(session) => session,
                Err(error) => {
                    clog!("No se pudo abrir {name}: {error}");
                    return;
                }
            }
        }
    };
    clog!("Puerto serie: {}", session.port_name());
    if let Err(error) = session.handshake() {
        clog!("Handshake BROM por serie falló: {error}");
        return;
    }
    clog!("Handshake BROM por serie ok ({})", session.display());
    match session.chip_info() {
        Ok(info) => clog!("{}", info.display()),
        Err(error) => {
            clog!("chip info falló: {error}");
            return;
        }
    }
    match session.target_config() {
        Ok(config) => clog!("target config: {}", config.display()),
        Err(error) => clog!("target config falló: {error}"),
    }
    match session.me_id() {
        Ok(me_id) => {
            let hex: String = me_id.iter().map(|byte| format!("{byte:02x}")).collect();
            clog!("ME ID: {hex}");
        }
        Err(error) => clog!("ME ID falló: {error}"),
    }
    // read_mtk_info solo acepta BromSession (USB): por serie no
    // hay lector de información todavía.
}

/// 11. MTK: sube la DA1 del fichero DA que indiques y lee la
/// información del flash con la DA2 (el flujo completo vive en
/// `crate::probe_da`).
fn mtk_da_flash_info() {
    let Some(device) = pick_device_by_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) else {
        return;
    };
    let Some(info) = find_device_info(device.id) else {
        clog!("El dispositivo se desconectó.");
        return;
    };
    let Some(path) = ask_or_cancel("Ruta del fichero DA", "MTK_AllInOne_DA.bin") else {
        return;
    };
    let mut session = match BromSession::open(&info) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir BROM: {error}");
            return;
        }
    };
    if let Err(error) = session.handshake() {
        clog!("Handshake BROM falló: {error}");
        return;
    }
    let hw_code = match session.chip_info() {
        Ok(info) => {
            clog!("{}", info.display());
            info.hw_code
        }
        Err(error) => {
            clog!("chip info falló: {error}");
            return;
        }
    };
    crate::probe_da(session, hw_code, &path);
}

/// Xiaomi: estado del bootloader con `fastboot oem
/// device-info` (solo lectura: bloqueado/desbloqueado,
/// critical y charger screen). El equipo tiene que estar en
/// Fastboot y ser un Xiaomi (VID 0x2717).
fn xiaomi_device_info_action() {
    let Some(device) = pick_xiaomi_device(DeviceMode::Fastboot) else {
        return;
    };
    let mut connection = match FastbootConnection::open_by_id(device.id) {
        Ok(connection) => connection,
        Err(error) => {
            clog!("No se pudo conectar por Fastboot: {error}");
            return;
        }
    };
    match xiaomi_device_info(&mut connection) {
        Ok(info) => clog!("{}", info.display()),
        Err(error) => clog!("No se pudo leer el estado del bootloader: {error}"),
    }
}

/// Xiaomi: nivel de anti-rollback con `fastboot getvar anti`
/// (solo lectura). Sin dato si el bootloader contesta pero el
/// valor no parsea; error si no conoce la variable.
fn xiaomi_anti_action() {
    let Some(device) = pick_xiaomi_device(DeviceMode::Fastboot) else {
        return;
    };
    let mut connection = match FastbootConnection::open_by_id(device.id) {
        Ok(connection) => connection,
        Err(error) => {
            clog!("No se pudo conectar por Fastboot: {error}");
            return;
        }
    };
    match anti_rollback(&mut connection) {
        Ok(Some(level)) => clog!("Xiaomi anti-rollback: {level}"),
        Ok(None) => clog!("Xiaomi anti-rollback: sin dato (el bootloader no devolvió un número)"),
        Err(error) => clog!("No se pudo leer el anti-rollback: {error}"),
    }
}

/// Xiaomi: entrar a EDL (Qualcomm 9008). Pregunta la vía: por
/// ADB (`reboot edl`, equipo arrancado y con ADB autorizado)
/// o por Fastboot (`oem edl`, equipo en Fastboot; con el
/// bootloader bloqueado el comando puede estar deshabilitado
/// y devuelve FAIL). Una vez en EDL, el que habla es la
/// sección Qualcomm (EDL) con Sahara + Firehose. No hay
/// desbloqueo de bootloader aquí: eso exige cuenta Mi y es
/// decisión del servidor de Xiaomi (ver xiaomi/mod.rs).
fn xiaomi_enter_edl_action(key: Option<&AdbKey>) {
    let options = [
        "Por ADB (adb reboot edl)",
        "Por Fastboot (fastboot oem edl)",
        "Cancelar",
    ];
    let selection = Select::new()
        .with_prompt("¿Por qué vía entras a EDL? (Esc para cancelar)")
        .items(&options)
        .default(0)
        .interact_opt();
    let choice = match selection {
        Ok(Some(choice)) => choice,
        _ => return,
    };
    match choice {
        0 => {
            let Some(device) = pick_xiaomi_device(DeviceMode::Adb) else {
                return;
            };
            let mut opened = match open_adb_shell_console(&device, key) {
                Ok(opened) => opened,
                Err(error) => {
                    clog!("No se pudo conectar por ADB: {error}");
                    return;
                }
            };
            match enter_edl_via_adb(&mut opened.shell) {
                Ok(()) => clog!(
                    "Orden de reinicio a EDL enviada. Cuando el equipo aparezca como 9008, usa la sección Qualcomm (EDL)."
                ),
                Err(error) => clog!("No se pudo entrar a EDL por ADB: {error}"),
            }
        }
        1 => {
            let Some(device) = pick_xiaomi_device(DeviceMode::Fastboot) else {
                return;
            };
            let mut connection = match FastbootConnection::open_by_id(device.id) {
                Ok(connection) => connection,
                Err(error) => {
                    clog!("No se pudo conectar por Fastboot: {error}");
                    return;
                }
            };
            match enter_edl_via_fastboot(&mut connection) {
                Ok(()) => clog!(
                    "Orden de entrada a EDL enviada. Cuando el equipo aparezca como 9008, usa la sección Qualcomm (EDL)."
                ),
                Err(error) => clog!("No se pudo entrar a EDL por Fastboot: {error}"),
            }
        }
        _ => clog!("Cancelado."),
    }
}
