// Menú interactivo de consola (CMD) para la herramienta de
// desbloqueo y gestión de móviles.
//
// Selección con flechas y Enter (dialoguer 0.12.0); Esc cancela
// y vuelve al menú. Solo pregunta, elige y despacha: toda la
// lógica de cada operación vive en los módulos (adb/, adb/sync.rs,
// fastboot/, samsung/, qualcomm/, spreadtrum/, mtk/, xiaomi/,
// mtk/da/, core/device_info.rs),
// así la futura interfaz gráfica puede llamar a las mismas
// funciones. Ninguna operación cierra el programa: si algo falla
// se imprime el error y se vuelve al menú. Sin unwrap/expect/
// panic: Esc, Ctrl+C, línea vacía o equipo desconectado a mitad
// de operación solo vuelven al menú (o salen limpio si no hay
// terminal interactiva).

use dialoguer::{Input, Select};

use crate::adb::{AdbAuthOptions, AdbConnection};
use crate::adb::auth::AdbKey;
use crate::adb::sync::SyncClient;
use crate::adb::sync2::SyncClientV2;
use crate::core::bulk_channel::ChannelError;
use crate::core::device_info::{
    read_adb_info, read_edl_info, read_fastboot_info, read_mtp_info, read_mtk_info,
    read_odin_info, read_spd_info,
};
use crate::fastboot::FastbootConnection;
use crate::mtk::BromSerialSession;
use crate::mtk::BromSession;
use crate::qualcomm::SaharaSession;
use crate::samsung::{MTP_PARENT_ROOT, MtpSession, OdinSession};
use crate::samsung::{
    Frp14AttemptLog, Frp14Guide, run_frp14_adb_bypass, verify_setup_flags,
};
use crate::spreadtrum::SpdSession;
use crate::core::usb_monitor::{DeviceMode, UsbDevice, find_device_info, format_table, list_devices};

