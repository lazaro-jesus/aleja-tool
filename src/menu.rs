// Menú interactivo de consola (CMD) para la herramienta de
// desbloqueo y gestión de móviles.
//
// Selección con flechas y Enter (dialoguer 0.12.0), en DOS
// NIVELES: el menú principal lista las secciones de
// navigation.rs (General, ADB / Fastboot, Samsung, Qualcomm
// EDL, Spreadtrum, MTK, Xiaomi); elegir una abre un submenú
// con sus acciones + "Volver". Esc en el principal sale; Esc
// en un submenú vuelve al principal. Solo pregunta, elige y
// despacha: toda la lógica de cada operación vive en los
// módulos (adb/ y fastboot/ CLI, samsung/, qualcomm/,
// spreadtrum/, mtk/, xiaomi/, mtk/da/, core/device_info.rs),
// así la futura interfaz gráfica puede llamar a las mismas
// funciones. Ninguna operación cierra el programa: si algo falla
// se imprime el error y se vuelve al menú. Sin unwrap/expect/
// panic: Esc, Ctrl+C, línea vacía o equipo desconectado a mitad
// de operación solo vuelven al menú (o salen limpio si no hay
// terminal interactiva).

use std::path::{Path, PathBuf};

use dialoguer::{Input, Select};

use crate::adb::apk_manager::{self, ApkEntry};
use crate::adb::cli::{self, AdbRebootMode};
use crate::adb::transport::{open_adb_shell, OpenedAdbShell};
use crate::clog;
use crate::core::bulk_channel::ChannelError;
use crate::core::device_info::{
    read_adb_info, read_at_only_info, read_edl_info, read_fastboot_info, read_mtk_info,
    read_samsung_device_info, read_samsung_download_info, read_spd_info,
};
use crate::core::format::human_size;
use crate::core::gpt::{read_gpt_table_with_reader, resolve_partition, GptReadEvent, GptTable};
use crate::core::parse::parse_u32;
use crate::core::pmt::{read_pmt_table_with_reader, PmtReadEvent, PmtTable};
use crate::core::usb_monitor::{
    find_device_info, format_table, list_devices, DeviceMode, UsbDevice,
};
use crate::fastboot::FastbootCli;
use crate::mtk::da::{
    backup_partition_to_file, backup_partition_to_sparse_file, default_backup_dir,
    detect_seccfg_format, erase_backup_plan, extract_emi, inspect_backup,
    read_seccfg, read_seccfg_v3, restore_partition_backup, save_seccfg_backup,
    seccfg_backup_filename, sha256_hex, timestamp_now, write_seccfg, write_seccfg_v3,
    chip_for_brom_hw_code, damode_for_brom_hw_code, select_da_for_hw_code,
    xf_user_area_params, DaBootMode, DaMode, DaSession, EraseBackupPlan, FlashKind,
    LegacyFlashType, SecCfgFormat, SeccfgBackupMeta, SeccfgLockState, XFlashSession,
    XmlSession,
};
use crate::core::partition_names::{SECCFG_PARTITION_NAME, is_critical_partition_name, is_userdata_name};
use crate::mtk::da::assets::{DefaultAssetPath, default_da_path, default_da_status};
use crate::core::port_wait::PortAppearance;
use crate::mtk::devices::{embedded_devices, MtkDevice};
use crate::mtk::procedures::MtkEraseMode;
use crate::mtk::{
    da_file_kind, find_mediatek_devices, find_mtk_serial_port, open_mtk_brom, BromSerialSession,
    DaKind, MtkBromSession, MTK_PORT_WAIT_TIMEOUT, wait_for_mtk_port,
};
use crate::navigation::Section;
use crate::qualcomm::SaharaSession;
use crate::samsung::{run_frp14_adb_bypass, verify_setup_flags, Frp14AttemptLog, Frp14Guide};
use crate::samsung::scatter::{
    default_scatter_dir, scatter_file_name, scatter_from_tars, DEFAULT_PLATFORM,
};
use crate::samsung::{
    flash_firmware_slots, inspect_firmware_file, map_plan_to_pit, resolve_mapping_pit,
    should_reboot_after_flash, FirmwareSlot,
    FlashSelection, PlannedEntry, is_userdata_partition, parse_partition_selection,
    progress_callback, ProgressCallbackConfig,
    zeroable_partitions, MtpSession, OdinSession, ODIN_OPEN_MAX_ATTEMPTS,
    ODIN_REAPPEAR_TIMEOUT, MTP_PARENT_ROOT, ZERO_OVERWRITE_NOT_AN_ERASE,
};
use crate::spreadtrum::SpdSession;
use crate::xiaomi::{
    anti_rollback, device_info as xiaomi_device_info, enter_edl_via_adb, enter_edl_via_fastboot,
    is_xiaomi_device,
};

/// Bucle principal del menú.
pub fn run() {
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
                format!(
                    "{} ({} acciones)",
                    section.label(),
                    section.console_items().len()
                )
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
            if run_section(Section::ALL[index], &mut dry_run, &mut frp14_attempts) {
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
            // La GUI vuelve al menú al cerrar su ventana.
            crate::gui::run_gui();
        } else {
            clog!("Adiós.");
            return;
        }
    }
}

/// Lo que devuelve un submenú de sección: false = volver al
/// menú principal, true = salir del programa (sin terminal
/// interactiva: no tiene sentido volver a preguntar).
fn run_section(section: Section, dry_run: &mut bool, frp14_attempts: &mut Frp14AttemptLog) -> bool {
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
        run_section_action(section, index, *dry_run, frp14_attempts);
    }
}