/// Bucle principal del menú. `key` es la clave RSA del host para
/// ADB (None si no se pudo cargar ni generar: las operaciones ADB
/// se intentan sin autenticar y el equipo puede rechazarlas).
pub fn run(key: Option<&AdbKey>) {
    // El dry-run se activa desde el menú y se pasa a las
    // operaciones de escritura que lo soportan (hoy, el flasheo
    // Odin): con dry-run, la operación valida y anota el plan
    // sin escribir nada en el equipo. Nace desactivado.
    let mut dry_run = false;
    // Intentos FRP 14/15 de hoy (máximo 3 por equipo y día,
    // práctica del PRD de frp-freedom): vive en el bucle del
    // menú para que no se reinicie en cada uso.
    let mut frp14_attempts = Frp14AttemptLog::new();
    loop {
        println!();
        println!("================ ALEJA Tool ================");
        let items: Vec<String> = vec![
            "Listar dispositivos USB conectados".to_string(),
            "Información del equipo".to_string(),
            "ADB: ejecutar un comando shell".to_string(),
            "ADB: shell v2 (con exit code)".to_string(),
            "ADB: listar /sdcard (sync)".to_string(),
            "Fastboot: getvar".to_string(),
            "MTP: listar almacenamientos y raíz".to_string(),
            "Download/Odin: volcar el PIT".to_string(),
            "Download/Odin: flashear .lz4".to_string(),
            "EDL: handshake Sahara".to_string(),
            "Spreadtrum: pedir versión".to_string(),
            "Spreadtrum: listar particiones".to_string(),
            "Spreadtrum: borrar zona flash".to_string(),
            "MTK: handshake BROM + chip info + ME ID".to_string(),
            "MTK: handshake BROM por puerto serie COM".to_string(),
            "MTK: subir DA y leer flash info".to_string(),
            "FRP Samsung por AT".to_string(),
            "FRP Samsung TalkBack/Chrome (Android 14/15)".to_string(),
            format!(
                "Modo dry-run: {}",
                if dry_run { "ACTIVADO" } else { "desactivado" }
            ),
            "Vigilar conexiones (modo automático)".to_string(),
            "Abrir interfaz gráfica (GUI)".to_string(),
            "Salir".to_string(),
        ];
        let selection = Select::new()
            .with_prompt("Elige una opción (flechas + Enter, Esc para salir)")
            .items(&items)
            .default(0)
            .interact_opt();
        let index = match selection {
            Ok(Some(index)) => index,
            // Esc: salir limpio.
            Ok(None) => {
                println!("Adiós.");
                return;
            }
            // Sin terminal interactiva (o Ctrl+C): salir limpio
            // en vez de quedarse en un bucle sin entrada.
            Err(_) => {
                println!("Sin terminal interactiva, saliendo.");
                return;
            }
        };
        match index {
            0 => list_usb_devices(),
            1 => show_device_info(key),
            2 => adb_shell(key),
            3 => adb_shell_v2(key),
            4 => adb_list_sdcard(key),
            5 => fastboot_getvar(),
            6 => mtp_list_root(),
            7 => odin_dump_pit(),
            8 => odin_flash_lz4(dry_run),
            9 => edl_sahara_hello(),
            10 => spd_version(),
            11 => spd_partitions(),
            12 => spd_erase(dry_run),
            13 => mtk_brom_info(),
            14 => mtk_brom_serial_info(),
            15 => mtk_da_flash_info(),
            16 => crate::probe_samsung_frp(key),
            17 => frp14_guide(key, &mut frp14_attempts),
            18 => {
                dry_run = !dry_run;
                println!(
                    "Modo dry-run {}.",
                    if dry_run {
                        "ACTIVADO: las operaciones de escritura validan y anotan el plan sin tocar el equipo"
                    } else {
                        "desactivado: las operaciones de escritura escriben de verdad"
                    }
                );
            }
            // El modo automático no vuelve: vigila hasta Ctrl+C.
            19 => crate::watch_mode(key),
            // La GUI vuelve al menú al cerrar su ventana; la
            // clave ADB no se pasa: la GUI solo recibe su ruta
            // (AdbKey::default_path) y cada trabajo la carga
            // dentro de su hilo.
            20 => crate::gui::run_gui(AdbKey::default_path()),
            _ => {
                println!("Adiós.");
                return;
            }
        }
    }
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
        println!("No hay dispositivos conectados.");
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
        println!("No hay ningún dispositivo en modo {}.", mode.label());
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
        println!("No hay ningún dispositivo en esos modos.");
        return None;
    }
    pick_device(&devices)
}

/// Abre una conexión ADB al equipo elegido: con autenticación
/// RSA si hay clave, sin ella si no.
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

/// 1. Lista lo conectado ahora mismo (VID/PID y modo).
fn list_usb_devices() {
    let devices = list_devices();
    println!("Dispositivos USB conectados ({}):", devices.len());
    println!("{}", format_table(&devices));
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
        DeviceMode::Adb => match connect_adb(&device, key) {
            Ok(mut connection) => match read_adb_info(&mut connection) {
                Ok(info) => println!("{}", info.display()),
                Err(error) => println!("No se pudo leer la información: {error}"),
            },
            Err(error) => println!("No se pudo conectar por ADB: {error}"),
        },
        DeviceMode::Fastboot => match FastbootConnection::open_by_id(device.id) {
            Ok(mut connection) => match read_fastboot_info(&mut connection) {
                Ok(info) => println!("{}", info.display()),
                Err(error) => println!("No se pudo leer la información: {error}"),
            },
            Err(error) => println!("No se pudo conectar por Fastboot: {error}"),
        },
        DeviceMode::Mtp => match MtpSession::open_by_id(device.id, 1) {
            Ok(mut session) => {
                match read_mtp_info(&session) {
                    Ok(info) => println!("{}", info.display()),
                    Err(error) => println!("No se pudo leer la información: {error}"),
                }
                let _ = session.close();
            }
            Err(error) => println!("No se pudo abrir MTP: {error}"),
        },
        DeviceMode::DownloadMode => match OdinSession::begin_by_id(device.id) {
            Ok(mut session) => {
                match read_odin_info(&mut session) {
                    Ok(info) => println!("{}", info.display()),
                    Err(error) => println!("No se pudo leer la información: {error}"),
                }
                let _ = session.end_session();
            }
            Err(error) => println!("No se pudo abrir Download/Odin: {error}"),
        },
        DeviceMode::Edl => match SaharaSession::open_by_id(device.id) {
            Ok(mut session) => match read_edl_info(&mut session) {
                Ok(info) => println!("{}", info.display()),
                Err(error) => println!("No se pudo leer la información: {error}"),
            },
            Err(error) => println!("No se pudo abrir EDL: {error}"),
        },
        DeviceMode::Spreadtrum => {
            let Some(info) = find_device_info(device.id) else {
                println!("El dispositivo se desconectó.");
                return;
            };
            match SpdSession::connect(&info) {
                Ok(session) => match read_spd_info(&session) {
                    Ok(info) => println!("{}", info.display()),
                    Err(error) => println!("No se pudo leer la información: {error}"),
                },
                Err(error) => println!("No se pudo conectar a Spreadtrum: {error}"),
            }
        }
        DeviceMode::Preloader | DeviceMode::Brom => {
            let Some(info) = find_device_info(device.id) else {
                println!("El dispositivo se desconectó.");
                return;
            };
            match BromSession::open(&info) {
                Ok(mut session) => {
                    if let Err(error) = session.handshake() {
                        println!("Handshake BROM falló: {error}");
                    } else {
                        match read_mtk_info(&mut session) {
                            Ok(info) => println!("{}", info.display()),
                            Err(error) => {
                                println!("No se pudo leer la información: {error}")
                            }
                        }
                    }
                }
                Err(error) => println!("No se pudo abrir BROM: {error}"),
            }
        }
        _ => println!(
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
    let mut connection = match connect_adb(&device, key) {
        Ok(connection) => connection,
        Err(error) => {
            println!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    println!("Conectado a {}. Línea vacía para salir.", device.display());
    loop {
        let command = ask("shell> ");
        if command.is_empty() {
            return;
        }
        match connection.shell(&command) {
            Ok(output) => println!("{output}"),
            Err(error) => println!("shell falló: {error}"),
        }
    }
}

/// 3. Shell ADB v2 (un solo comando): stdout y stderr por
/// separado y el exit code del equipo (Android 7+). Si el
/// equipo no anuncia shell_v2, lo dice y no intenta nada.
fn adb_shell_v2(key: Option<&AdbKey>) {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut connection = match connect_adb(&device, key) {
        Ok(connection) => connection,
        Err(error) => {
            println!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    if !connection.has_feature("shell_v2") {
        println!("El equipo no anuncia shell_v2; usa la shell v1 (opción 2).");
        return;
    }
    let command = ask("Comando shell v2: ");
    if command.is_empty() {
        return;
    }
    match connection.shell_v2(&command) {
        Ok(result) => {
            println!("stdout:");
            println!("{}", result.stdout_string());
            let stderr = result.stderr_string();
            if !stderr.is_empty() {
                println!("stderr:");
                println!("{stderr}");
            }
            match result.exit_code {
                Some(code) => println!("exit code: {code}"),
                None => println!("exit code: sin respuesta del equipo"),
            }
        }
        Err(error) => println!("shell v2 falló: {error}"),
    }
}

/// 4. Lista un directorio del equipo por sync (por defecto
/// /sdcard).
fn adb_list_sdcard(key: Option<&AdbKey>) {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut connection = match connect_adb(&device, key) {
        Ok(connection) => connection,
        Err(error) => {
            println!("No se pudo conectar por ADB: {error}");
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
                        println!("{path} ({} entradas, sync v2):", entries.len());
                        for entry in &entries {
                            let kind = if entry.is_dir() { "dir" } else { "archivo" };
                            let mark = if entry.has_error() {
                                " (error de stat)"
                            } else {
                                ""
                            };
                            println!(
                                "  {} ({} bytes, {}){mark}",
                                entry.name, entry.size, kind
                            );
                        }
                    }
                    Err(error) => println!("No se pudo listar {path} (sync v2): {error}"),
                }
                let _ = sync.quit();
                return;
            }
            Err(error) => println!("sync v2 falló ({error}); probando sync v1."),
        }
    }
    match SyncClient::open(&mut connection) {
        Ok(mut sync) => {
            match sync.list_dir(&path) {
                Ok(entries) => {
                    println!("{path} ({} entradas):", entries.len());
                    for entry in &entries {
                        let kind = if entry.is_dir() { "dir" } else { "archivo" };
                        println!("  {} ({} bytes, {})", entry.name, entry.size, kind);
                    }
                }
                Err(error) => println!("No se pudo listar {path}: {error}"),
            }
            let _ = sync.quit();
        }
        Err(error) => println!("No se pudo abrir sync: {error}"),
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
            println!("No se pudo conectar por Fastboot: {error}");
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
                Ok(value) => println!("  {var} = {value}"),
                Err(error) => println!("  {var}: {error}"),
            }
        }
    } else {
        match connection.get_var(&name) {
            Ok(value) => println!("  {name} = {value}"),
            Err(error) => println!("  {name}: {error}"),
        }
    }
}