/// Despacha una acción de un submenú por (sección, índice):
/// el índice es la posición en Section::console_items(). Tras
/// la acción se vuelve al submenú (salvo Vigilar, que no
/// vuelve nunca: vigila hasta Ctrl+C).
fn run_section_action(
    section: Section,
    index: usize,
    dry_run: bool,
    frp14_attempts: &mut Frp14AttemptLog,
) {
    match (section, index) {
        (Section::General, 0) => list_usb_devices(),
        (Section::General, 1) => show_device_info(),
        // El modo automático no vuelve: vigila hasta Ctrl+C.
        (Section::General, 2) => crate::watch_mode(),
        (Section::AdbFastboot, 0) => adb_reboot(),
        (Section::AdbFastboot, 1) => adb_read_info(),
        (Section::AdbFastboot, 2) => apk_install(dry_run),
        (Section::AdbFastboot, 3) => apk_manage_lists(),
        (Section::Samsung, 0) => mtp_list_root(),
        (Section::Samsung, 1) => odin_backup_pit(),
        (Section::Samsung, 2) => odin_flash_lz4(dry_run),
        (Section::Samsung, 3) => odin_erase_userdata(dry_run),
        (Section::Samsung, 4) => odin_zero_partitions(dry_run),
        (Section::Samsung, 5) => crate::probe_samsung_frp(),
        (Section::Samsung, 6) => frp14_guide(frp14_attempts),
        (Section::Samsung, 7) => wpd_read_info(),
        (Section::Samsung, 8) => samsung_reboot_download_suddlemod(),
        (Section::Samsung, 9) => odin_flash_firmware(dry_run),
        (Section::Samsung, 10) => odin_reboot_to_download(),
        (Section::Samsung, 11) => samsung_disable_updates(),
        (Section::Samsung, 12) => samsung_restore_updates(),
        (Section::Samsung, 13) => odin_export_scatter(),
        (Section::QualcommEdl, 0) => edl_sahara_hello(),
        (Section::Spreadtrum, 0) => spd_version(),
        (Section::Spreadtrum, 1) => spd_partitions(),
        (Section::Spreadtrum, 2) => spd_erase(dry_run),
        (Section::Spreadtrum, 3) => spd_write(dry_run),
        (Section::Mtk, 0) => mtk_brom_info(),
        (Section::Mtk, 1) => mtk_list_partitions(),
        (Section::Mtk, 2) => mtk_partition_manager(dry_run),
        (Section::Mtk, 3) => mtk_read_seccfg(),
        (Section::Mtk, 4) => mtk_write_seccfg(dry_run),
        (Section::Mtk, 5) => mtk_brom_serial_info(),
        (Section::Xiaomi, 0) => xiaomi_device_info_action(),
        (Section::Xiaomi, 1) => xiaomi_anti_action(),
        (Section::Xiaomi, 2) => xiaomi_enter_edl_action(),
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
        clog!(
            "No hay ningún Xiaomi (VID 0x2717) en modo {}.",
            mode.label()
        );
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

/// Abre una shell ADB para el equipo elegido mediante `adb.exe`
/// (incluido primero o instalación existente) con reintento del
/// servidor CLI. Los intentos quedan en el log.
fn open_adb_shell_console(device: &UsbDevice) -> Result<OpenedAdbShell, ChannelError> {
    let serial = device.serial_number.clone().unwrap_or_default();
    let mut log = |line: &str| clog!("    {line}");
    let opened = open_adb_shell(&serial, &mut log)?;
    clog!("ADB por adb.exe (serie {})", opened.serial);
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
fn show_device_info() {
    let devices = list_devices();
    let Some(device) = pick_device(&devices) else {
        return;
    };
    match device.mode {
        DeviceMode::Adb => {
            match open_adb_shell_console(&device) {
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
        DeviceMode::Fastboot => match FastbootCli::connect(
            device.serial_number.as_deref().unwrap_or_default(),
        ) {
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
                Err(error) => {
                    clog!("No se pudo leer la información: {error}");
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
                        clog!("--- Información por WPD (MTP sin WinUSB) ---");
                        clog!("{}", mtp_info.display());
                    }
                }
            }
        }
        DeviceMode::DownloadMode => match read_samsung_download_info(&device) {
            Ok(info) => clog!("{}", info.display()),
            Err(error) => clog!("No se pudo leer la información: {error}"),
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
            match open_mtk_brom(PortAppearance::Usb(device.clone())) {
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

/// ADB reboot: reinicia el equipo en el modo elegido
/// (system, bootloader, recovery, download, sideload,
/// fastboot) con `adb reboot <modo>` por adb.exe incluido o
/// instalado. El reinicio corta la
/// conexión ADB: es el efecto buscado, no un fallo.
fn adb_reboot() {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let serial = device.serial_number.clone().unwrap_or_default();
    let labels: Vec<&str> = AdbRebootMode::ALL.iter().map(|mode| mode.label()).collect();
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
        clog!("No hay adb.exe (ni incluido ni instalado).");
        return;
    };
    clog!(
        "Reiniciando {} en modo {} (adb.exe {})...",
        device.display(),
        mode.label(),
        location.source.label()
    );
    match cli::reboot(&location.adb, &serial, mode) {
        Ok(()) => clog!(
            "Reboot enviado: el equipo se reinicia en modo {}.",
            mode.label()
        ),
        Err(error) => clog!("Reboot falló: {error}"),
    }
}

/// ADB: leer información del equipo por ADB (solo lectura,
/// sin campos en blanco). Es la segunda acción del submódulo
/// ADB, junto al reboot: la shell y el listado /sdcard se
/// quitaron del submódulo (2026-11-19).
fn adb_read_info() {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    match open_adb_shell_console(&device) {
        Ok(mut opened) => match read_adb_info(&mut opened.shell) {
            Ok(info) => clog!("{}", info.display()),
            Err(error) => clog!("No se pudo leer la información: {error}"),
        },
        Err(error) => clog!("No se pudo conectar por ADB: {error}"),
    }
}

/// APK: instalar APK/XAPK de un listado en el equipo en modo
/// ADB. Con dry-run solo se valida el fichero y se muestra
/// el plan (los comandos adb que se ejecutarían), sin
/// instalar nada.
fn apk_install(dry_run: bool) {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    let serial = device.serial_number.clone().unwrap_or_default();
    let (store, warning) = apk_manager::load();
    if let Some(warning) = warning {
        clog!("Aviso: {warning}");
    }
    if store.lists.is_empty() {
        clog!("No hay listados de APK. Crea uno en \"APK: gestionar listados\".");
        return;
    }
    let names = store.list_names();
    let list_index = match Select::new()
        .with_prompt("Listado a instalar")
        .items(&names)
        .default(0)
        .interact_opt()
    {
        Ok(Some(index)) => index,
        // Esc o sin terminal: volver sin instalar nada.
        _ => return,
    };
    let list = &store.lists[list_index];
    if list.entries.is_empty() {
        clog!("El listado {} está vacío.", list.name);
        return;
    }
    let mut items = vec!["Instalar toda la lista".to_string()];
    items.extend(
        list.entries
            .iter()
            .map(|entry| format!("{} [{}]", entry.display_name(), entry.kind.label())),
    );
    let choice = match Select::new()
        .with_prompt("Qué instalar")
        .items(&items)
        .default(0)
        .interact_opt()
    {
        Ok(Some(index)) => index,
        _ => return,
    };
    let entries: Vec<ApkEntry> = if choice == 0 {
        list.entries.clone()
    } else {
        vec![list.entries[choice - 1].clone()]
    };
    // En dry-run no hace falta adb.exe.
    let adb_path = if dry_run {
        None
    } else {
        match cli::find_adb() {
            Some(location) => Some(location.adb),
            None => {
                clog!("No hay adb.exe (ni incluido ni instalado).");
                return;
            }
        }
    };
    let (ok, failed) = apk_manager::install_list(
        adb_path.as_deref(),
        &serial,
        &entries,
        dry_run,
        &mut |line| clog!("{line}"),
    );
    clog!("Instalación terminada: {ok} ok, {failed} fallidas.");
}

/// APK: gestionar los listados persistentes (crear,
/// agregar, quitar, mover, renombrar y borrar). Los cambios
/// se guardan en apk-manager.json tras cada operación.
fn apk_manage_lists() {
    let mut store = match apk_manager::load() {
        (store, None) => store,
        (store, Some(warning)) => {
            clog!("Aviso: {warning}");
            store
        }
    };
    loop {
        if store.lists.is_empty() {
            clog!("No hay listados de APK.");
        } else {
            for list in &store.lists {
                clog!("- {} ({} entradas)", list.name, list.entries.len());
            }
        }
        let items = [
            "Crear listado",
            "Agregar APK/XAPK a un listado",
            "Quitar entrada de un listado",
            "Mover entrada (subir/bajar)",
            "Renombrar listado",
            "Borrar listado",
            "Volver",
        ];
        let index = match Select::new()
            .with_prompt("APK manager: listados")
            .items(&items)
            .default(0)
            .interact_opt()
        {
            Ok(Some(index)) => index,
            _ => return,
        };
        match index {
            0 => {
                let name = ask("Nombre del listado nuevo");
                if name.is_empty() {
                    continue;
                }
                match store.add_list(&name) {
                    Ok(()) => {
                        save_apk_store(&store);
                        clog!("Listado {name} creado.");
                    }
                    Err(error) => clog!("{error}"),
                }
            }
            1 => {
                let Some(list_name) = pick_apk_list(&store) else {
                    continue;
                };
                let path = ask("Ruta del APK/XAPK (arrastra el fichero aquí)");
                if path.is_empty() {
                    continue;
                }
                match store.add_entry(&list_name, &path) {
                    Ok(()) => {
                        save_apk_store(&store);
                        clog!("Agregado a {list_name}.");
                    }
                    Err(error) => clog!("{error}"),
                }
            }
            2 => {
                let Some((list_name, entry_index)) = pick_apk_entry(&store) else {
                    continue;
                };
                match store.remove_entry(&list_name, entry_index) {
                    Ok(()) => {
                        save_apk_store(&store);
                        clog!("Entrada quitada de {list_name}.");
                    }
                    Err(error) => clog!("{error}"),
                }
            }
            3 => {
                let Some((list_name, entry_index)) = pick_apk_entry(&store) else {
                    continue;
                };
                let up = match Select::new()
                    .with_prompt("Mover la entrada")
                    .items(&["Subir una posición", "Bajar una posición"])
                    .default(0)
                    .interact_opt()
                {
                    Ok(Some(0)) => true,
                    Ok(Some(_)) => false,
                    _ => continue,
                };
                match store.move_entry(&list_name, entry_index, up) {
                    Ok(()) => save_apk_store(&store),
                    Err(error) => clog!("{error}"),
                }
            }
            4 => {
                let Some(list_name) = pick_apk_list(&store) else {
                    continue;
                };
                let new_name = ask("Nuevo nombre del listado");
                if new_name.is_empty() {
                    continue;
                }
                match store.rename_list(&list_name, &new_name) {
                    Ok(()) => {
                        save_apk_store(&store);
                        clog!("Listado renombrado a {new_name}.");
                    }
                    Err(error) => clog!("{error}"),
                }
            }
            5 => {
                let Some(list_name) = pick_apk_list(&store) else {
                    continue;
                };
                if store.remove_list(&list_name) {
                    save_apk_store(&store);
                    clog!("Listado {list_name} borrado.");
                }
            }
            _ => return,
        }
    }
}

/// Guarda el almacén de APK e informa si falla (sin
/// crashear: el usuario puede reintentarlo).
fn save_apk_store(store: &apk_manager::ApkManagerStore) {
    if let Err(error) = apk_manager::save(store) {
        clog!("No se pudo guardar apk-manager.json: {error}");
    }
}

/// Elige un listado del almacén (None si no hay o se
/// cancela).
fn pick_apk_list(store: &apk_manager::ApkManagerStore) -> Option<String> {
    let names = store.list_names();
    if names.is_empty() {
        clog!("No hay listados de APK.");
        return None;
    }
    match Select::new()
        .with_prompt("Listado")
        .items(&names)
        .default(0)
        .interact_opt()
    {
        Ok(Some(index)) => Some(names[index].clone()),
        _ => None,
    }
}

/// Elige una entrada de un listado (nombre del listado e
/// índice). None si no hay listados/entradas o se cancela.
fn pick_apk_entry(store: &apk_manager::ApkManagerStore) -> Option<(String, usize)> {
    let list_name = pick_apk_list(store)?;
    let list = store.get_list(&list_name)?;
    if list.entries.is_empty() {
        clog!("El listado {list_name} está vacío.");
        return None;
    }
    let items: Vec<String> = list
        .entries
        .iter()
        .map(|entry| format!("{} [{}]", entry.display_name(), entry.kind.label()))
        .collect();
    match Select::new()
        .with_prompt("Entrada")
        .items(&items)
        .default(0)
        .interact_opt()
    {
        Ok(Some(index)) => Some((list_name, index)),
        _ => None,
    }
}

/// MTP: información del equipo, almacenamientos y la raíz de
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

/// MTP (WPD): enumera los dispositivos WPD y lee la información
/// de cada uno (fabricante, modelo, serie, firmware) por el
/// transporte Windows, sin WinUSB. Solo lectura de información:
/// no lista ni toca archivos del teléfono. En Linux (o sin WPD)
/// avisa y vuelve al menú.
fn wpd_read_info() {
    let devices = match crate::samsung::wpd::list_wpd_devices() {
        Ok(devices) => devices,
        Err(error) => {
            clog!("No se pudo enumerar por WPD: {error}");
            return;
        }
    };
    if devices.is_empty() {
        clog!("No hay dispositivos WPD conectados.");
        return;
    }
    for pnp_id in &devices {
        match crate::samsung::wpd::read_wpd_device_info(pnp_id) {
            Ok(info) => {
                clog!("{}", info.display());
                if let Some(pnp) = crate::samsung::wpd::parse_pnp_device_id(pnp_id) {
                    clog!(
                        "  PnP: VID {:04x} PID {:04x} ({})",
                        pnp.vendor_id,
                        pnp.product_id,
                        pnp.instance
                    );
                }
            }
            Err(error) => {
                clog!("{pnp_id}: no se pudo leer la información: {error}")
            }
        }
    }
}

/// AT: manda `AT+SUDDLMOD=0,0` por
/// el puerto módem para reiniciar un Samsung desde el modo
/// normal/MTP al modo Download. El comando viene de la libreta
/// fsinnes/Mobile-Diagnostics-Research y está verificado en
/// hardware (A125U1, 2026-11-22): la respuesta se muestra tal cual
/// y un OK solo dice que el módem contestó, no que el equipo
/// reiniciara. Pide confirmación antes de mandar nada: si funciona,
/// el equipo se reinicia. No toca la lectura de información ni el
/// flujo FRP.
fn samsung_reboot_download_suddlemod() {
    clog!("AT+SUDDLMOD=0,0 (fsinnes/Mobile-Diagnostics-Research; verificado en A125U1, 2026-11-22).");
    clog!("Si el comando funciona, el equipo se reinicia a Download Mode.");
    if !crate::ask_yes_no("¿Enviar AT+SUDDLMOD=0,0 al puerto módem?") {
        clog!("Cancelado.");
        return;
    }
    match crate::samsung::suddlemod::reboot_to_download_via_at(None) {
        Ok((port_name, result)) => {
            clog!("modem port: {port_name}");
            clog!(
                "{}",
                crate::samsung::suddlemod::format_suddlemod_outcome(&result)
            );
        }
        Err(error) => clog!("No se pudo enviar el comando: {error}"),
    }
}

/// Samsung: quita las actualizaciones del sistema por ADB.
///
/// Desinstala para el usuario 0 los dos paquetes de
/// actualizaciones (soagent y wssyncmldm) con `pm uninstall -k
/// --user 0`: sin root, sin borrar datos, y reversible con la
/// acción de restaurar (`pm install-existing`). El método lo
/// trajo Lachi (samsung_disable_update_0_zj7p.txt).
fn samsung_disable_updates() {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    match open_adb_shell_console(&device) {
        Ok(mut opened) => {
            let mut log = |line: &str| clog!("{line}");
            crate::samsung::disable_system_updates(&mut opened.shell, &mut log);
        }
        Err(error) => clog!("No se pudo conectar por ADB: {error}"),
    }
}

/// Samsung: restaura las actualizaciones del sistema por ADB
/// (`pm install-existing --user 0` por paquete). Es el deshacer
/// de samsung_disable_updates.
fn samsung_restore_updates() {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return;
    };
    match open_adb_shell_console(&device) {
        Ok(mut opened) => {
            let mut log = |line: &str| clog!("{line}");
            crate::samsung::restore_system_updates(&mut opened.shell, &mut log);
        }
        Err(error) => clog!("No se pudo conectar por ADB: {error}"),
    }
}

/// 7. Download/Odin: descarga y respalda exclusivamente el archivo PIT.
fn odin_backup_pit() {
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
    clog!(
        "Odin protocol v{} ({})",
        session.protocol_version,
        session.transport_description()
    );
    match session.dump_pit() {
        Ok(pit) => {
            clog!("{}", pit.display());
            match crate::samsung::odin::save_pit_backup(&pit) {
                Ok(path) => clog!("PIT backup saved: {}", path.display()),
                Err(error) => clog!("PIT read, but backup failed: {error}"),
            }
            match session.finish_to_download() {
                Ok(()) => clog!("El equipo volvió a Download Mode."),
                Err(error) => {
                    clog!("No se pudo devolver el equipo a Download Mode: {error}")
                }
            }
        }
        Err(error) => {
            clog!("No se pudo respaldar el archivo PIT: {error}");
            let _ = session.end_session();
        }
    }
}

/// Consola Samsung/Odin: genera el scatter de SP Flash Tool
/// (MTK) desde el .pit del tar CSC, con el preloader del BL
/// si lo trae. Solo lee ficheros del disco: no necesita
/// equipo conectado.
fn odin_export_scatter() {
    let csc = ask("Ruta del tar CSC (.tar/.tar.md5)");
    if csc.is_empty() {
        clog!("Sin CSC no hay PIT: nada que exportar.");
        return;
    }
    let bl = ask("Ruta del tar BL (vacío = sin preloader)");
    let Some(platform) = ask_or_cancel("Plataforma MTK", DEFAULT_PLATFORM) else {
        clog!("Cancelado.");
        return;
    };
    let default_out = default_scatter_dir(Path::new(&csc))
        .unwrap_or_default()
        .join(scatter_file_name(&platform))
        .display()
        .to_string();
    let Some(out) = ask_or_cancel("Ruta de salida del scatter", &default_out) else {
        clog!("Cancelado.");
        return;
    };
    let bl = if bl.is_empty() {
        None
    } else {
        Some(bl.as_str())
    };
    match scatter_from_tars(
        Path::new(&csc),
        bl.map(Path::new),
        &platform,
        &platform,
    ) {
        Ok(doc) => match std::fs::write(&out, &doc.text) {
            Ok(()) => clog!(
                "Scatter guardado: {} ({} particiones{}{})",
                out,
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
            ),
            Err(error) => clog!("No se pudo guardar {out}: {error}"),
        },
        Err(error) => clog!("No se pudo exportar el scatter: {error}"),
    }
}

/// Download/Odin: reinicia el equipo a Download Mode (0x67/0x02)
/// desde Download. Termina la sesión y pide el reinicio a
/// Download: el equipo vuelve a Download, no al sistema. La
/// confirmación es verlo re-enumerar en Download (lectura del
/// PIT). No es el botón AT SUDDLMOD: ese va de MTP a Download
/// por el módem; este va de Download a Download por Odin.
/// Reutiliza `OdinSession::finish_to_download()`, sin inventar
/// comandos nuevos.
fn odin_reboot_to_download() {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    if !crate::ask_yes_no(
        "¿Reiniciar el equipo a Download Mode? Volverá a Download, no al sistema.",
    ) {
        clog!("Cancelado.");
        return;
    }
    let mut session = match OdinSession::begin_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir Download/Odin: {error}");
            return;
        }
    };
    match session.finish_to_download() {
        Ok(()) => clog!(
            "Reinicio a Download Mode enviado: el equipo vuelve a Download. Confírmalo viendo que re-enumere en Download (lectura del PIT)."
        ),
        Err(error) => clog!("No se pudo reiniciar a Download Mode: {error}"),
    }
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
    clog!(
        "Odin protocol v{} ({})",
        session.protocol_version,
        session.transport_description()
    );
    session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se escribe nada en el equipo.");
    }
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            clog!("No se pudo respaldar el archivo PIT: {error}");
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
        clog!(
            "  LZ4 passthrough: el equipo lo soporta y el frame cumple el sobre; LOKE descomprime."
        );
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
                let _ = session.end_session();
            } else {
                // Una sola partición flasheada: éxito con
                // trabajo, sin dry-run. Cerrar (0x67/0x00) y
                // pedir el reinicio (0x67/0x01); el Ok solo
                // dice que la orden se envió, no que el
                // teléfono reinició.
                match session.finish(true) {
                    Ok(()) => {
                        clog!("Flasheo OK. Orden de reinicio enviada al teléfono.")
                    }
                    Err(error) => {
                        clog!("Flasheo OK, pero falló la orden de reinicio: {error}")
                    }
                }
            }
        }
        Err(error) => {
            // Error (un Stop llega como Err(Cancelled)): se
            // cierra sin reiniciar.
            clog!("Flasheo falló: {error}");
            let _ = session.end_session();
        }
    }
}