/// 6. MTP: información del equipo, almacenamientos y la raíz de
/// cada uno (hasta 50 objetos por almacenamiento).
fn mtp_list_root() {
    let Some(device) = pick_device_by_mode(DeviceMode::Mtp) else {
        return;
    };
    let mut session = match MtpSession::open_by_id(device.id, 1) {
        Ok(session) => session,
        Err(error) => {
            println!("No se pudo abrir MTP: {error}");
            return;
        }
    };
    println!("{}", session.device_info.display());
    match session.storages() {
        Ok(storages) => {
            for storage in &storages {
                println!("  {}", storage.display());
                match session.list_objects(storage.id, MTP_PARENT_ROOT) {
                    Ok(objects) => {
                        for object in objects.iter().take(50) {
                            println!("    {} ({} bytes)", object.filename, object.size);
                        }
                        if objects.len() > 50 {
                            println!("    ... y {} más", objects.len() - 50);
                        }
                    }
                    Err(error) => println!("    No se pudo listar: {error}"),
                }
            }
        }
        Err(error) => println!("No se pudo leer los almacenamientos: {error}"),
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
            println!("No se pudo abrir Download/Odin: {error}");
            return;
        }
    };
    println!("Odin protocol v{}", session.protocol_version);
    match session.dump_pit() {
        Ok(pit) => println!("{}", pit.display()),
        Err(error) => println!("No se pudo volcar el PIT: {error}"),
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
            println!("No se pudo abrir Download/Odin: {error}");
            return;
        }
    };
    println!("Odin protocol v{}", session.protocol_version);
    session.set_dry_run(dry_run);
    if dry_run {
        println!("DRY-RUN activado: no se escribe nada en el equipo.");
    }
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            println!("No se pudo volcar el PIT: {error}");
            let _ = session.end_session();
            return;
        }
    };
    println!("{}", pit.display());
    let name = ask("Partición a flashear (nombre del PIT, p. ej. BOOT): ");
    if name.is_empty() {
        let _ = session.end_session();
        return;
    }
    let Some(entry) = pit.find_entry(&name) else {
        println!("No hay ninguna partición {name} en el PIT.");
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
            println!("No se pudo leer {path}: {error}");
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
        println!("  LZ4 passthrough: el equipo lo soporta y el frame cumple el sobre; LOKE descomprime.");
    } else {
        println!("  Sin passthrough: se descomprime en el host.");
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
                    println!("Tamaño no válido: {expected_text}");
                    let _ = session.end_session();
                    return;
                }
            }
        }
    };
    println!("  {}", entry.display());
    println!("  fichero: {path} ({} bytes comprimidos)", compressed.len());
    if let Some(size) = expected_size {
        println!("  tamaño descomprimido esperado: {size} bytes");
    }
    println!(
        "  {}",
        if dry_run {
            "dry-run: solo se valida y se anota el plan"
        } else {
            "ATENCIÓN: se flashea de verdad"
        }
    );
    let answer = ask("¿Flashear? (s para sí): ");
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        println!("Cancelado.");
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
                println!("Dry-run OK (nada escrito):");
                println!("{}", session.dry_run_plan());
            } else {
                println!("Flasheo OK. Reinicia el teléfono a mano para aplicar el cambio.");
            }
        }
        Err(error) => println!("Flasheo falló: {error}"),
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
    println!("{}", guide.display());
    println!("{}", attempts.display());
    let answer = ask(
        "¿Completaste los pasos manuales y el equipo tiene ADB activo? (s para seguir): ",
    );
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        println!("Cuando el equipo tenga ADB activo, vuelve a entrar aquí.");
        return;
    }
    if let Err(message) = attempts.record_attempt() {
        println!("{message}");
        return;
    }
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut connection = match connect_adb(&device, key) {
        Ok(connection) => connection,
        Err(error) => {
            println!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    match run_frp14_adb_bypass(&mut connection) {
        Ok(report) => {
            println!("{}", report.display());
            if !report.all_settings_delivered() {
                println!("No todos los ajustes se entregaron; el bypass puede no haber aplicado.");
                return;
            }
        }
        Err(error) => {
            println!("Bypass FRP 14/15 falló: {error}");
            return;
        }
    }
    // El bypass reinicia el equipo y corta la conexión ADB: la
    // verificación es otra conexión, tras reconectar.
    let answer = ask(
        "¿Reconectaste el equipo tras el reinicio y quieres verificar los flags? (s para sí): ",
    );
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        println!("Verifica los flags cuando reconectes: vuelve aquí y elige esta opción.");
        return;
    }
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let mut connection = match connect_adb(&device, key) {
        Ok(connection) => connection,
        Err(error) => {
            println!("No se pudo conectar por ADB: {error}");
            return;
        }
    };
    match verify_setup_flags(&mut connection) {
        Ok(checks) => {
            for check in checks {
                println!("  {}", check.display());
            }
        }
        Err(error) => println!("No se pudieron leer los flags: {error}"),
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
            println!("No se pudo abrir EDL: {error}");
            return;
        }
    };
    match session.hello_handshake() {
        Ok(hello) => {
            println!("Sahara HELLO:");
            println!("  versión: {}", hello.version);
            println!("  compatible: {}", hello.compatible);
            println!("  paquete máximo: {}", hello.max_length);
            println!("  modo: {:?}", hello.mode);
        }
        Err(error) => println!("Handshake Sahara falló: {error}"),
    }
}