/// 7d. Download/Odin: flashea firmware Samsung en .tar/.tar.md5
/// (los 5 archivos: BL, AP, CP, CSC y USERDATA opcional) por Odin,
/// en una sola sesión y en orden de slot. Si solo se da uno de
/// ellos, flashea solo ese. CSC puede venir como CSC o HOME_CSC:
/// se flashea lo que traiga el archivo, sin distinguirlos. Cada
/// entrada del tar se mapea a su partición por nombre en el PIT;
/// las que no tienen partición se saltan con mensaje. Los md5 de
/// los .tar.md5 NO se verifican (solo se quita el trailer):
/// verificarlos demora como en Odin 3. En Odin no hay backup del
/// contenido original (no hay comando de lectura verificado);
/// solo se respalda el PIT. El borrado es OPCIONAL (pregunta por
/// defecto NO): cubre la imagen USERDATA del firmware. Con el borrado
/// apagado, la imagen userdata se omite del plan. La repartición con
/// el .pit es otra pregunta aparte (por defecto NO): con ella
/// encendida, el .pit se envía por 0x65 antes que las particiones
/// (como samloader-rs); apagada, el .pit se omite y se flashea con
/// la tabla PIT actual del teléfono (como HOME_CSC). Con dry-run
/// activado solo valida y anota el plan, sin escribir en el equipo.
/// No reinicia el equipo: tras un flasheo real hay que reiniciarlo
/// a mano.
fn odin_flash_firmware(dry_run: bool) {
    // 1. Rutas de los 5 slots (vacío = ese slot no se flashea).
    let mut slots: Vec<(FirmwareSlot, PathBuf)> = Vec::new();
    for slot in FirmwareSlot::ALL {
        let prompt = match slot {
            FirmwareSlot::Bl => "BL (.tar/.tar.md5, vacío si no): ",
            FirmwareSlot::Ap => "AP (.tar/.tar.md5, vacío si no): ",
            FirmwareSlot::Cp => "CP (.tar/.tar.md5, vacío si no): ",
            FirmwareSlot::Csc => "CSC (.tar/.tar.md5, CSC o HOME_CSC; vacío si no): ",
            FirmwareSlot::Userdata => {
                "USERDATA (.tar/.tar.md5, opcional; su imagen de fábrica borra los datos del usuario; vacío si no): "
            }
        };
        let path = ask(prompt);
        if path.is_empty() {
            continue;
        }
        slots.push((slot, PathBuf::from(path)));
    }
    if slots.is_empty() {
        clog!("Sin archivos: no se flashea nada.");
        return;
    }
    // Borrado opcional (por defecto NO): cubre la imagen
    // USERDATA del firmware y además GARANTIZA el borrado con
    // NandErase (0x64/0x07) al final del flasheo, aunque no se
    // flasheen CSC ni USERDATA. Apagado, no hay NandErase y la
    // imagen userdata se omite del plan. La repartición con el
    // .pit es otra opción aparte (ver repartition).
    let erase_answer = ask(
        "¿Borrar datos del usuario? (s para sí; por defecto NO: con SÍ se ejecuta NandErase al final, aunque no se flasheen CSC ni USERDATA): ",
    );
    let erase = matches!(erase_answer.to_lowercase().as_str(), "s" | "si" | "sí");
    // Repartición opcional (por defecto NO): envía el .pit que
    // traiga el CSC por 0x65 ANTES de las particiones. Separada
    // del borrado: reparticionar sin NandErase, o borrar sin
    // reparticionar, ya son posibles.
    let repartition_answer = ask(
        "¿Reparticionar con el .pit del CSC? (s para sí; por defecto NO: con SÍ se envía el .pit por 0x65 antes de las particiones): ",
    );
    let repartition = matches!(
        repartition_answer.to_lowercase().as_str(),
        "s" | "si" | "sí"
    );
    // 2. Inspección host-only (solo cabeceras, sin USB): si un
    // fichero no se puede leer, se avisa antes de tocar el equipo.
    let mut plans: Vec<(FirmwareSlot, String, Vec<PlannedEntry>)> = Vec::new();
    for (slot, path) in &slots {
        match inspect_firmware_file(*slot, path) {
            Ok(plan) => plans.push((*slot, path.display().to_string(), plan)),
            Err(error) => {
                clog!("No se pudo leer {}: {error}", path.display());
                return;
            }
        }
    }
    // 3. Equipo, sesión y PIT (el PIT también se respalda a disco).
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
    clog!(
        "Odin protocol v{} ({})",
        session.protocol_version,
        session.transport_description()
    );
    session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se escribe nada en el equipo.");
    }
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            clog!("No se pudo respaldar el archivo PIT: {error}");
            let _ = session.end_session();
            return;
        }
    };
    clog!("{}", pit.display());
    match crate::samsung::odin::save_pit_backup(&pit) {
        Ok(path) => clog!("PIT backup saved: {}", path.display()),
        Err(error) => clog!("PIT read, but backup failed: {error}"),
    }
    // PIT de mapeo: si repartition está encendido y algún tar
    // trae un .pit, ese es el PIT con el que se mapea y el que
    // se envía por 0x65. Un .pit corrupto aborta antes de escribir.
    let mapping = match resolve_mapping_pit(&pit, &plans, repartition) {
        Ok(mapping) => mapping,
        Err(error) => {
            clog!("{error}");
            let _ = session.end_session();
            return;
        }
    };
    // 4. Plan completo por archivo (mapeo definitivo al PIT).
    let mut total_mapped = 0usize;
    // Entradas que se pueden flashear, en orden de muestra:
    // (slot, nombre de entrada, es imagen userdata).
    let mut flashable: Vec<(FirmwareSlot, String, bool)> = Vec::new();
    clog!(
        "  Borrar datos: {}",
        if erase {
            "SÍ — se ejecutará el borrado de userdata (NandErase) al final del flasheo, aunque no se flasheen CSC ni USERDATA"
        } else {
            "NO"
        }
    );
    clog!(
        "  Repartición: {}",
        if repartition {
            "SÍ — se enviará el .pit del CSC por 0x65 antes de las particiones"
        } else {
            "NO"
        }
    );
    for (slot, file, plan) in &plans {
        let mapped = map_plan_to_pit(&mapping.pit, plan, erase, repartition, &FlashSelection::default());
        total_mapped += mapped.partitions.len();
        clog!("  [{}] {}:", slot.label(), file);
        if let Some(pit_entry) = &mapped.pit {
            clog!(
                "    {}: REPARTICIÓN — flashear el PIT borra TODOS los datos (el bootloader aplica la tabla nueva y reformatea)",
                pit_entry.entry_name
            );
        }
        for entry in &mapped.partitions {
            flashable.push((
                *slot,
                entry.planned.entry_name.clone(),
                entry.planned.is_userdata_image(),
            ));
            clog!(
                "    {} -> {} ({} bytes{})",
                entry.planned.entry_name,
                entry.pit_name,
                entry.planned.size_bytes,
                if entry.planned.compressed { ", lz4" } else { "" }
            );
        }
        for entry in &mapped.skipped {
            clog!(
                "    {}: se salta ({})",
                entry.planned.entry_name,
                entry.reason
            );
        }
    }
    // Si solo hay un .pit y nada más que flashear, igual hay
    // algo que hacer (la repartición): total_mapped no lo cuenta.
    // Con el borrado encendido también hay algo que hacer aunque
    // nada mapee al PIT: el NandErase garantizado al final.
    let has_pit = mapping.pit_bytes.is_some();
    if total_mapped == 0 && !has_pit && !erase {
        if repartition {
            clog!("Nada que flashear: ninguna entrada tiene partición en el PIT, y no se encontró ningún .pit para la repartición pedida.");
        } else {
            clog!("Nada que flashear: ninguna entrada tiene partición en el PIT.");
        }
        let _ = session.end_session();
        return;
    }
    // 4b. Selección por partición: la lista numerada son las
    // entradas que se van a flashear; el usuario quita las que
    // no quiera por número (vacío = flashear todo). El .pit no
    // se ofrece: lo controla la opción de repartition.
    let mut selection = FlashSelection::default();
    if !flashable.is_empty() {
        clog!("  Particiones a flashear (número para quitar):");
        for (index, (slot, name, _)) in flashable.iter().enumerate() {
            clog!("    {}. [{}] {}", index + 1, slot.label(), name);
        }
        let answer = ask(
            "¿Quitar alguna partición del flasheo? (números separados por comas, o vacío para flashear todo): ",
        );
        for token in answer.split(',') {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            match token.parse::<usize>() {
                Ok(number) if number >= 1 && number <= flashable.len() => {
                    let (slot, name, _) = &flashable[number - 1];
                    selection.deselect(*slot, name);
                }
                _ => clog!("  Se ignora: {token:?} (no es un número de la lista)."),
            }
        }
        if !selection.is_empty() {
            clog!("  No se flashea (desmarcado):");
            for (slot, name, _) in &flashable {
                if !selection.is_selected_named(*slot, name) {
                    clog!("    [{}] {}", slot.label(), name);
                }
            }
            // AVB: boot y vbmeta van juntos; dejar uno viejo y
            // el otro nuevo puede dejar el teléfono sin arrancar.
            let deselected_avb = flashable.iter().any(|(slot, name, _)| {
                !selection.is_selected_named(*slot, name)
                    && {
                        let lower = name.to_lowercase();
                        lower.contains("boot") || lower.contains("vbmeta")
                    }
            });
            if deselected_avb {
                clog!("  ATENCIÓN: desmarcaste boot o vbmeta: el arranque verificado (AVB) los ata; si uno queda viejo y el otro es nuevo, el teléfono puede no arrancar.");
            }
            let deselected_userdata = flashable
                .iter()
                .any(|(slot, name, is_ud)| *is_ud && !selection.is_selected_named(*slot, name));
            if deselected_userdata && erase {
                clog!("  ATENCIÓN: la imagen USERDATA no se flashea (desmarcada), pero el NandErase final sigue borrando todos los datos.");
            }
            if selection.deselected_count() == flashable.len() && !has_pit && !erase {
                clog!("Nada que flashear: todas las particiones están desmarcadas.");
                let _ = session.end_session();
                return;
            }
        }
    }
    // El aviso de USERDATA solo vale si su imagen se flashea.
    let any_userdata = flashable
        .iter()
        .any(|(slot, name, is_ud)| *is_ud && selection.is_selected_named(*slot, name));
    // 5. Avisos honestos y UNA sola confirmación para todo.
    clog!("  Los md5 de los .tar.md5 NO se verifican (solo se quita el trailer): verificarlos demora como en Odin 3.");
    clog!("  ATENCIÓN: en Odin no hay backup del contenido original (no hay comando de lectura verificado); solo se respaldó el PIT.");
    if has_pit {
        clog!("  ATENCIÓN: el plan incluye repartición con el .pit: BORRA TODOS LOS DATOS.");
    }
    if repartition && !has_pit {
        clog!("  ATENCIÓN: pediste repartición pero no hay ningún .pit en el CSC: el flasheo seguirá SIN reparticionar.");
    }
    if any_userdata {
        clog!("  ATENCIÓN: flashear USERDATA borra todos los datos del usuario (imagen de fábrica).");
    }
    if erase {
        clog!("  ATENCIÓN: con el borrado activado se ejecutará NandErase al final del flasheo (borra todos los datos), aunque no se flasheen CSC ni USERDATA.");
    }
    clog!(
        "  {}",
        if dry_run {
            "dry-run: solo se valida y se anota el plan"
        } else {
            "ATENCIÓN: se flashea de verdad"
        }
    );
    let answer = ask("¿Flashear todo lo listado? (s para sí): ");
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        clog!("Cancelado.");
        let _ = session.end_session();
        return;
    }
    // 6. Flasheo en una sola sesión, en orden de slot.
    // Progreso en consola: una línea cada 10% de la partición
    // (sin total general: la consola no suma el plan aquí).
    // La sesión informa por trozo, igual que en la GUI.
    if !dry_run {
        let callback = progress_callback(ProgressCallbackConfig {
            step_percent: 10,
            show_overall: false,
            log_on_partition_change: false,
            sink: std::sync::Arc::new(|line: &str| clog!("{line}")),
            progress_state: None,
        });
        session.set_flash_progress(callback, 0, 0);
    }
    let mut report = flash_firmware_slots(
        &mut session,
        &mapping,
        &slots,
        erase,
        repartition,
        &selection,
        &mut |line: &str| clog!("{line}"),
    );
    session.clear_flash_progress();
    if crate::core::cancel::cancel_requested() {
        // Como en la GUI: si el fallo ES la cancelación, no
        // se muestra como FAILED; queda una sola línea clara
        // con el estado y el siguiente paso (Gemini tanda 8).
        if report
            .failed
            .as_ref()
            .is_some_and(|error| error.contains("cancelled by user"))
        {
            report.failed = None;
        }
        clog!("{}", report.display());
        clog!("Stopped by user: el flasheo se interrumpió. Las particiones listadas arriba como flasheadas ya están escritas; vuelve a flashear para el resto (el selector de particiones permite saltar las ya hechas).");
        // Cancelado: se cierra sin reiniciar.
        let _ = session.end_session();
    } else {
        clog!("{}", report.display());
        if dry_run {
            clog!("Dry-run OK (nada escrito):");
            clog!("{}", session.dry_run_plan());
            let _ = session.end_session();
        } else if report.is_success() {
            if should_reboot_after_flash(
                &report,
                dry_run,
                crate::core::cancel::cancel_requested(),
            ) {
                // Éxito con trabajo: cerrar (0x67/0x00) y pedir
                // el reinicio (0x67/0x01). El Ok solo dice que
                // la orden se envió, no que el teléfono reinició.
                match session.finish(true) {
                    Ok(()) => {
                        clog!("Flasheo OK. Orden de reinicio enviada al teléfono.")
                    }
                    Err(error) => {
                        clog!("Flasheo OK, pero falló la orden de reinicio: {error}")
                    }
                }
            } else {
                // Éxito sin trabajo (todo saltado): nada cambió,
                // no hay nada que reiniciar.
                let _ = session.end_session();
                clog!("Flasheo OK: no se escribió nada (todo saltado).");
            }
        } else {
            // Fallo real: se cierra sin reiniciar.
            let _ = session.end_session();
        }
    }
}