/// 9. Spreadtrum: conecta y pide la versión del BootROM/FDL.
fn spd_version() {
    let Some(device) = pick_device_by_mode(DeviceMode::Spreadtrum) else {
        return;
    };
    let Some(info) = find_device_info(device.id) else {
        println!("El dispositivo se desconectó.");
        return;
    };
    match SpdSession::connect(&info) {
        Ok(session) => {
            let version = session.version().unwrap_or("desconocida");
            println!("Versión Spreadtrum: {version}");
            println!("Fase: {:?}", session.stage());
        }
        Err(error) => println!("No se pudo conectar a Spreadtrum: {error}"),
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
        println!("El dispositivo se desconectó.");
        return;
    };
    match SpdSession::connect(&info) {
        Ok(mut session) => match session.partition_list() {
            Ok(partitions) => {
                println!("Particiones Spreadtrum ({}):", partitions.len());
                for part in &partitions {
                    println!("  {} ({} bytes)", part.name, part.size);
                }
            }
            Err(error) => println!("No se pudo listar particiones: {error}"),
        },
        Err(error) => println!("No se pudo conectar a Spreadtrum: {error}"),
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
        println!("El dispositivo se desconectó.");
        return;
    };
    let mut session = match SpdSession::connect(&info) {
        Ok(session) => session,
        Err(error) => {
            println!("No se pudo conectar a Spreadtrum: {error}");
            return;
        }
    };
    session.set_dry_run(dry_run);
    if dry_run {
        println!("DRY-RUN activado: no se escribe nada en el equipo.");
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
            println!("Dirección no válida: {address_text}");
            return;
        }
    };
    let size = match parse_u32(&size_text) {
        Some(value) => value,
        None => {
            println!("Tamaño no válido: {size_text}");
            return;
        }
    };
    println!(
        "  borrar 0x{address:08x} (+{size} bytes) {}",
        if dry_run { "(dry-run)" } else { "DE VERDAD" }
    );
    let answer = ask("¿Borrar? (s para sí): ");
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        println!("Cancelado.");
        return;
    }
    match session.erase(address, size) {
        Ok(()) => {
            if dry_run {
                println!("Dry-run OK (nada escrito):");
                println!("{}", session.dry_run_plan());
            } else {
                println!("Borrado OK. Lee la zona de vuelta para confirmar.");
            }
        }
        Err(error) => println!("Borrado falló: {error}"),
    }
}