/// 7c. Download/Odin: borra TODOS los datos de usuario
/// (factory reset, 0x64/0x07). DESTRUCTIVO e irreversible:
/// pide confirmación explícita (por defecto NO) antes de
/// borrar de verdad; en dry-run solo valida y anota el plan,
/// sin enviar nada. Tras un borrado real el equipo se
/// reinicia solo al sistema; si el borrado falla, no se
/// reinicia.
fn odin_erase_userdata(dry_run: bool) {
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
    clog!(
        "Odin protocol v{} ({})",
        session.protocol_version,
        session.transport_description()
    );
    session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se borra nada en el equipo.");
    }
    clog!("ATENCIÓN: esto borra TODOS los datos de usuario del equipo (factory reset). No hay vuelta atrás: haz copia de lo importante antes. Tras el borrado, el equipo se reinicia solo al sistema.");
    if !crate::ask_yes_no("¿Borrar TODOS los datos de usuario?") {
        clog!("Cancelado.");
        let _ = session.end_session();
        return;
    }
    // El helper ya cierra la sesión tras un borrado real
    // (antes de reiniciar); en dry-run o si el borrado falla
    // la sesión sigue abierta y se cierra aquí.
    let mut session_closed = false;
    match session.erase_userdata_and_reboot() {
        Ok(outcome) => {
            if dry_run {
                clog!("Dry-run OK (nada borrado):");
                clog!("{}", session.dry_run_plan());
            } else {
                session_closed = true;
                clog!("Borrado OK (tamaño de sector de borrado del equipo: {}). El equipo quedó restablecido de fábrica.", outcome.sectors);
                if outcome.reboot_sent {
                    clog!("Reinicio enviado: el teléfono arranca al sistema.");
                } else {
                    clog!("No se pudo mandar el reinicio; el borrado ya se hizo, reinicia el teléfono a mano.");
                }
            }
        }
        Err(error) => clog!("Borrado falló: {error}"),
    }
    if !session_closed {
        let _ = session.end_session();
    }
}

/// 7d. Download/Odin: leer el PIT y limpiar particiones con ceros.
///
/// Flujo completo, en este orden:
///   1. Lee el PIT del equipo en Download (con reintentos del
///      handshake: el LOKE serie es inestable en el A505G) y
///      lo respalda.
///   2. Reinicia al MISMO modo Download (0x67/0x02), espera
///      a que el equipo reaparezca en Download (30 s) y
///      reabre la sesión Odin (también con reintentos). Si
///      no reaparece o no contesta LOKE, error claro y SIN
///      escribir nada.
///   3. Lista las particiones del PIT leído y deja elegir
///      por números separados por comas. userdata aparece
///      marcada como no seleccionable: solo se borra con su
///      botón propio (NandErase 0x64/0x07).
///   4. Tras confirmar, sobrescribe cada partición elegida
///      con ceros (imagen de ceros del tamaño del PIT,
///      flasheada por 0x66) y reinicia al sistema. ESTO NO
///      ES UN BORRADO: no existe ningún comando Odin
///      verificado para borrar una partición arbitraria, y
///      Odin no puede leer el contenido original antes, así
///      que NO hay backup del contenido — solo del PIT.
///      En dry-run valida y muestra el plan, sin enviar nada.
fn odin_zero_partitions(dry_run: bool) {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let mut session = match OdinSession::begin_by_id_with_retries(
        device.id,
        ODIN_OPEN_MAX_ATTEMPTS,
    ) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir Download/Odin: {error}");
            return;
        }
    };
    clog!(
        "Odin protocol v{} ({})",
        session.protocol_version,
        session.transport_description()
    );
    let pit = match session.dump_pit() {
        Ok(pit) => pit,
        Err(error) => {
            clog!("No se pudo leer el PIT: {error}");
            let _ = session.end_session();
            return;
        }
    };
    clog!("{}", pit.display());
    match crate::samsung::odin::save_pit_backup(&pit) {
        Ok(path) => clog!("PIT backup saved: {}", path.display()),
        Err(error) => clog!("PIT read, but backup failed: {error}"),
    }
    // Reinicio al mismo modo Download y reapertura: la sesión
    // vieja se cierra (finish_to_download) y el equipo
    // re-enumera con otro DeviceId.
    match session.finish_to_download() {
        Ok(()) => clog!("Equipo reiniciado a Download Mode; esperando a que reaparezca..."),
        Err(error) => clog!(
            "No se pudo devolver el equipo a Download Mode ({error}); esperando igualmente a que reaparezca..."
        ),
    }
    let Some(device) = OdinSession::wait_for_download_device(ODIN_REAPPEAR_TIMEOUT) else {
        clog!("El equipo no reapareció en Download Mode en 30 s (o se canceló la espera): sin escribir nada, vuelve a intentarlo.");
        return;
    };
    clog!("Equipo de vuelta en Download Mode: {}", device.display());
    let mut session = match OdinSession::begin_by_id_with_retries(
        device.id,
        ODIN_OPEN_MAX_ATTEMPTS,
    ) {
        Ok(session) => session,
        Err(error) => {
            clog!("El equipo reapareció, pero no se pudo reabrir Download/Odin: {error}. Sin escribir nada.");
            return;
        }
    };
    clog!(
        "Odin protocol v{} ({})",
        session.protocol_version,
        session.transport_description()
    );
    session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se envía nada al equipo.");
    }
    // Lista numerada del PIT leído: userdata marcada como no
    // seleccionable (su borrado es el NandErase de su botón
    // propio). La selección se valida contra este PIT.
    clog!(
        "Particiones del PIT ({}; {} seleccionables, userdata excluida):",
        pit.entries.len(),
        zeroable_partitions(&pit).len()
    );
    for (index, entry) in pit.entries.iter().enumerate() {
        if is_userdata_partition(entry) {
            clog!(
                "  {}. {} — NO SELECCIONABLE: userdata solo se borra con su botón propio (\"Download/Odin: borrar datos de usuario\").",
                index + 1,
                entry.display()
            );
        } else {
            clog!("  {}. {}", index + 1, entry.display());
        }
    }
    let input = ask("Números de partición a sobrescribir con ceros, separados por comas (vacío para cancelar): ");
    if input.is_empty() {
        clog!("Cancelado.");
        let _ = session.end_session();
        return;
    }
    let selected = match parse_partition_selection(&input, &pit) {
        Ok(selected) => selected,
        Err(error) => {
            clog!("Selección no válida: {error}");
            let _ = session.end_session();
            return;
        }
    };
    let names: Vec<&str> = selected.iter().map(|entry| entry.name.as_str()).collect();
    clog!("Particiones elegidas: {}", names.join(", "));
    clog!("ATENCIÓN: sobrescribir una partición con ceros es DESTRUCTIVO e irreversible: su contenido original se pierde y no se puede recuperar.");
    clog!("{ZERO_OVERWRITE_NOT_AN_ERASE}");
    clog!("No hay backup del contenido original: solo existe el backup del PIT que se guardó al leerlo.");
    if !crate::ask_yes_no("¿Sobrescribir con ceros las particiones elegidas?") {
        clog!("Cancelado.");
        let _ = session.end_session();
        return;
    }
    // El helper ya cierra la sesión y reinicia al sistema
    // tras una escritura real; en dry-run o si la escritura
    // falla la sesión sigue abierta y se cierra aquí.
    let mut session_closed = false;
    match session.overwrite_partitions_with_zeros_and_reboot(&selected) {
        Ok(outcome) => {
            if dry_run {
                clog!("Dry-run OK (nada escrito):");
                clog!("{}", session.dry_run_plan());
            } else {
                session_closed = true;
                for (name, size) in &outcome.overwritten {
                    clog!("{name}: {size} bytes de ceros escritos.");
                }
                if outcome.port_reopened {
                    clog!("Puerto serie reabierto antes de la primera escritura (sesión guardada).");
                }
                if outcome.reboot_sent {
                    clog!("Reinicio enviado: el teléfono arranca al sistema; la limpieza solo tiene efecto en el arranque normal.");
                } else {
                    clog!("No se pudo mandar el reinicio; la escritura ya se hizo, reinicia el teléfono a mano.");
                }
            }
        }
        Err(error) => {
            if dry_run {
                clog!("Dry-run (nada enviado):");
                clog!("{}", session.dry_run_plan());
            }
            clog!("Limpieza con ceros falló: {error}");
            clog!("No se reinició el equipo.");
        }
    }
    if !session_closed {
        let _ = session.end_session();
    }
}