/// 10. MTK: handshake BROM, chip info, target config, ME ID e
/// información del equipo.
fn mtk_brom_info() {
    let Some(device) = pick_device_by_modes(&[DeviceMode::Preloader, DeviceMode::Brom]) else {
        return;
    };
    let Some(info) = find_device_info(device.id) else {
        println!("El dispositivo se desconectó.");
        return;
    };
    let mut session = match BromSession::open(&info) {
        Ok(session) => session,
        Err(error) => {
            println!("No se pudo abrir BROM: {error}");
            return;
        }
    };
    if let Err(error) = session.handshake() {
        println!("Handshake BROM falló: {error}");
        return;
    }
    println!("Handshake BROM ok ({})", session.display());
    match session.chip_info() {
        Ok(info) => println!("{}", info.display()),
        Err(error) => {
            println!("chip info falló: {error}");
            return;
        }
    }
    match session.target_config() {
        Ok(config) => println!("target config: {}", config.display()),
        Err(error) => println!("target config falló: {error}"),
    }
    match session.me_id() {
        Ok(me_id) => {
            let hex: String = me_id.iter().map(|byte| format!("{byte:02x}")).collect();
            println!("ME ID: {hex}");
        }
        Err(error) => println!("ME ID falló: {error}"),
    }
    match read_mtk_info(&mut session) {
        Ok(info) => println!("{}", info.display()),
        Err(error) => println!("Información del equipo falló: {error}"),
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
            println!("No se encontró ningún puerto serie MTK: {error}");
            let name = ask("Puerto COM a mano (p. ej. COM3, vacío para cancelar): ");
            if name.is_empty() {
                return;
            }
            match BromSerialSession::open_named_unchecked(&name) {
                Ok(session) => session,
                Err(error) => {
                    println!("No se pudo abrir {name}: {error}");
                    return;
                }
            }
        }
    };
    println!("Puerto serie: {}", session.port_name());
    if let Err(error) = session.handshake() {
        println!("Handshake BROM por serie falló: {error}");
        return;
    }
    println!("Handshake BROM por serie ok ({})", session.display());
    match session.chip_info() {
        Ok(info) => println!("{}", info.display()),
        Err(error) => {
            println!("chip info falló: {error}");
            return;
        }
    }
    match session.target_config() {
        Ok(config) => println!("target config: {}", config.display()),
        Err(error) => println!("target config falló: {error}"),
    }
    match session.me_id() {
        Ok(me_id) => {
            let hex: String = me_id.iter().map(|byte| format!("{byte:02x}")).collect();
            println!("ME ID: {hex}");
        }
        Err(error) => println!("ME ID falló: {error}"),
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
        println!("El dispositivo se desconectó.");
        return;
    };
    let Some(path) = ask_or_cancel("Ruta del fichero DA", "MTK_AllInOne_DA.bin") else {
        return;
    };
    let mut session = match BromSession::open(&info) {
        Ok(session) => session,
        Err(error) => {
            println!("No se pudo abrir BROM: {error}");
            return;
        }
    };
    if let Err(error) = session.handshake() {
        println!("Handshake BROM falló: {error}");
        return;
    }
    let hw_code = match session.chip_info() {
        Ok(info) => {
            println!("{}", info.display());
            info.hw_code
        }
        Err(error) => {
            println!("chip info falló: {error}");
            return;
        }
    };
    crate::probe_da(session, hw_code, &path);
}