/// 13. FRP Samsung TalkBack/Chrome (Android 14/15): imprime la
/// guía paso a paso (la mayor parte es manual en el teléfono)
/// y, cuando el usuario confirma que el equipo ya tiene ADB
/// activo, corre la mitad por ADB (sondeo de versión + bypass
/// por settings + reinicio). El intento se anota antes de la
/// mitad ADB (máximo 3 por equipo y día). Tras el reinicio hay
/// que reconectar y verificar los flags de setup, que es la
/// única confirmación real de que el bypass aplicó.
fn frp14_guide(attempts: &mut Frp14AttemptLog) {
    let guide = Frp14Guide::new();
    clog!("{}", guide.display());
    clog!("{}", attempts.display());
    let answer =
        ask("¿Completaste los pasos manuales y el equipo tiene ADB activo? (s para seguir): ");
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
    let mut opened = match open_adb_shell_console(&device) {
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
    let mut opened = match open_adb_shell_console(&device) {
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

/// 13. Spreadtrum: escribe un fichero en flash por dirección.
/// Necesita FDL1 o FDL2 corriendo. Antes de escribir lee la zona
/// y la guarda como backup (<fichero>.bak): si la lectura del
/// backup falla, no se escribe nada. Tras escribir lee la zona
/// de vuelta y la compara con lo escrito. Con dry-run solo
/// valida y anota el plan.
fn spd_write(dry_run: bool) {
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
    let path = ask("Fichero a escribir: ");
    if path.is_empty() {
        return;
    }
    let data = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            clog!("No se pudo leer {path}: {error}");
            return;
        }
    };
    if data.is_empty() || data.len() > 64 * 1024 * 1024 {
        clog!("El fichero debe tener entre 1 y 64 MiB.");
        return;
    }
    let address_text = ask("Dirección (hex 0x... o decimal): ");
    if address_text.is_empty() {
        return;
    }
    let address = match parse_u32(&address_text) {
        Some(value) => value,
        None => {
            clog!("Dirección no válida: {address_text}");
            return;
        }
    };
    let feature_answer = ask(
        "¿FDL de feature phone (SC6531E), ignorar el error 0xA4 tras END_DATA? (s para sí): ",
    );
    let feature_phone = matches!(
        feature_answer.to_lowercase().as_str(),
        "s" | "si" | "sí"
    );
    clog!(
        "  escribir {} bytes en 0x{address:08x} (backup en {path}.bak) {}",
        data.len(),
        if dry_run { "(dry-run)" } else { "DE VERDAD" }
    );
    let answer = ask("¿Escribir? (s para sí): ");
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        clog!("Cancelado.");
        return;
    }
    session.set_ignore_flash_cfg_error(feature_phone);
    if !dry_run {
        let backup_path = format!("{path}.bak");
        match session.read_flash(address, 0, data.len()) {
            Ok(backup) => match std::fs::write(&backup_path, &backup) {
                Ok(()) => clog!(
                    "Backup de 0x{address:08x} ({} bytes) guardado en {backup_path}.",
                    backup.len()
                ),
                Err(error) => {
                    clog!("No se pudo guardar el backup {backup_path}: {error}");
                    return;
                }
            },
            Err(error) => {
                clog!("La lectura del backup falló, no se escribe nada: {error}");
                return;
            }
        }
    }
    match session.write_flash(address, &data) {
        Ok(()) => {
            if dry_run {
                clog!("Dry-run OK (nada escrito):");
                clog!("{}", session.dry_run_plan());
            } else {
                match session.read_flash(address, 0, data.len()) {
                    Ok(back) => {
                        if back == data {
                            clog!(
                                "Escritura OK ({} bytes en 0x{address:08x}), readback coincide.",
                                data.len()
                            );
                        } else {
                            clog!(
                                "Escritura hecha ({} bytes en 0x{address:08x}) pero el readback DIFIERE: no reinicies, restaura el backup.",
                                data.len()
                            );
                        }
                    }
                    Err(error) => clog!(
                        "Escritura OK ({} bytes en 0x{address:08x}), pero el readback falló: {error}",
                        data.len()
                    ),
                }
            }
        }
        Err(error) => clog!("La escritura falló: {error}"),
    }
}

/// Elige un MTK en BROM/Preloader para los procedimientos MTK de
/// consola. Si no hay ninguno conectado, NO falla con "No device
/// selected": espera a que aparezca el puerto MTK (el usuario
/// conecta o enciende el teléfono en ese modo; Ctrl+C para
/// cancelar) y solo entonces sigue. Si el puerto aparece como COM
/// (driver VCOM), lo dice y devuelve None: ese equipo va por el
/// flujo BROM por serie, no por USB.
/// Espera al puerto MTK (USB o serie) y abre la sesión BROM por
/// el transporte que apareció: un solo punto de entrada para
/// todos los trabajos MTK de la consola (Read Info y cadena DA).
/// None si se cancela o no aparece nada.
fn pick_mtk_brom_session() -> Option<MtkBromSession> {
    let devices = find_mediatek_devices();
    if !devices.is_empty() {
        let device = pick_device(&devices)?;
        return match open_mtk_brom(PortAppearance::Usb(device)) {
            Ok(session) => Some(session),
            Err(error) => {
                clog!("No se pudo abrir BROM: {error}");
                None
            }
        };
    }
    clog!("No hay ningún MTK en BROM/Preloader conectado. Esperando a que aparezca el puerto MTK (conecta o enciende el teléfono en modo BROM/Preloader; Ctrl+C para cancelar)...");
    match wait_for_mtk_port(MTK_PORT_WAIT_TIMEOUT) {
        Some(appearance) => {
            if let PortAppearance::Serial(port) = &appearance {
                clog!("El puerto MTK apareció como {port} (driver VCOM): usando la conexión serie.");
            }
            match open_mtk_brom(appearance) {
                Ok(session) => Some(session),
                Err(error) => {
                    clog!("No se pudo abrir BROM: {error}");
                    None
                }
            }
        }
        None => {
            if let Some(port) = find_mtk_serial_port() {
                clog!("No apareció ningún puerto MTK en 120 s. Hay un puerto serie MTK ({port}).");
            } else {
                clog!("No apareció ningún puerto MTK en 120 s.");
            }
            None
        }
    }
}

/// Imprime el bloque de info BROM por la sesión ya abierta
/// (handshake + chip info + target config + ME ID + DeviceInfo):
/// lo mismo por USB que por serie, con las mismas líneas. La
/// comparten la acción 10 (Read Info) y la 14 (BROM por serie).
fn print_mtk_brom_info(session: &mut MtkBromSession) {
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
    match read_mtk_info(session) {
        Ok(info) => clog!("{}", info.display()),
        Err(error) => clog!("Información del equipo falló: {error}"),
    }
}

/// 10. MTK: handshake BROM, chip info, target config, ME ID e
/// información del equipo.
fn mtk_brom_info() {
    let Some(mut session) = pick_mtk_brom_session() else {
        return;
    };
    print_mtk_brom_info(&mut session);
}

/// 14. MTK: handshake BROM por puerto serie COM (para equipos
/// que no enumeran por USB o van con el driver VCOM). Conecta
/// el equipo apagado: el puerto aparece al enchufarlo. La
/// auto-detección puntúa por VID/PID; si no aparece ningún
/// puerto, pide el nombre a mano (p. ej. COM3). El handshake
/// se lanza en cuanto se abre el puerto: el preloader solo
/// escucha al arrancar. 115200 8N1, sin tocar RTS/DTR.
fn mtk_brom_serial_info() {
    let session = match BromSerialSession::open() {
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
    let mut session = MtkBromSession::Serial(session);
    print_mtk_brom_info(&mut session);
}

/// Cadena DA de consola, con sus tablas: la sesión DA2 en
/// marcha con la GPT/PMT leída, lista para operar. Quien la
/// recibe hace su operación y luego llama a finish().
struct ConsoleDaChain {
    session: DaSession,
    gpt: Option<GptTable>,
    pmt: Option<PmtTable>,
    /// Dispositivo del catálogo elegido para la cadena (None
    /// = sin dispositivo: DA por defecto y conjunto "Wipe
    /// data" por defecto). Lo usan los modos de borrado.
    device: Option<MtkDevice>,
}

/// Elige un dispositivo del catálogo MTK para el
/// procedimiento (su DA/preloader y su conjunto "Wipe
/// data"). None exterior = cancelado (Esc/Ctrl+C): no se
/// sigue; Some(None) = sin dispositivo (DA por defecto);
/// Some(Some(device)) = ese dispositivo.
fn pick_mtk_catalog_device() -> Option<Option<MtkDevice>> {
    let devices = embedded_devices();
    let mut items: Vec<String> =
        vec!["(sin dispositivo: DA por defecto)".to_string()];
    items.extend(devices.iter().map(|device| device.display()));
    let selection = Select::new()
        .with_prompt("Dispositivo del catálogo (flechas + Enter, Esc para cancelar)")
        .items(&items)
        .default(0)
        .interact_opt();
    match selection {
        Ok(Some(0)) => Some(None),
        Ok(Some(index)) => devices.get(index - 1).cloned().map(Some),
        Ok(None) | Err(_) => None,
    }
}

/// Cadena DA de consola (espejo de main.rs::probe_da y de
/// panels_mtk.rs::run_da_chain): elige el equipo en
/// BROM/Preloader, abre el BROM, lee el chip info, sube la
/// DA1, arranca la DA2 y lee la flash info + GPT/PMT. Antes
/// pregunta el dispositivo del catálogo (su DA y su
/// preloader son la sugerencia) y el preloader (para el EMI
/// si la DA pide configuración DRAM). None si algo falló (el
/// motivo ya quedó en el log). Sin DA2 corriendo y sin flash
/// info no hay cadena: sin límites no se escribe ni se borra
/// nada. Solo cubre la DA legacy (como probe_da): la XML
/// solo hace wait_start + runtime.
fn mtk_da_chain() -> Option<ConsoleDaChain> {
    let Some(session) = pick_mtk_brom_session() else {
        return None;
    };
    // Dispositivo del catálogo (opcional): su DA y su
    // preloader son la sugerencia inicial (el usuario puede
    // poner otra ruta: Enter vacío acepta la sugerencia).
    let Some(catalog_device) = pick_mtk_catalog_device() else {
        return None;
    };
    let (default_da, using_catalog_da) = match catalog_device
        .as_ref()
        .and_then(|device| device.da_path())
    {
        Some(path) => (path.to_string_lossy().into_owned(), true),
        None => (default_da_path(), false),
    };
    if !using_catalog_da {
        if let DefaultAssetPath::Missing(name) = default_da_status() {
            clog!("Aviso: el DA por defecto no está en disco ({name}): pon la ruta a mano.");
        }
    }
    if let Some(device) = &catalog_device {
        clog!("Dispositivo del catálogo: {}", device.detail());
    }
    let Some(path) = ask_or_cancel("Ruta del fichero DA", &default_da) else {
        return None;
    };
    let preloader_suggestion = catalog_device
        .as_ref()
        .and_then(|device| device.preloader.clone())
        .unwrap_or_default();
    let Some(preloader_path) = ask_or_cancel(
        "Ruta del preloader (vacío = sin preloader, sin EMI)",
        &preloader_suggestion,
    ) else {
        return None;
    };
    let preloader_path = preloader_path.trim().to_string();
    let Some(auth_path) = ask_or_cancel(
        "Ruta del fichero auth (vacío = sin auth, sin SEND_AUTH)",
        "",
    ) else {
        return None;
    };
    let auth_path = auth_path.trim().to_string();
    let mut session = session;
    if let Err(error) = session.handshake() {
        clog!("Handshake BROM falló: {error}");
        return None;
    }
    let hw_code = match session.chip_info() {
        Ok(info) => {
            clog!("{}", info.display());
            info.hw_code
        }
        Err(error) => {
            clog!("chip info falló: {error}");
            return None;
        }
    };
    let brom_ver = match session.brom_version() {
        Ok(version) => version,
        Err(error) => {
            clog!("BROM version falló: {error} (usando 0)");
            0
        }
    };
    let bl_ver = match session.preloader_version() {
        Ok(version) => version,
        Err(error) => {
            clog!("preloader version falló: {error} (usando 0)");
            0
        }
    };
    // Qué DA usar lo decide el chip: la ruta pedida es solo la
    // pista (si no cubre el chip, se busca solo entre los DA
    // del paquete y de la carpeta mtk-da/).
    let selection = match select_da_for_hw_code(hw_code, &path) {
        Ok(selection) => selection,
        Err(error) => {
            clog!("DA select falló: {error}");
            return None;
        }
    };
    if selection.auto_picked {
        clog!(
            "DA auto: {} (la ruta pedida no cubría el chip)",
            selection.path
        );
    } else {
        clog!("DA: {}", selection.path);
    }
    let da_file = selection.data;
    let da = selection.file;
    let Some(entry) = da.find_entry_for_brom_hw_code(hw_code) else {
        clog!("no hay entrada DA para hw_code 0x{hw_code:04x}");
        return None;
    };
    let Some(region) = entry.regions.get(entry.da1_index()) else {
        clog!("La entrada DA no tiene región DA1");
        return None;
    };
    let Some(da1) = da.da1_bytes(&da_file, entry) else {
        clog!("La entrada DA no tiene bytes DA1");
        return None;
    };
    let da2 = da.da2_bytes(&da_file, entry);
    let da2_region = entry.regions.get(entry.da2_index());
    // Auth de DAA (SEND_AUTH 0xE2), solo si se dio un fichero:
    // con DAA activo el BROM rechaza la DA sin auth previo
    // (0x7017). Si el target_config no se puede leer, se envía
    // igual: el fichero es una petición explícita del usuario y
    // el BROM es la autoridad final sobre si el auth es válido.
    // Si dice DAA off, no se envía. Sin fichero, el flujo sigue
    // como antes.
    if !auth_path.is_empty() {
        let send = match session.target_config() {
            Ok(config) => {
                if config.daa {
                    true
                } else {
                    clog!("DAA off, no se envía el auth.");
                    false
                }
            }
            Err(error) => {
                clog!("target config falló: {error} (se envía el auth igual)");
                true
            }
        };
        if send {
            match crate::mtk::read_auth_file(&auth_path) {
                Ok(auth_data) => {
                    if let Err(error) = session.send_auth(&auth_data) {
                        clog!("send_auth falló: {error}");
                        return None;
                    }
                    clog!("auth aceptado (SEND_AUTH OK)");
                }
                Err(error) => {
                    clog!("No se pudo leer el auth {auth_path}: {error}");
                    return None;
                }
            }
        }
    }
    if let Err(error) = session.send_da(region.load_address, da1, region.sig_len) {
        clog!("send_da falló: {error}");
        return None;
    }
    if let Err(error) = session.jump_da(region.load_address) {
        clog!("jump_da falló: {error}");
        return None;
    }
    clog!("DA subida, saltando a 0x{:08x}", region.load_address);
    // Blob EMI del preloader, solo si se dio uno: sin él, el
    // flujo 0xBC3 se para con el id DRAM. Lo usan la DA legacy
    // (send_setup_with_dram) y la XFlash (setup_da1).
    let emi = if preloader_path.is_empty() {
        None
    } else {
        match std::fs::read(&preloader_path) {
            Ok(bytes) => match extract_emi(&bytes, false) {
                Some(blob) => {
                    clog!(
                        "EMI blob del preloader (versión 0x{:x}, {} bytes)",
                        blob.version,
                        blob.data.len()
                    );
                    Some(blob)
                }
                None => {
                    clog!("Sin blob EMI en el preloader; el setup DRAM fallará si la DA lo pide.");
                    None
                }
            },
            Err(error) => {
                clog!("No se pudo leer el preloader {preloader_path}: {error}");
                None
            }
        }
    };
    // Protocolo por chip (damode): la tabla dice si el chip
    // habla Legacy, XFlash o XML. Si el chip no está en la
    // tabla, se cae al marcador del fichero (V6 -> XML, resto
    // -> Legacy); un fichero sin marcador no se arranca.
    let damode = match damode_for_brom_hw_code(hw_code) {
        Some(damode) => {
            if let Some(chip) = chip_for_brom_hw_code(hw_code) {
                clog!(
                    "Chip {}: protocolo {} (dacode 0x{:04x})",
                    chip.name,
                    damode.label(),
                    chip.dacode
                );
            }
            damode
        }
        None => match da_file_kind(&da_file) {
            DaKind::V6 => DaMode::Xml,
            DaKind::Legacy => DaMode::Legacy,
            DaKind::Unknown => {
                clog!(
                    "chip 0x{hw_code:04x} no está en la tabla de chips y el fichero DA no se reconoce"
                );
                return None;
            }
        },
    };
    let channel = session.into_channel();
    match damode {
        DaMode::Legacy => match DaSession::start(channel) {
            Ok(mut da_session) => {
                if let Some(info) = &da_session.info {
                    clog!("    {}", info.display());
                }
                if let Some(da1_info) = &da_session.da1_info {
                    clog!("    {}", da1_info.display());
                }
                da_session.hw_code = Some(hw_code);
                let flash_type = da_session
                    .da1_info
                    .as_ref()
                    .map_or(LegacyFlashType::Unknown, |info| info.flash_type);
                let mut da2_running = false;
                if let (Some(da2), Some(da2_region)) = (da2, da2_region) {
                    match da_session.send_setup_with_dram(
                        hw_code,
                        brom_ver,
                        bl_ver,
                        flash_type,
                        emi.as_ref(),
                    ) {
                        Ok(dram) => {
                            match dram {
                                Some(dram) => clog!(
                                    "DRAM configurada: ret {} tipo 0x{:02x} chip_select {} tamaño {} (checksum 0x{:04x})",
                                    dram.ret,
                                    dram.ram_type,
                                    dram.chip_select,
                                    human_size(dram.size),
                                    dram.checksum
                                ),
                                None => clog!("No hace falta configuración DRAM."),
                            }
                            if let Err(error) = da_session.expect_soc_ok() {
                                clog!("DA setup no aceptado (SOC_OK): {error}");
                            } else if let Err(error) =
                                da_session.boot_to_da2(da2, da2_region.load_address)
                            {
                                clog!("DA2 boot falló: {error}");
                            } else {
                                da2_running = true;
                                clog!("DA2 corriendo");
                            }
                        }
                        Err(error) => {
                            clog!("DA setup falló: {error}");
                        }
                    }
                } else {
                    clog!("La entrada DA no tiene bytes DA2");
                }
                let mut gpt = None;
                let mut pmt = None;
                if da2_running {
                    match da_session.read_flash_info() {
                        Ok(flash_info) => {
                            clog!("    {}", flash_info.display());
                            if matches!(flash_info.kind, FlashKind::Emmc | FlashKind::Ufs) {
                                if let Some(total) = flash_info.total_size_bytes {
                                    gpt = console_read_gpt(&mut da_session, total);
                                }
                            }
                            if matches!(flash_info.kind, FlashKind::Nand) {
                                pmt = console_read_pmt(&mut da_session);
                            }
                        }
                        Err(error) => {
                            clog!("read_flash_info falló: {error}");
                        }
                    }
                }
                if da2_running && da_session.flash_info.is_some() {
                    return Some(ConsoleDaChain {
                        session: da_session,
                        gpt,
                        pmt,
                        device: catalog_device,
                    });
                }
                match da_session.finish() {
                    Ok(()) => clog!("DA finished"),
                    Err(error) => clog!("DA finish falló: {error}"),
                }
                None
            }
            Err(error) => {
                clog!("DA start falló: {error}");
                None
            }
        },
        DaMode::XFlash => {
            // La DA1 XFlash ya escucha tras el jump: sync +
            // setup + DA2 + flash info + GPT. No devuelve
            // ConsoleDaChain (la sesión XFlash aún no se unifica
            // con la legacy para borrar/escribir particiones).
            let mut xf = XFlashSession::start(channel);
            xf.set_dacode(entry.hw_code as u32);
            match xf.get_packet_length() {
                Ok((write, read)) => clog!("XFlash packet length: write {write}, read {read}"),
                Err(error) => {
                    clog!("XFlash packet length falló: {error}");
                    // Apagar la DA antes de soltar la sesión:
                    // si no, el equipo queda en modo DA.
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            match xf.setup_da1(emi.as_ref().map(|blob| blob.data.as_slice())) {
                Ok(()) => clog!("XFlash DA1 setup OK"),
                Err(error) => {
                    clog!("XFlash DA1 setup falló: {error}");
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            let (Some(da2), Some(da2_region)) = (da2, da2_region) else {
                clog!("La entrada DA no tiene bytes DA2");
                let _ = xf.shutdown(false, false, DaBootMode::Normal);
                return None;
            };
            match xf.boot_to_da2(da2, da2_region.load_address) {
                Ok(()) => clog!("DA2 corriendo"),
                Err(error) => {
                    clog!("XFlash DA2 boot falló: {error}");
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            match xf.get_storage_info() {
                Ok(flash_info) => {
                    clog!("    {}", flash_info.display());
                    if matches!(flash_info.kind, FlashKind::Emmc | FlashKind::Ufs) {
                        if let Some(total) = flash_info.total_size_bytes {
                            let _ = console_read_gpt_xflash(&mut xf, total, flash_info.kind);
                        }
                    }
                    if matches!(flash_info.kind, FlashKind::Nand) {
                        clog!("NAND: la lectura PMT en XFlash aún no está implementada.");
                    }
                }
                Err(error) => {
                    clog!("XFlash storage info falló: {error}");
                }
            }
            match xf.shutdown(false, false, DaBootMode::Normal) {
                Ok(()) => clog!("XFlash DA finished"),
                Err(error) => {
                    clog!("XFlash shutdown falló: {error}");
                }
            }
            clog!("XFlash: DA corriendo y flash leída OK. Las operaciones por partición en XFlash necesitan la unificación de sesiones (siguiente paso).");
            None
        }
        DaMode::Xml => {
            let mut xml = XmlSession::start(channel);
            match xml.wait_start() {
                Ok(()) => {
                    clog!("    XML DA ready");
                    match xml.set_runtime_parameter() {
                        Ok(()) => clog!("    runtime parameter set"),
                        Err(error) => {
                            clog!("    set runtime parameter falló: {error}");
                        }
                    }
                }
                Err(error) => clog!("    XML DA start falló: {error}"),
            }
            clog!("XML DA: no flash info is read here (same as the console probe).");
            None
        }
    }
}

/// Lee la GPT del equipo por la DA (espejo de
/// main.rs::probe_gpt, pero devuelve la tabla): primeros 34
/// sectores, con sector de 512 bytes primero y 4096 si no hay
/// GPT. Solo se llama con el tamaño del flash ya conocido.
fn console_read_gpt(da: &mut DaSession, total_size_bytes: u64) -> Option<GptTable> {
    read_gpt_table_with_reader(
        total_size_bytes,
        &mut |bytes_needed| da.read_flash(0, bytes_needed),
        &mut |event| match event {
            GptReadEvent::Found {
                partition_count,
                sector_size,
            } => {
                clog!(
                    "    GPT ({} particiones, sector {}):",
                    partition_count,
                    sector_size
                );
            }
            GptReadEvent::Partition(display) => {
                clog!("      {display}");
            }
            GptReadEvent::ParseFailed { sector_size, error } => {
                clog!("    GPT parse falló (sector {sector_size}): {error}");
            }
            GptReadEvent::ReadFailed { sector_size, error } => {
                clog!("    GPT read falló (sector {sector_size}): {error}");
            }
        },
    )
}

/// Lee la GPT del equipo por la DA XFlash (espejo de
/// console_read_gpt): primeros 34 sectores por lectura cruda
/// del área de usuario, con sector de 512 primero y 4096 si
/// no hay GPT. Solo se llama con el tamaño del flash ya
/// conocido.
fn console_read_gpt_xflash(
    xf: &mut XFlashSession,
    total_size_bytes: u64,
    kind: FlashKind,
) -> Option<GptTable> {
    let Ok((storage, parttype)) = xf_user_area_params(kind) else {
        clog!("XFlash GPT: tipo de flash desconocido, sin parámetros de área de usuario");
        return None;
    };
    read_gpt_table_with_reader(
        total_size_bytes,
        &mut |bytes_needed| xf.read_data(storage, parttype, 0, bytes_needed as u64),
        &mut |event| match event {
            GptReadEvent::Found {
                partition_count,
                sector_size,
            } => {
                clog!(
                    "    GPT ({} particiones, sector {}):",
                    partition_count,
                    sector_size
                );
            }
            GptReadEvent::Partition(display) => {
                clog!("      {display}");
            }
            GptReadEvent::ParseFailed { sector_size, error } => {
                clog!("    GPT parse falló (sector {sector_size}): {error}");
            }
            GptReadEvent::ReadFailed { sector_size, error } => {
                clog!("    GPT read falló (sector {sector_size}): {error}");
            }
        },
    )
}

/// Lee la PMT del equipo por la DA (espejo de
/// main.rs::probe_pmt, pero devuelve la tabla): solo tiene
/// sentido en NAND, donde no hay GPT.
fn console_read_pmt(da: &mut DaSession) -> Option<PmtTable> {
    read_pmt_table_with_reader(
        || da.read_pmt(),
        &mut |event| match event {
            PmtReadEvent::Found { partition_count } => {
                clog!("    PMT ({} particiones):", partition_count);
            }
            PmtReadEvent::Partition(display) => {
                clog!("      {display}");
            }
            PmtReadEvent::ReadFailed { error } => {
                clog!("    PMT read falló: {error}");
            }
        },
    )
}

/// (dirección, tamaño) de una partición por nombre: por GPT
/// primero y por PMT si no está en la GPT. None si no está
/// en ninguna tabla.
fn mtk_partition_range(
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
) -> Option<(u64, u64)> {
    if let Some(table) = gpt {
        if let Ok(found) = resolve_partition(name, table) {
            return Some(found);
        }
    }
    if let Some(table) = pmt {
        if let Some(partition) = table.find(name) {
            return Some((partition.offset_bytes, partition.size_bytes));
        }
    }
    None
}

/// MTK: listar particiones (GPT/PMT) del equipo por la DA.
/// Solo lectura: la cadena ya imprime las tablas al leerlas.
fn mtk_list_partitions() {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    if chain.gpt.is_none() && chain.pmt.is_none() {
        clog!("No se leyó ninguna tabla de particiones (ni GPT ni PMT).");
    }
    match chain.session.finish() {
        Ok(()) => clog!("DA finished"),
        Err(error) => clog!("DA finish falló: {error}"),
    }
}

/// MTK: Partition manager (submenú): listar particiones,
/// los tres modos de borrado (Wipe FRP / Wipe data / Wipe
/// FRP and data), borrar una partición por nombre y
/// restaurar una copia. Cada acción abre su propia cadena
/// DA (con su dispositivo del catálogo).
fn mtk_partition_manager(dry_run: bool) {
    loop {
        clog!();
        clog!("--- MTK: Partition manager ---");
        let items = [
            "Listar particiones",
            "Wipe FRP",
            "Wipe data",
            "Wipe FRP and data",
            "Borrar una partición por nombre",
            "Restaurar copia de partición (.bin raw o sparse)",
            "Volver",
        ];
        let selection = Select::new()
            .with_prompt("Elige una acción (flechas + Enter, Esc para volver)")
            .items(&items)
            .default(0)
            .interact_opt();
        let index = match selection {
            Ok(Some(index)) => index,
            Ok(None) => return,
            Err(_) => return,
        };
        match index {
            0 => mtk_list_partitions(),
            1 => mtk_wipe_mode(MtkEraseMode::Frp, dry_run),
            2 => mtk_wipe_mode(MtkEraseMode::Userdata, dry_run),
            3 => mtk_wipe_mode(MtkEraseMode::FrpAndUserdata, dry_run),
            4 => {
                let Some(name) = ask_or_cancel("Partición a borrar", "frp") else {
                    continue;
                };
                let name = name.trim().to_string();
                if name.is_empty() {
                    clog!("Cancelado: nombre vacío.");
                    continue;
                }
                mtk_erase_partition(&name, dry_run);
            }
            5 => mtk_restore_partition_backup(dry_run),
            _ => return,
        }
    }
}

/// Copia de seguridad de una partición antes de borrarla
/// (fase 1 del borrado en dos fases). Devuelve Ok(Some(resumen))
/// si se guardó copia, Ok(None) si no tocaba copia (userdata
/// sin sparse) o si solo se anotó el plan (dry-run), y
/// Err(motivo) si la copia falló: el llamador cancela el
/// borrado. `dir` es None en dry-run (no se copia nada).
fn console_backup_partition(
    chain: &mut ConsoleDaChain,
    name: &str,
    sparse_userdata: bool,
    dir: Option<&Path>,
    dry_run: bool,
) -> Result<Option<String>, String> {
    match erase_backup_plan(name, sparse_userdata) {
        EraseBackupPlan::Skip => {
            if dry_run {
                clog!("Plan de backup: sin copia de userdata (sparse no pedido).");
            } else {
                clog!("Copia de userdata omitida (sparse no pedido): se borra userdata sin copia.");
            }
            Ok(None)
        }
        EraseBackupPlan::Raw => {
            if dry_run {
                clog!("Plan de backup: copia raw completa de la partición.");
                return Ok(None);
            }
            let Some(dir) = dir else {
                return Err("sin directorio de backup".to_string());
            };
            backup_partition_to_file(
                &mut chain.session,
                name,
                chain.gpt.as_ref(),
                chain.pmt.as_ref(),
                dir,
            )
            .map(|info| Some(info.display()))
            .map_err(|error| error.to_string())
        }
        EraseBackupPlan::Sparse => {
            if dry_run {
                clog!("Plan de backup: imagen sparse de userdata (solo bloques con datos).");
                return Ok(None);
            }
            let Some(dir) = dir else {
                return Err("sin directorio de backup".to_string());
            };
            backup_partition_to_sparse_file(
                &mut chain.session,
                name,
                chain.gpt.as_ref(),
                chain.pmt.as_ref(),
                dir,
            )
            .map(|info| Some(info.display()))
            .map_err(|error| error.to_string())
        }
    }
}

/// Comprobación puntual tras el borrado: relee los primeros
/// 4 KiB y verifica que están a cero (sin relectura
/// completa: en particiones de varios GB no es viable).
fn console_spot_check(chain: &mut ConsoleDaChain, name: &str) {
    match mtk_partition_range(chain.gpt.as_ref(), chain.pmt.as_ref(), name) {
        Some((address, _size)) => match u32::try_from(address) {
            Ok(address32) => match chain.session.read_flash(address32, 4096) {
                Ok(bytes) => {
                    if bytes.iter().all(|byte| *byte == 0) {
                        clog!("Spot-check OK ({name}): los primeros 4 KiB se leen como cero.");
                    } else {
                        clog!("AVISO: spot-check FALLÓ ({name}): los primeros 4 KiB no son todo ceros tras el borrado.");
                    }
                }
                Err(error) => {
                    clog!("Spot-check falló al leer ({name}): {error}");
                }
            },
            Err(_) => {
                clog!("Spot-check omitido ({name}): la dirección no cabe en u32.");
            }
        },
        None => {
            clog!("Spot-check omitido ({name}): partición no encontrada en las tablas.");
        }
    }
}

/// MTK: borrado por modos (Wipe FRP / Wipe data / Wipe FRP
/// and data) por la DA legacy. DESTRUCTIVO, en dos fases en
/// una sola sesión: primero la copia de seguridad de TODAS
/// las particiones del plan (si una falla, no se borra
/// nada) y luego el borrado en orden (FRP primero, userdata
/// la última), con spot-check por partición. Si un borrado
/// falla, se para el resto del plan. El plan sale del modo +
/// el conjunto del modelo del catálogo (procedures.rs); la
/// tabla leída del equipo solo confirma que existen. En
/// dry-run solo valida y anota el plan.
fn mtk_wipe_mode(mode: MtkEraseMode, dry_run: bool) {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    chain.session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se borra nada en el equipo ni se copia nada a disco.");
    }
    let catalog_set = chain
        .device
        .as_ref()
        .and_then(|device| device.wipe_data_partitions.clone());
    let (to_erase, missing, confirmed) = mode.erase_list(
        catalog_set.as_deref(),
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
    );
    clog!("Modo: {}", mode.label());
    if let Some(device) = &chain.device {
        clog!("Dispositivo del catálogo: {}", device.detail());
    }
    if confirmed {
        clog!("Conjunto \"Wipe data\" confirmado por el catálogo del modelo (recovery).");
    } else if matches!(
        mode,
        MtkEraseMode::Userdata | MtkEraseMode::FrpAndUserdata
    ) {
        clog!("Conjunto \"Wipe data\" por defecto (solo userdata): el modelo no tiene conjunto curado todavía.");
    }
    if !missing.is_empty() {
        clog!(
            "Particiones del conjunto no encontradas en la tabla del equipo (se saltan): {}.",
            missing.join(", ")
        );
    }
    if to_erase.is_empty() {
        clog!("Nada que borrar: ninguna partición del plan está en la tabla del equipo.");
        let _ = chain.session.finish();
        return;
    }
    clog!("Particiones a borrar (en orden): {}.", to_erase.join(", "));
    let has_userdata = to_erase.iter().any(|name| is_userdata_name(name));
    if has_userdata {
        clog!("ATENCIÓN: esto borra TODOS los datos de usuario del equipo (factory reset). No hay vuelta atrás: haz copia de lo importante antes.");
    } else {
        clog!("ATENCIÓN: esto borra la partición frp del equipo. No hay vuelta atrás.");
    }
    if !crate::ask_yes_no(&format!("¿Borrar {}?", to_erase.join(", "))) {
        clog!("Cancelado.");
        let _ = chain.session.finish();
        return;
    }
    let sparse_userdata = if has_userdata {
        crate::ask_yes_no("¿Hacer backup sparse de userdata antes de borrar? (opcional: solo se guardan los bloques con datos)")
    } else {
        false
    };
    // Fase 1: copias de todas las particiones del plan. Si
    // una falla, no se borra nada.
    let backup_dir = if dry_run {
        None
    } else {
        match default_backup_dir("partition-backups") {
            Ok(dir) => Some(dir),
            Err(error) => {
                clog!("Borrado cancelado: no se pudo localizar el directorio de backup: {error}");
                let _ = chain.session.finish();
                return;
            }
        }
    };
    for name in &to_erase {
        match console_backup_partition(
            &mut chain,
            name,
            sparse_userdata,
            backup_dir.as_deref(),
            dry_run,
        ) {
            Ok(Some(info)) => clog!("Copia guardada: {info}"),
            Ok(None) => {}
            Err(error) => {
                clog!("Borrado cancelado: la copia de {name} falló: {error}. No se borró nada.");
                let _ = chain.session.finish();
                return;
            }
        }
    }
    // Fase 2: borrado en orden, con spot-check por
    // partición. Si uno falla, se para el resto del plan.
    for name in &to_erase {
        match chain
            .session
            .erase_partition_any(name, chain.gpt.as_ref(), chain.pmt.as_ref())
        {
            Ok(()) => {
                if dry_run {
                    clog!("Dry-run OK (nada borrado): {name} planeado.");
                } else {
                    clog!("Partición {name} borrada.");
                    console_spot_check(&mut chain, name);
                }
            }
            Err(error) => {
                clog!("Borrado falló en {name}: {error}. Se para el resto del plan.");
                let _ = chain.session.finish();
                return;
            }
        }
    }
    if dry_run {
        clog!("Dry-run OK (nada borrado):");
        clog!("{}", chain.session.dry_run_plan());
    }
    match chain.session.finish() {
        Ok(()) => clog!("DA finished"),
        Err(error) => clog!("DA finish falló: {error}"),
    }
}

/// MTK: borrar una partición por nombre (frp o userdata) por
/// la DA legacy. DESTRUCTIVO: copia de seguridad en disco
/// antes de borrar (si falla, se cancela) y confirmación
/// explícita (por defecto NO). Userdata solo se copia en
/// sparse y solo si se pide (opcional); sin esa opción se
/// borra sin copia. Tras el borrado se releen los primeros
/// 4 KiB y se verifica que están a cero (spot-check: una
/// relectura completa de userdata, de varios GB, no es
/// viable). En dry-run solo valida y anota el plan, sin
/// copiar ni borrar nada. El borrado es crudo por rango
/// (FORMAT_CMD 0xD4), NO el NandErase dedicado de Odin (que
/// solo existe para userdata en Samsung Download).
fn mtk_erase_partition(name: &str, dry_run: bool) {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    chain.session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se borra nada en el equipo ni se copia nada a disco.");
    }
    // Qué se va a borrar, antes de pedir confirmación: offset
    // y tamaño de la tabla (GPT o PMT). Si la partición no
    // está en ninguna tabla, se sigue: el backup y el borrado
    // dirán el error real.
    match mtk_partition_range(chain.gpt.as_ref(), chain.pmt.as_ref(), name) {
        Some((address, size)) => {
            clog!("Partición {name}: offset 0x{address:x}, {size} bytes.");
        }
        None => {
            clog!("Partición {name}: no está en la tabla GPT ni PMT leída.");
        }
    }
    if is_critical_partition_name(name) {
        clog!("ATENCIÓN: {name} es una partición crítica (sin arranque o sin IMEI si se pierde).");
        if !crate::ask_yes_no(&format!(
            "¿Borrar la partición crítica {name} de verdad?"
        )) {
            clog!("Cancelado.");
            let _ = chain.session.finish();
            return;
        }
    }
    if is_userdata_name(name) {
        clog!("ATENCIÓN: esto borra TODOS los datos de usuario del equipo (factory reset). No hay vuelta atrás: haz copia de lo importante antes.");
    } else {
        clog!("ATENCIÓN: esto borra la partición {name} del equipo. No hay vuelta atrás.");
    }
    if !crate::ask_yes_no(&format!("¿Borrar la partición {name}?")) {
        clog!("Cancelado.");
        let _ = chain.session.finish();
        return;
    }
    let sparse_userdata = if is_userdata_name(name) {
        crate::ask_yes_no("¿Hacer backup sparse de userdata antes de borrar? (opcional: solo se guardan los bloques con datos)")
    } else {
        false
    };
    let backup_dir = if dry_run {
        None
    } else {
        match default_backup_dir("partition-backups") {
            Ok(dir) => Some(dir),
            Err(error) => {
                clog!("Borrado cancelado: no se pudo localizar el directorio de backup: {error}");
                let _ = chain.session.finish();
                return;
            }
        }
    };
    match console_backup_partition(
        &mut chain,
        name,
        sparse_userdata,
        backup_dir.as_deref(),
        dry_run,
    ) {
        Ok(Some(info)) => clog!("Copia guardada: {info}"),
        Ok(None) => {}
        Err(error) => {
            clog!("Borrado cancelado: la copia falló: {error}. No se borró nada.");
            let _ = chain.session.finish();
            return;
        }
    }
    match chain
        .session
        .erase_partition_any(name, chain.gpt.as_ref(), chain.pmt.as_ref())
    {
        Ok(()) => {
            if dry_run {
                clog!("Dry-run OK (nada borrado):");
                clog!("{}", chain.session.dry_run_plan());
            } else {
                clog!("Partición {name} borrada.");
                // Comprobación puntual: primeros 4 KiB a cero.
                console_spot_check(&mut chain, name);
            }
        }
        Err(error) => clog!("Borrado falló: {error}"),
    }
    match chain.session.finish() {
        Ok(()) => clog!("DA finished"),
        Err(error) => clog!("DA finish falló: {error}"),
    }
}

/// Restaurar una partición desde una copia .bin (raw o
/// sparse) por consola: pide la ruta de la copia, la
/// inspecciona (sidecar + formato + tamaño + SHA-256) y, si
/// no trae partición en el sidecar, pide el nombre. La
/// copia se verifica entera antes de escribir nada; el
/// tamaño tiene que ser exactamente el de la partición.
fn mtk_restore_partition_backup(dry_run: bool) {
    let Some(path) = ask_or_cancel("Ruta de la copia (.bin)", "") else {
        return;
    };
    let path = path.trim().to_string();
    if path.is_empty() {
        clog!("Cancelado: ruta vacía.");
        return;
    }
    let inspection = match inspect_backup(std::path::Path::new(&path)) {
        Ok(inspection) => inspection,
        Err(error) => {
            clog!("No se pudo inspeccionar la copia: {error}");
            return;
        }
    };
    clog!("Copia: {}", inspection.display());
    let mut partition_name = inspection.partition.clone().unwrap_or_default();
    if partition_name.trim().is_empty() {
        let Some(name) = ask_or_cancel("Partición destino (la copia no trae sidecar)", "") else {
            return;
        };
        partition_name = name.trim().to_string();
        if partition_name.is_empty() {
            clog!("Cancelado: partición vacía.");
            return;
        }
    }
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    chain.session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: la copia solo se verifica y se planea, no se escribe nada en el equipo.");
    }
    clog!("ATENCIÓN: esto escribe la copia en la partición {partition_name} del equipo. No hay vuelta atrás.");
    if !crate::ask_yes_no(&format!(
        "¿Restaurar la copia en la partición {partition_name}?"
    )) {
        clog!("Cancelado.");
        let _ = chain.session.finish();
        return;
    }
    match restore_partition_backup(
        &mut chain.session,
        std::path::Path::new(&path),
        Some(partition_name.as_str()),
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        dry_run,
    ) {
        Ok(report) => {
            if dry_run {
                clog!("Dry-run OK (nada escrito): {}", report.display());
            } else {
                clog!("{}", report.display());
            }
        }
        Err(error) => clog!("Restauración falló: {error}. No se escribió nada."),
    }
    match chain.session.finish() {
        Ok(()) => clog!("DA finished"),
        Err(error) => clog!("DA finish falló: {error}"),
    }
}

/// Copia de seguridad del seccfg actual en disco (consola):
/// lee y verifica el actual, lo guarda en `seccfg-backups`
/// con sidecar JSON y deja la ruta en el log. Devuelve true
/// si la copia quedó guardada; false (con el motivo en el
/// log) si algo falló.
fn console_backup_seccfg(chain: &mut ConsoleDaChain, format: SecCfgFormat) -> bool {
    let Some((address, _size)) =
        mtk_partition_range(chain.gpt.as_ref(), chain.pmt.as_ref(), SECCFG_PARTITION_NAME)
    else {
        clog!("Copia falló: partición seccfg no encontrada en las tablas.");
        return false;
    };
    let (raw, algo, lock) = match format {
        SecCfgFormat::V3 => match read_seccfg_v3(
            &mut chain.session,
            chain.gpt.as_ref(),
            None,
        ) {
            Ok(current) => (
                current.raw,
                current.algo.display().to_string(),
                current.attr.display().to_string(),
            ),
            Err(error) => {
                clog!("Copia falló: no se pudo leer el seccfg V3: {error}");
                return false;
            }
        },
        SecCfgFormat::V4 => match read_seccfg(&mut chain.session, chain.gpt.as_ref(), None) {
            Ok(current) => (
                current.raw,
                current.algo.display().to_string(),
                current.lock.display().to_string(),
            ),
            Err(error) => {
                clog!("Copia falló: no se pudo leer el seccfg: {error}");
                return false;
            }
        },
        SecCfgFormat::Unknown => {
            clog!("Copia falló: formato de seccfg desconocido.");
            return false;
        }
    };
    let timestamp = match timestamp_now() {
        Ok(timestamp) => timestamp,
        Err(error) => {
            clog!("Copia falló: {error}");
            return false;
        }
    };
    let dir = match default_backup_dir("seccfg-backups") {
        Ok(dir) => dir,
        Err(error) => {
            clog!("Copia falló: {error}");
            return false;
        }
    };
    let path = dir.join(seccfg_backup_filename(format, &timestamp));
    let meta = SeccfgBackupMeta {
        algo,
        lock,
        hw_code: chain.session.hw_code,
    };
    match save_seccfg_backup(&path, format, address, &raw, &meta) {
        Ok(path) => {
            clog!(
                "Copia de seccfg guardada: {} (SHA-256 {})",
                path.display(),
                sha256_hex(&raw)
            );
            true
        }
        Err(error) => {
            clog!("Copia falló: {error}");
            false
        }
    }
}

/// MTK: leer el seccfg (V3 o V4) con verificación del hash.
/// Solo lectura.
fn mtk_read_seccfg() {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    let bytes = match chain.session.read_partition_any(
        SECCFG_PARTITION_NAME,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        16,
    ) {
        Ok(bytes) => bytes,
        Err(error) => {
            clog!("No se pudo leer el seccfg: {error}");
            let _ = chain.session.finish();
            return;
        }
    };
    match detect_seccfg_format(&bytes) {
        SecCfgFormat::V3 => match read_seccfg_v3(&mut chain.session, chain.gpt.as_ref(), None) {
            Ok(seccfg) => clog!("{}", seccfg.display()),
            Err(error) => clog!("No se pudo leer el seccfg V3: {error}"),
        },
        SecCfgFormat::V4 => match read_seccfg(&mut chain.session, chain.gpt.as_ref(), None) {
            Ok(seccfg) => clog!("{}", seccfg.display()),
            Err(error) => clog!("No se pudo leer el seccfg: {error}"),
        },
        SecCfgFormat::Unknown => clog!("Formato de seccfg desconocido (ni V3 ni V4)."),
    }
    match chain.session.finish() {
        Ok(()) => clog!("DA finished"),
        Err(error) => clog!("DA finish falló: {error}"),
    }
}

/// MTK: escribir el seccfg (bloquear/desbloquear) con sus
/// guardas (verificar antes, no-op, dry-run, readback +
/// restauración). Muestra el estado actual junto al objetivo
/// antes de confirmar. DESTRUCTIVO: primero se toma una
/// copia de seguridad en disco; si la copia falla, solo se
/// escribe con una segunda confirmación explícita (por
/// defecto NO). En dry-run solo se valida y se anota el plan,
/// sin copiar ni escribir nada.
fn mtk_write_seccfg(dry_run: bool) {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    chain.session.set_dry_run(dry_run);
    if dry_run {
        clog!("DRY-RUN activado: no se escribe nada en el equipo ni se copia nada a disco.");
    }
    let bytes = match chain.session.read_partition_any(
        SECCFG_PARTITION_NAME,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        16,
    ) {
        Ok(bytes) => bytes,
        Err(error) => {
            clog!("No se pudo leer el seccfg: {error}");
            let _ = chain.session.finish();
            return;
        }
    };
    let format = detect_seccfg_format(&bytes);
    // Estado actual, para mostrarlo junto al objetivo.
    match format {
        SecCfgFormat::V3 => match read_seccfg_v3(&mut chain.session, chain.gpt.as_ref(), None) {
            Ok(seccfg) => clog!("Estado actual: {}", seccfg.display()),
            Err(error) => {
                clog!("No se pudo leer el seccfg V3: {error}");
                let _ = chain.session.finish();
                return;
            }
        },
        SecCfgFormat::V4 => match read_seccfg(&mut chain.session, chain.gpt.as_ref(), None) {
            Ok(seccfg) => clog!("Estado actual: {}", seccfg.display()),
            Err(error) => {
                clog!("No se pudo leer el seccfg: {error}");
                let _ = chain.session.finish();
                return;
            }
        },
        SecCfgFormat::Unknown => {
            clog!("Formato de seccfg desconocido (ni V3 ni V4).");
            let _ = chain.session.finish();
            return;
        }
    }
    let options = ["Locked", "Unlocked"];
    let selection = Select::new()
        .with_prompt("Estado de bloqueo que se quiere escribir")
        .items(&options)
        .default(0)
        .interact_opt();
    let desired = match selection {
        Ok(Some(0)) => SeccfgLockState::Locked,
        Ok(Some(_)) => SeccfgLockState::Unlocked,
        Ok(None) | Err(_) => {
            clog!("Cancelado.");
            let _ = chain.session.finish();
            return;
        }
    };
    let mut critical = false;
    if matches!(format, SecCfgFormat::V4) {
        critical = crate::ask_yes_no("¿Cambiar también dm-verity (solo V4)?");
    }
    clog!("ATENCIÓN: esto cambia el estado de bloqueo del equipo ({}) de verdad.", desired.display());
    if !crate::ask_yes_no(&format!("¿Escribir seccfg ({})?", desired.display())) {
        clog!("Cancelado.");
        let _ = chain.session.finish();
        return;
    }
    if !dry_run && !console_backup_seccfg(&mut chain, format) {
        // Sin copia: solo con anulación explícita (segunda
        // confirmación, por defecto NO).
        clog!("ATENCIÓN: la copia de seguridad falló; sin copia no hay vuelta atrás si algo sale mal.");
        if !crate::ask_yes_no("¿Escribir el seccfg SIN copia de seguridad?") {
            clog!("Cancelado: sin copia no se escribe nada.");
            let _ = chain.session.finish();
            return;
        }
        clog!("AVISO: se escribe el seccfg SIN copia de seguridad (anulación del operador).");
    }
    match format {
        SecCfgFormat::V3 => match write_seccfg_v3(
            &mut chain.session,
            desired,
            chain.gpt.as_ref(),
            None,
        ) {
            Ok(report) => {
                clog!("{}", report.display());
                if dry_run {
                    clog!("Dry-run plan:");
                    clog!("{}", chain.session.dry_run_plan());
                }
            }
            Err(error) => clog!("No se pudo escribir el seccfg V3: {error}"),
        },
        SecCfgFormat::V4 => match write_seccfg(
            &mut chain.session,
            desired,
            critical,
            chain.gpt.as_ref(),
            None,
        ) {
            Ok(report) => {
                clog!("{}", report.display());
                if dry_run {
                    clog!("Dry-run plan:");
                    clog!("{}", chain.session.dry_run_plan());
                }
            }
            Err(error) => clog!("No se pudo escribir el seccfg: {error}"),
        },
        SecCfgFormat::Unknown => clog!("Formato de seccfg desconocido (ni V3 ni V4)."),
    }
    match chain.session.finish() {
        Ok(()) => clog!("DA finished"),
        Err(error) => clog!("DA finish falló: {error}"),
    }
}

/// Xiaomi: estado del bootloader con `fastboot oem
/// device-info` (solo lectura: bloqueado/desbloqueado,
/// critical y charger screen). El equipo tiene que estar en
/// Fastboot y ser un Xiaomi (VID 0x2717).
fn xiaomi_device_info_action() {
    let Some(device) = pick_xiaomi_device(DeviceMode::Fastboot) else {
        return;
    };
    let mut connection =
        match FastbootCli::connect(device.serial_number.as_deref().unwrap_or_default()) {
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
    let mut connection =
        match FastbootCli::connect(device.serial_number.as_deref().unwrap_or_default()) {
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
fn xiaomi_enter_edl_action() {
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
            let mut opened = match open_adb_shell_console(&device) {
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
            let mut connection =
                match FastbootCli::connect(device.serial_number.as_deref().unwrap_or_default()) {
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
