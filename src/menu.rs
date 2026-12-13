// Menú interactivo de consola (CMD) para la herramienta de
// desbloqueo y gestión de móviles.
//
// Selección con flechas y Enter (dialoguer 0.12.0), en DOS
// NIVELES: el menú principal lista las secciones de
// navigation.rs (General, ADB / Fastboot, Samsung, Qualcomm
// EDL, Spreadtrum, MTK, Xiaomi, iPhone, Huawei); elegir una abre un submenú
// con sus acciones + "Volver". Esc en el principal sale; Esc
// en un submenú vuelve al principal. Solo pregunta, elige y
// despacha: toda la lógica de cada operación vive en los
// módulos (adb/ y fastboot/ CLI, samsung/, qualcomm/,
// spreadtrum/, mtk/, xiaomi/, iphone/, huawei/, mtk/da/, device_info/),
// así la futura interfaz gráfica puede llamar a las mismas
// funciones. Ninguna operación cierra el programa: si algo falla
// se imprime el error y se vuelve al menú. Sin unwrap/expect/
// panic: Esc, Ctrl+C, línea vacía o equipo desconectado a mitad
// de operación solo vuelven al menú (o salen limpio si no hay
// terminal interactiva).

use std::path::{Path, PathBuf};

use dialoguer::{Input, Password, Select};

use crate::adb::apk_manager::{self, ApkEntry};
use crate::adb::cli::{self, AdbRebootMode};
use crate::adb::device_apps::{self, DeviceApp};
use crate::adb::transport::{open_adb_shell, OpenedAdbShell};
use crate::clog;
use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::GptTable;
use crate::core::parse::parse_u32;
use crate::core::partition_names::{is_critical_partition_name, is_userdata_name};
use crate::core::pmt::PmtTable;
use crate::core::port_wait::PortAppearance;
use crate::core::usb_monitor::{
    find_device_info, format_table, list_devices, DeviceMode, UsbDevice,
};
use crate::device_info::{
    read_adb_info, read_at_only_info, read_edl_info, read_fastboot_info, read_mtk_info,
    read_samsung_device_info, read_samsung_download_info, read_spd_info,
};
use crate::fastboot::{diagnose_after_flash, FastbootCli, FastbootScript};
use crate::iphone::diagnostics::format_bytes;
use crate::iphone::syslog::line_matches_text;
use crate::iphone::{
    afc_device_info as iphone_afc_device_info, afc_list_dir as iphone_afc_list_dir,
    afc_make_dir as iphone_afc_make_dir, afc_remove_entry as iphone_afc_remove_entry,
    afc_upload_file as iphone_afc_upload_file, apple_mobile_device_status, apps_ready,
    backup_info as iphone_backup_info, battery_info as iphone_battery_info,
    create_backup as iphone_create_backup, device_info as iphone_device_info, dfu_entry_steps,
    dfu_query, download_crash_reports as iphone_download_crash_reports,
    download_file as iphone_afc_download_file, enter_recovery as iphone_enter_recovery,
    exit_recovery as iphone_exit_recovery, extended_ready,
    generate_report as iphone_generate_report, install_app as iphone_install_app, is_iphone_device,
    list_app_documents as iphone_afc_list_app_documents, list_apps as iphone_list_apps,
    list_local_backups, list_udids, missing_apps_files, missing_extended_files,
    power_device as iphone_power_device, restore as iphone_restore,
    restore_backup as iphone_restore_backup, storage_info as iphone_storage_info,
    stream_syslog as iphone_stream_syslog, take_screenshot as iphone_take_screenshot,
    uninstall_app as iphone_uninstall_app, upgrade_app as iphone_upgrade_app,
    validate_cryptex_size_mib, AfcEntry, AppListScope, AppleMobileDeviceStatus, BackupOptions,
    BackupRestoreOptions, CrashOptions, PowerAction, RestoreOptions, SyslogFilter,
    APPLE_MOBILE_DEVICE_HINT,
};
use crate::mtk::da::assets::{
    default_da_path, default_da_status, verify_all_assets, DefaultAssetPath, ASSET_FILES,
};
use crate::mtk::da::{
    default_backup_dir, inspect_backup, restore_partition_backup, DaSession, SecCfgFormat,
    SeccfgLockState,
};
use crate::mtk::da_chain::{run_da_chain as run_da_chain_shared, ChainLang, DaChain};
use crate::mtk::devices::{embedded_devices, MtkDevice};
use crate::mtk::procedures::{
    backup_partition_before_erase, erase_partition_any, partition_range, spot_check_partition,
    BackupBeforeErase, BackupBeforeEraseError, MtkEraseMode, SpotCheck,
};
use crate::mtk::seccfg_chain::{
    backup_current_seccfg, detect_seccfg, read_current_seccfg, write_seccfg_op, SeccfgDetect,
    SeccfgMsg, SeccfgOut, SeccfgReadContext,
};
use crate::mtk::{
    find_mediatek_devices, find_mtk_serial_port, open_mtk_brom, patch_misc_wipe_data,
    plan_patch_misc, wait_for_mtk_port, BromSerialSession, MtkBromSession, PatchMiscOptions,
    MTK_PORT_WAIT_TIMEOUT,
};
use crate::navigation::Section;
use crate::qualcomm::{
    dump_memory_to_dir, edl_critical_reason, is_critical_edl_partition_name, loaders_for_soc,
    parse_image_map, resolve_loader, socs, FirehoseConfig, FirehoseSession, SaharaMode,
    SaharaSession, VipTables,
};
use crate::samsung::firmware_tar::{
    run_tar_flash, FlashableEntry, TarFlashInput, TarFlashLang, TarFlashUi,
};
use crate::samsung::odin::{
    parse_pit, run_pit_alias_targets, send_original_pit, verify_pit_against_backup, PitAliasTarget,
};
use crate::samsung::scatter::{
    default_scatter_dir, scatter_file_name, scatter_from_tars, DEFAULT_PLATFORM,
};
use crate::samsung::{
    inspect_firmware_file, is_userdata_partition, parse_partition_selection, progress_callback,
    wait_for_download_device, zeroable_partitions, FirmwareSlot, FlashSelection, OdinOpener,
    OdinSession, PitData, PlannedEntry, ProgressCallbackConfig, ODIN_OPEN_MAX_ATTEMPTS,
    ODIN_REAPPEAR_TIMEOUT, ZERO_OVERWRITE_NOT_AN_ERASE,
};
use crate::samsung::{run_frp14_adb_bypass, verify_setup_flags, Frp14AttemptLog, Frp14Guide};
use crate::spreadtrum::SpdSession;
use crate::xiaomi::miassistant;
use crate::xiaomi::{
    anti_rollback, device_info as xiaomi_device_info, enter_edl_via_adb, enter_edl_via_fastboot,
    is_xiaomi_device,
};

/// Bucle principal del menú.
pub fn run() {
    // Intentos FRP 14/15 de hoy (máximo 3 por equipo y día,
    // práctica del PRD de frp-freedom): vive en el bucle del
    // menú para que no se reinicie en cada uso.
    let mut frp14_attempts = Frp14AttemptLog::new();
    loop {
        clog!();
        clog!("================ ALEJA Tool ================");
        // Menú principal: las secciones, la GUI y Salir.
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
            if run_section(Section::ALL[index], &mut frp14_attempts) {
                clog!("Sin terminal interactiva, saliendo.");
                return;
            }
        } else if index == section_count {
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
fn run_section(section: Section, frp14_attempts: &mut Frp14AttemptLog) -> bool {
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
        run_section_action(section, index, frp14_attempts);
    }
}

/// Despacha una acción de un submenú por (sección, índice):
/// el índice es la posición en Section::console_items(). Tras
/// la acción se vuelve al submenú (salvo Vigilar, que no
/// vuelve nunca: vigila hasta Ctrl+C).
fn run_section_action(section: Section, index: usize, frp14_attempts: &mut Frp14AttemptLog) {
    match (section, index) {
        (Section::General, 0) => list_usb_devices(),
        (Section::General, 1) => show_device_info(),
        // El modo automático no vuelve: vigila hasta Ctrl+C.
        (Section::General, 2) => crate::watch_mode(),
        (Section::AdbFastboot, 0) => adb_reboot(),
        (Section::AdbFastboot, 1) => adb_read_info(),
        (Section::AdbFastboot, 2) => apk_install(),
        (Section::AdbFastboot, 3) => apk_manage_lists(),
        (Section::AdbFastboot, 4) => device_apps_list(),
        (Section::AdbFastboot, 5) => device_app_backup(),
        (Section::AdbFastboot, 6) => device_app_uninstall(),
        (Section::AdbFastboot, 7) => fastboot_flash_partition(),
        (Section::AdbFastboot, 8) => fastboot_run_script(),
        (Section::Samsung, 0) => odin_backup_pit(),
        (Section::Samsung, 1) => odin_flash_lz4(),
        (Section::Samsung, 2) => odin_erase_userdata(),
        (Section::Samsung, 3) => odin_zero_partitions(),
        (Section::Samsung, 4) => crate::probe_samsung_frp(),
        (Section::Samsung, 5) => frp14_guide(frp14_attempts),
        (Section::Samsung, 6) => samsung_reboot_download_suddlemod(),
        (Section::Samsung, 7) => odin_flash_firmware(),
        (Section::Samsung, 8) => odin_reboot_to_download(),
        (Section::Samsung, 9) => samsung_disable_updates(),
        (Section::Samsung, 10) => samsung_restore_updates(),
        (Section::Samsung, 11) => odin_export_scatter(),
        (Section::Samsung, 12) => odin_pit_alias_76(),
        (Section::Samsung, 13) => odin_pit_alias_verify(),
        (Section::Samsung, 14) => odin_send_original_pit(),
        (Section::Samsung, 15) => odin_pit_alias_run(&[PitAliasTarget::Persistent]),
        (Section::Samsung, 16) => odin_pit_alias_run(&[PitAliasTarget::Frp]),
        (Section::Samsung, 17) => samsung_at_manual(),
        (Section::Samsung, 18) => samsung_change_csc_via_at(),
        (Section::QualcommEdl, 0) => edl_sahara_hello(),
        (Section::QualcommEdl, 1) => edl_read_info(),
        (Section::QualcommEdl, 2) => edl_read_gpt(),
        (Section::QualcommEdl, 3) => edl_read_partition(),
        (Section::QualcommEdl, 4) => edl_program_partition(),
        (Section::QualcommEdl, 5) => edl_wipe_frp(),
        (Section::QualcommEdl, 6) => edl_wipe_data(),
        (Section::QualcommEdl, 7) => edl_ramdump(),
        (Section::Spreadtrum, 0) => spd_version(),
        (Section::Spreadtrum, 1) => spd_partitions(),
        (Section::Spreadtrum, 2) => spd_erase(),
        (Section::Spreadtrum, 3) => spd_write(),
        (Section::Mtk, 0) => mtk_brom_info(),
        (Section::Mtk, 1) => mtk_list_partitions(),
        (Section::Mtk, 2) => mtk_partition_manager(),
        (Section::Mtk, 3) => mtk_read_seccfg(),
        (Section::Mtk, 4) => mtk_write_seccfg(),
        (Section::Mtk, 5) => mtk_brom_serial_info(),
        (Section::Mtk, 6) => mtk_verify_assets(),
        (Section::Xiaomi, 0) => xiaomi_device_info_action(),
        (Section::Xiaomi, 1) => xiaomi_anti_action(),
        (Section::Xiaomi, 2) => xiaomi_enter_edl_action(),
        (Section::Xiaomi, 3) => mi_assistant_menu(),
        (Section::Iphone, 0) => iphone_info_action(),
        (Section::Iphone, 1) => iphone_enter_recovery_action(),
        (Section::Iphone, 2) => iphone_exit_recovery_action(),
        (Section::Iphone, 3) => iphone_restore_action(),
        (Section::Iphone, 4) => iphone_dfu_query_action(),
        (Section::Iphone, 5) => iphone_dfu_entry_action(),
        (Section::Iphone, 6) => iphone_battery_action(),
        (Section::Iphone, 7) => iphone_storage_action(),
        (Section::Iphone, 8) => iphone_power_action(PowerAction::Restart),
        (Section::Iphone, 9) => iphone_power_action(PowerAction::Shutdown),
        (Section::Iphone, 10) => iphone_screenshot_action(),
        (Section::Iphone, 11) => iphone_list_apps_action(),
        (Section::Iphone, 12) => iphone_install_app_action(),
        (Section::Iphone, 13) => iphone_upgrade_app_action(),
        (Section::Iphone, 14) => iphone_uninstall_app_action(),
        (Section::Iphone, 15) => iphone_syslog_action(),
        (Section::Iphone, 16) => iphone_crash_reports_action(),
        (Section::Iphone, 17) => iphone_create_backup_action(),
        (Section::Iphone, 18) => iphone_list_backups_action(),
        (Section::Iphone, 19) => iphone_backup_info_action(),
        (Section::Iphone, 20) => iphone_restore_backup_action(),
        (Section::Iphone, 21) => iphone_afc_list_dir_action(),
        (Section::Iphone, 22) => iphone_afc_download_action(),
        (Section::Iphone, 23) => iphone_afc_upload_action(),
        (Section::Iphone, 24) => iphone_afc_make_dir_action(),
        (Section::Iphone, 25) => iphone_afc_remove_action(),
        (Section::Iphone, 26) => iphone_afc_list_app_documents_action(),
        (Section::Iphone, 27) => iphone_report_action(),
        (Section::Huawei, 0) => huawei_read_info(),
        (Section::Huawei, 1) => huawei_temp_unlock(),
        (Section::Huawei, 2) => huawei_permanent_unlock(),
        (Section::Huawei, 3) => huawei_list_partitions(),
        (Section::Huawei, 4) => huawei_flash_partition(),
        (Section::Huawei, 5) => huawei_dump_partition(),
        (Section::Huawei, 6) => huawei_backup_oeminfo(),
        (Section::Huawei, 7) => huawei_restore_oeminfo(),
        (Section::Huawei, 8) => huawei_enable_downgrade(),
        (Section::Huawei, 9) => huawei_verify_assets(),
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

/// Pregunta una contraseña sin eco en pantalla (dialoguer
/// Password). Si se cancela (Esc/Ctrl+C) o la lectura
/// falla, devuelve vacío. La contraseña NO se recorta: los
/// espacios forman parte de ella.
fn ask_password(prompt: &str) -> String {
    match Password::new()
        .with_prompt(prompt)
        .allow_empty_password(true)
        .interact()
    {
        Ok(password) => password,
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

/// Fastboot: flashear una partición con un fichero. Pide
/// partición y fichero, confirma, y flashea. Sin respaldo
/// previo posible por fastboot: se avisa antes de confirmar.
fn fastboot_flash_partition() {
    let Some(device) = pick_device_by_mode(DeviceMode::Fastboot) else {
        return;
    };
    let serial = device.serial_number.clone().unwrap_or_default();
    let partition = ask("Partición a flashear (p. ej. boot, init_boot): ");
    if partition.is_empty() {
        return;
    }
    let file = ask("Fichero de imagen: ");
    if file.is_empty() {
        return;
    }
    if !Path::new(&file).is_file() {
        clog!("No existe el fichero: {file}");
        return;
    }
    clog!("AVISO: fastboot no puede respaldar la partición antes de flashear.");
    let confirmed = match Select::new()
        .with_prompt(format!(
            "Flashear {partition} con {file} en {}?",
            device.display()
        ))
        .items(&["Sí, flashear", "No, cancelar"])
        .default(1)
        .interact_opt()
    {
        Ok(Some(0)) => true,
        _ => false,
    };
    if !confirmed {
        clog!("Cancelado.");
        return;
    }
    // Diagnóstico post-flash (opt-in, por defecto no): tras
    // el flash, reinicia a sistema y lee build, slot y kernel
    // por ADB. Nunca convierte un flash bueno en un fallo.
    let diagnose = match Select::new()
        .with_prompt("¿Diagnóstico post-flash? (reinicia a sistema y lee build, slot y kernel por ADB; si ADB no aparece, solo queda un aviso)")
        .items(&["No", "Sí"])
        .default(0)
        .interact_opt()
    {
        Ok(Some(1)) => true,
        _ => false,
    };
    match FastbootCli::connect(&serial) {
        Ok(mut connection) => match connection.flash(&partition, Path::new(&file), false) {
            Ok(output) => {
                clog!("{output}");
                clog!("Flash OK.");
                if diagnose {
                    let mut log = |line: &str| clog!("{line}");
                    diagnose_after_flash(&mut connection, &serial, &mut log);
                }
            }
            Err(error) => clog!("Flash falló: {error}"),
        },
        Err(error) => clog!("No se pudo conectar por Fastboot: {error}"),
    }
}

/// Fastboot: ejecutar un script de flasheo (.bat estilo
/// Xiaomi o .xml estilo Motorola). Lo parsea, muestra los
/// pasos, confirma y los ejecuta en orden, abortando en el
/// primero que falle.
fn fastboot_run_script() {
    let Some(device) = pick_device_by_mode(DeviceMode::Fastboot) else {
        return;
    };
    let serial = device.serial_number.clone().unwrap_or_default();
    let path = ask("Script (.bat o .xml): ");
    if path.is_empty() {
        return;
    }
    let script = match FastbootScript::parse_file(Path::new(&path)) {
        Ok(script) => script,
        Err(error) => {
            clog!("No se pudo cargar el script: {error}");
            return;
        }
    };
    clog!(
        "Script {}: {} pasos",
        script.source_name,
        script.steps.len()
    );
    for line in script.describe() {
        clog!("  {line}");
    }
    clog!("AVISO: fastboot no puede respaldar las particiones antes de flashear.");
    let confirmed = match Select::new()
        .with_prompt("¿Ejecutar el script?")
        .items(&["Sí, ejecutar", "No, cancelar"])
        .default(1)
        .interact_opt()
    {
        Ok(Some(0)) => true,
        _ => false,
    };
    if !confirmed {
        clog!("Cancelado.");
        return;
    }
    match FastbootCli::connect(&serial) {
        Ok(mut connection) => {
            let mut log = |line: &str| clog!("  {line}");
            if let Err(error) = script.run(&mut connection, &mut log) {
                clog!("Script abortado: {error}");
            }
        }
        Err(error) => clog!("No se pudo conectar por Fastboot: {error}"),
    }
}

/// APK: instalar APK/XAPK de un listado en el equipo en modo
/// ADB. Valida el fichero y ejecuta los comandos adb para
/// instalarlo.
fn apk_install() {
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
    // 0 = toda la lista, n >= 1 = solo la entrada n-1
    // (misma resolución que el botón "Instalar" por fila
    // de la GUI: una sola entrada con install_list).
    let entries: Vec<ApkEntry> = match apk_manager::resolve_install_choice(&list.entries, choice) {
        Some(entries) => entries,
        // Inalcanzable: la elección sale del menú
        // construido con estas mismas entradas.
        None => return,
    };
    // Sin adb.exe no se puede instalar nada.
    let adb_path = match cli::find_adb() {
        Some(location) => Some(location.adb),
        None => {
            clog!("No hay adb.exe (ni incluido ni instalado).");
            return;
        }
    };
    let (ok, failed) =
        apk_manager::install_list(adb_path.as_deref(), &serial, &entries, &mut |line| {
            clog!("{line}")
        });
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
                } else {
                    clog!("El listado {list_name} no se puede borrar.");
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

/// Apps: lista las apps instaladas en el equipo en modo ADB
/// (`pm list packages -f`): paquete, tipo (sistema o
/// terceros) y ruta del APK base. Solo lectura.
fn device_apps_list() {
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
    let mut log = |line: &str| clog!("{line}");
    match device_apps::list_apps(&mut opened.shell, &mut log) {
        Ok(apps) => {
            for app in &apps {
                clog!("{} [{}] {}", app.package, app.kind_label(), app.apk_path());
            }
        }
        Err(error) => clog!("No se pudo listar las apps: {error}"),
    }
}

/// Elige una app instalada del equipo en modo ADB (None si
/// no hay equipo, no se pudo listar o se cancela). El
/// listado se muestra como "paquete [tipo]".
fn pick_device_app() -> Option<(OpenedAdbShell, DeviceApp)> {
    let Some(device) = pick_device_by_mode(DeviceMode::Adb) else {
        return None;
    };
    let mut opened = match open_adb_shell_console(&device) {
        Ok(opened) => opened,
        Err(error) => {
            clog!("No se pudo conectar por ADB: {error}");
            return None;
        }
    };
    let mut log = |line: &str| clog!("{line}");
    let apps = match device_apps::list_apps(&mut opened.shell, &mut log) {
        Ok(apps) => apps,
        Err(error) => {
            clog!("No se pudo listar las apps: {error}");
            return None;
        }
    };
    if apps.is_empty() {
        clog!("El equipo no trae ninguna app listada.");
        return None;
    }
    let items: Vec<String> = apps
        .iter()
        .map(|app| format!("{} [{}]", app.package, app.kind_label()))
        .collect();
    match Select::new()
        .with_prompt("App")
        .items(&items)
        .default(0)
        .interact_opt()
    {
        Ok(Some(index)) => apps.get(index).cloned().map(|app| (opened, app)),
        _ => None,
    }
}

/// Apps: backup de los APK de una app (base + splits, con
/// `adb pull`): nunca baja los datos de usuario. La carpeta
/// es la que se pida (por defecto, app-backups/<serie/
/// <paquete>/ junto al .exe).
fn device_app_backup() {
    let Some((mut opened, app)) = pick_device_app() else {
        return;
    };
    let serial = opened.serial.clone();
    let default_dir = device_apps::default_backup_dir(&serial, &app.package);
    let dest = match ask_or_cancel("Carpeta de backup", &default_dir.to_string_lossy()) {
        Some(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        Some(_) => default_dir,
        // Esc: volver sin bajar nada.
        None => return,
    };
    // Sin adb no se baja nada (el pull lo necesita).
    let adb_path = match cli::find_adb() {
        Some(location) => Some(location.adb),
        None => {
            clog!("No hay adb.exe (ni incluido ni instalado).");
            return;
        }
    };
    match device_apps::backup_app(
        adb_path.as_deref(),
        &mut opened.shell,
        &serial,
        &app,
        &dest,
        &mut |line| clog!("{line}"),
    ) {
        Ok(count) => {
            clog!(
                "Backup de {} terminado: {count} APK en {}.",
                app.package,
                dest.display()
            );
        }
        Err(error) => clog!("Backup falló: {error}"),
    }
}

/// Apps: desinstala UNA app, con confirmación explícita
/// (pregunta sí/no). Terceros: `adb uninstall [-k]`; sistema:
/// `pm uninstall [-k] --user 0` (solo para el usuario 0,
/// la app sigue en el firmware). No hay "desinstalar todas".
fn device_app_uninstall() {
    let Some((mut opened, app)) = pick_device_app() else {
        return;
    };
    let serial = opened.serial.clone();
    clog!(
        "App: {} [{}] ({})",
        app.package,
        app.kind_label(),
        app.uninstall_method_label()
    );
    let keep_data = crate::ask_yes_no("¿Conservar los datos de la app (-k)?");
    if !crate::ask_yes_no(&format!("¿Desinstalar {}?", app.package)) {
        clog!("Cancelado.");
        return;
    }
    // Sin adb no se desinstala nada (el uninstall de
    // terceros lo necesita).
    let adb_path = match cli::find_adb() {
        Some(location) => Some(location.adb),
        None => {
            clog!("No hay adb.exe (ni incluido ni instalado).");
            return;
        }
    };
    match device_apps::uninstall_app(
        adb_path.as_deref(),
        &mut opened.shell,
        &serial,
        &app,
        keep_data,
        &mut |line| clog!("{line}"),
    ) {
        Ok(()) => {
            clog!("{} desinstalada.", app.package);
        }
        Err(error) => clog!("Desinstalación falló: {error}"),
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
    clog!(
        "AT+SUDDLMOD=0,0 (fsinnes/Mobile-Diagnostics-Research; verificado en A125U1, 2026-11-22)."
    );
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

/// AT: cambia el CSC (sales code) de un Samsung con los cinco comandos
/// de Alephgsm/Change-CSC-AT-Command: AT+SWATD=0, AT+ACTIVATE=0,0,0,
/// AT+SWATD=1, AT+PRECONFG=2,<CSC> y AT+CFUN=1,1 (reinicio). Solo
/// documentado para Android 9-10 y algunos Android 11; en Android 12+
/// no está verificado. Requisitos: teléfono en modo normal, *#0*#
/// marcado antes (abre el puerto módem), puerto módem visible. Pide el
/// código (3 caracteres, mayúsculas/dígitos) y confirmación antes de
/// mandar nada: si funciona, el equipo se reinicia. Un OK por comando
/// solo dice que el módem contestó; el cambio solo se confirma
/// releyendo el sales code tras el reinicio.
fn samsung_change_csc_via_at() {
    clog!("Cambiar CSC por AT (Alephgsm/Change-CSC-AT-Command; Android 9-10 y algunos 11).");
    clog!("Requisitos: teléfono en modo normal, *#0*# marcado antes, puerto módem visible.");
    clog!("Si funciona, el equipo se reinicia. El cambio solo se confirma releyendo el sales code después.");
    let raw = ask("Nuevo CSC (3 caracteres, p. ej. THL, XAU)");
    if raw.trim().is_empty() {
        clog!("Cancelado: sin código CSC.");
        return;
    }
    let csc = match crate::samsung::csc_at::validate_csc_code(&raw) {
        Ok(csc) => csc,
        Err(error) => {
            clog!("Código CSC no válido: {error}");
            return;
        }
    };
    if !crate::ask_yes_no(&format!("¿Enviar la secuencia de cambio de CSC a {csc}?")) {
        clog!("Cancelado.");
        return;
    }
    match crate::samsung::csc_at::change_csc_via_at(None, &csc) {
        Ok((port_name, outcome)) => {
            clog!("Puerto módem: {port_name}");
            clog!("{}", crate::samsung::csc_at::format_csc_outcome(&outcome));
        }
        Err(error) => clog!("No se pudo enviar la secuencia: {error}"),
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
    let mut session = match OdinOpener::new().by_id(device.id).open() {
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
            // Aviso del cierre del volcado (ver
            // OdinSession::take_pit_close_warning): el PIT se
            // acepta igual, pero el fallo queda en el log.
            if let Some(warning) = session.take_pit_close_warning() {
                clog!("Aviso: {warning}");
            }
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
    match scatter_from_tars(Path::new(&csc), bl.map(Path::new), &platform, &platform) {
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
    let mut session = match OdinOpener::new().by_id(device.id).open() {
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
/// si no, se descomprime en el host como antes. No reinicia
/// el equipo: tras el flasheo hay que reiniciarlo a mano.
fn odin_flash_lz4() {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let mut session = match OdinOpener::new().by_id(device.id).open() {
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
            clog!("No se pudo respaldar el archivo PIT: {error}");
            let _ = session.end_session();
            return;
        }
    };
    // Aviso del cierre del volcado (ver
    // OdinSession::take_pit_close_warning): el PIT se acepta
    // igual, pero el fallo queda en el log.
    if let Some(warning) = session.take_pit_close_warning() {
        clog!("Aviso: {warning}");
    }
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
    clog!("  {}", "ATENCIÓN: se flashea de verdad");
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
            // Una sola partición flasheada: éxito con
            // trabajo. Cerrar (0x67/0x00) y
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
/// la tabla PIT actual del teléfono (como HOME_CSC).
/// Tras un flasheo con trabajo, se envía la orden de reinicio
/// al teléfono. El flujo (abrir → PIT → plan → avisos → flashear
/// → colas) es el núcleo compartido firmware_tar::run_tar_flash
/// (P1-1); aquí solo quedan las preguntas y la interfaz de consola.
fn odin_flash_firmware() {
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
    // 3. Equipo en Download Mode (la sesión y el PIT los
    // abre y lee el núcleo, run_tar_flash).
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    // El plan ya inspeccionado se pasa tal cual al núcleo
    // (sin re-inspeccionar al flashear: la consola antes
    // pasaba por flash_firmware_slots, que inspecciona de
    // nuevo; con los ficheros sin cambiar, el plan es el
    // mismo). La consola no verifica MD5.
    let plans: Vec<(FirmwareSlot, PathBuf, Result<Vec<PlannedEntry>, String>)> = plans
        .iter()
        .map(|(slot, path, entries)| (*slot, PathBuf::from(path), Ok(entries.clone())))
        .collect();
    // El resto del flujo (abrir → PIT → plan → avisos →
    // flashear → colas) es el núcleo compartido con la GUI
    // (firmware_tar::run_tar_flash, P1-1): la apertura es de
    // un solo intento, sin reintentos ni puerto; la selección
    // por números, las confirmaciones y el progreso los pone
    // la interfaz de consola.
    let mut ui = ConsoleTarFlashUi {};
    run_tar_flash(
        TarFlashInput {
            opener: OdinOpener::new().by_id(device.id),
            plans,
            display_selection: FlashSelection::default(),
            erase,
            repartition,
            boot_update: false,
            md5_verified: false,
        },
        TarFlashLang::Spanish,
        &mut ui,
    );
}

/// Interfaz de UI del flasheo tar para la consola (ver
/// firmware_tar::TarFlashUi): el sumidero es clog! (en
/// español) y las decisiones se preguntan aquí: la selección
/// por números, la confirmación del cambio de tamaños del
/// PIT y la confirmación final. El reinicio tras un éxito
/// con trabajo siempre se envía (la consola no tiene
/// casilla Reboot).
struct ConsoleTarFlashUi {}

impl TarFlashUi for ConsoleTarFlashUi {
    fn log(&mut self, line: &str) {
        clog!("{line}");
    }

    fn log_block(&mut self, block: &str) {
        clog!("{block}");
    }

    fn show_pit(&mut self, pit: &PitData) {
        clog!("{}", pit.display());
    }

    fn confirm_pit_resize(&mut self) -> bool {
        let answer = ask("El .pit del CSC cambia tamaños de particiones respecto al PIT del teléfono (ver el diff arriba). ¿Seguir con la repartición? (s para sí): ");
        matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí")
    }

    fn select_partitions(
        &mut self,
        flashable: &[FlashableEntry],
        has_pit: bool,
        erase: bool,
    ) -> Option<FlashSelection> {
        // Selección por partición: la lista numerada son las
        // entradas que se van a flashear; el usuario quita las
        // que no quiera por número (vacío = flashear todo). El
        // .pit no se ofrece: lo controla la opción de
        // repartition.
        let mut selection = FlashSelection::default();
        if !flashable.is_empty() {
            clog!("  Particiones a flashear (número para quitar):");
            for (index, entry) in flashable.iter().enumerate() {
                clog!("    {}. [{}] {}", index + 1, entry.slot.label(), entry.name);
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
                        let entry = &flashable[number - 1];
                        selection.deselect(entry.slot, &entry.name);
                    }
                    _ => clog!("  Se ignora: {token:?} (no es un número de la lista)."),
                }
            }
            if !selection.is_empty() {
                clog!("  No se flashea (desmarcado):");
                for entry in flashable {
                    if !selection.is_selected_named(entry.slot, &entry.name) {
                        clog!("    [{}] {}", entry.slot.label(), entry.name);
                    }
                }
                // AVB: boot y vbmeta van juntos; dejar uno viejo y
                // el otro nuevo puede dejar el teléfono sin arrancar.
                let deselected_avb = flashable.iter().any(|entry| {
                    !selection.is_selected_named(entry.slot, &entry.name) && {
                        let lower = entry.name.to_lowercase();
                        lower.contains("boot") || lower.contains("vbmeta")
                    }
                });
                if deselected_avb {
                    clog!("  ATENCIÓN: desmarcaste boot o vbmeta: el arranque verificado (AVB) los ata; si uno queda viejo y el otro es nuevo, el teléfono puede no arrancar.");
                }
                let deselected_userdata = flashable.iter().any(|entry| {
                    entry.is_userdata && !selection.is_selected_named(entry.slot, &entry.name)
                });
                if deselected_userdata && erase {
                    clog!("  ATENCIÓN: la imagen USERDATA no se flashea (desmarcada), pero el NandErase final sigue borrando todos los datos.");
                }
                if selection.deselected_count() == flashable.len() && !has_pit && !erase {
                    clog!("Nada que flashear: todas las particiones están desmarcadas.");
                    return None;
                }
            }
        }
        Some(selection)
    }

    fn confirm_flash(&mut self) -> bool {
        // La línea de modo solo la tenía la consola: va justo
        // antes de la pregunta final, como antes.
        clog!("  {}", "ATENCIÓN: se flashea de verdad");
        let answer = ask("¿Flashear todo lo listado? (s para sí): ");
        matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí")
    }

    fn setup_progress(
        &mut self,
        session: &mut OdinSession,
        _total_bytes: u64,
        _total_mapped: usize,
    ) {
        // Progreso en consola: una línea cada 10% de la partición
        // (sin total general: la consola no suma el plan aquí).
        // La sesión informa por trozo, igual que en la GUI.
        let callback = progress_callback(ProgressCallbackConfig {
            step_percent: 10,
            show_overall: false,
            log_on_partition_change: false,
            sink: std::sync::Arc::new(|line: &str| clog!("{line}")),
            progress_state: None,
        });
        session.set_flash_progress(callback, 0, 0);
    }

    fn reboot_after_flash(&self) -> bool {
        true
    }
}

/// 7c. Download/Odin: borra TODOS los datos de usuario
/// (factory reset, 0x64/0x07). DESTRUCTIVO e irreversible:
/// pide confirmación explícita (por defecto NO) antes de
/// borrar de verdad. Tras el borrado el equipo se
/// reinicia solo al sistema; si el borrado falla, no se
/// reinicia.
fn odin_erase_userdata() {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let mut session = match OdinOpener::new().by_id(device.id).open() {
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
    clog!("ATENCIÓN: esto borra TODOS los datos de usuario del equipo (factory reset). No hay vuelta atrás: haz copia de lo importante antes. Tras el borrado, el equipo se reinicia solo al sistema.");
    if !crate::ask_yes_no("¿Borrar TODOS los datos de usuario?") {
        clog!("Cancelado.");
        let _ = session.end_session();
        return;
    }
    // El helper ya cierra la sesión tras un borrado
    // (antes de reiniciar); si el borrado falla la sesión
    // sigue abierta y se cierra aquí.
    let mut session_closed = false;
    match session.erase_userdata_and_reboot() {
        Ok(outcome) => {
            session_closed = true;
            clog!("Borrado OK (tamaño de sector de borrado del equipo: {}). El equipo quedó restablecido de fábrica.", outcome.sectors);
            if outcome.reboot_sent {
                clog!("Reinicio enviado: el teléfono arranca al sistema.");
            } else {
                clog!("No se pudo mandar el reinicio; el borrado ya se hizo, reinicia el teléfono a mano.");
            }
        }
        Err(error) => clog!("Borrado falló: {error}"),
    }
    if !session_closed {
        let _ = session.end_session();
    }
}

/// 7e. Download/Odin: borrado FRP por PIT alias (7.6,
/// método MTK 2026). El PIT modificado reescribe la entrada
/// `userdata` para que apunte a los bloques de `persistent`
/// y luego a los de `frp`: el teléfono cree borrar
/// `userdata` y borra esas dos particiones (SetPit y
/// NandErase 0x64/0x07 intercalados, en una sola sesión).
/// DESTRUCTIVO e irreversible: de `frp` y `persistent` NO
/// hay respaldo posible por Odin (Odin no lee contenido),
/// solo del PIT, que el flujo respalda antes. Pide
/// confirmación explícita (por defecto NO) antes de borrar
/// de verdad. Tras el flujo el equipo se reinicia
/// solo al sistema: hay que restablecerlo a mano y
/// confirmar que el FRP desapareció (si el objetivo frp
/// está entre los objetivos), y luego verificar que el PIT
/// sigue intacto con la entrada siguiente.
fn odin_pit_alias_run(targets: &[PitAliasTarget]) {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let mut session = match OdinOpener::new().by_id(device.id).open() {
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
    let names: Vec<&str> = targets.iter().map(|target| target.name()).collect();
    let joined = names.join(" y ");
    clog!("ATENCIÓN: esto borra {joined} del equipo (sin respaldo posible de esas particiones por Odin; el PIT sí se respalda antes). Tras el flujo, el equipo se reinicia solo al sistema: hay que restablecerlo a mano y confirmar que el FRP desapareció.");
    if !crate::ask_yes_no(&format!("¿Borrar {joined} con el alias PIT (7.6)?")) {
        clog!("Cancelado.");
        let _ = session.end_session();
        return;
    }
    // El flujo ya cierra la sesión tras un flujo (antes
    // de reiniciar); si el flujo falla la sesión sigue
    // abierta y se cierra aquí.
    let mut session_closed = false;
    match run_pit_alias_targets(&mut session, &mut |line| clog!("{line}"), targets) {
        Ok(outcome) => {
            session_closed = true;
            match &outcome.backup_path {
                Some(path) => clog!("Respaldo del PIT guardado: {}", path.display()),
                None => clog!("El flujo no devolvió ruta de respaldo del PIT."),
            }
            if outcome.reboot_sent {
                clog!("Reinicio enviado: el teléfono arranca al sistema.");
            } else {
                clog!("No se pudo mandar el reinicio; reinicia el teléfono a mano.");
            }
            if targets.contains(&PitAliasTarget::Frp) {
                clog!("Después: restablece el teléfono a mano y confirma que el FRP desapareció. Luego vuelve a ponerlo en Download y usa la entrada \"verificar PIT contra respaldo\" para comprobar que el PIT sigue intacto.");
            } else {
                clog!("Después: la partición persistent quedó borrada; el FRP no lo toca esta variante. Luego vuelve a ponerlo en Download y usa la entrada \"verificar PIT contra respaldo\" para comprobar que el PIT sigue intacto.");
            }
        }
        Err(error) => clog!("PIT alias FRP falló: {error}"),
    }
    if !session_closed {
        let _ = session.end_session();
    }
}

/// Flujo 7.6 completo: los dos objetivos, en orden
/// persistent y luego frp.
fn odin_pit_alias_76() {
    odin_pit_alias_run(&[PitAliasTarget::Persistent, PitAliasTarget::Frp]);
}

/// 7g. Download/Odin: diagnóstico de envío del PIT
/// original (prueba A/B del fallo 7.6 del 2026-11-30: el
/// primer SetPit no recibió el ACK de datos): lee el PIT,
/// lo respalda y manda el PIT ORIGINAL sin modificar. Sin
/// borrados y sin reinicio: si el teléfono tampoco contesta
/// este envío, el problema es el envío del PIT en este
/// teléfono, no el alias; si lo contesta, es el alias (o su
/// validación) lo que el teléfono rechaza.
fn odin_send_original_pit() {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let mut session = match OdinOpener::new().by_id(device.id).open() {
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
    clog!("Diagnóstico: esto manda el PIT original del teléfono sin modificar (1 SetPit). No se borra nada y el teléfono no se reinicia.");
    if !crate::ask_yes_no("¿Enviar el PIT original sin modificar?") {
        clog!("Cancelado.");
        let _ = session.end_session();
        return;
    }
    match send_original_pit(&mut session, &mut |line| clog!("{line}")) {
        Ok(outcome) => {
            match &outcome.backup_path {
                Some(path) => clog!("Respaldo del PIT guardado: {}", path.display()),
                None => clog!("El flujo no devolvió ruta de respaldo del PIT."),
            }
            clog!("Diagnóstico: el teléfono contestó el envío del PIT. Si el alias falla en este teléfono, es el alias (o su validación) lo que rechaza, no el envío.");
        }
        Err(error) => clog!("Enviar el PIT original falló: {error}"),
    }
    let _ = session.end_session();
}

/// AT: mandar un comando manual por el puerto módem
/// Samsung y ver la respuesta cruda. Sin confirmación por
/// comando: es la herramienta manual del técnico. El
/// comando se manda tal como se escribe (el prefijo AT se
/// añade solo si falta). Espejo del formulario del panel
/// MTP de la GUI.
fn samsung_at_manual() {
    let raw = ask("Comando AT (el prefijo AT se añade si falta)");
    if raw.trim().is_empty() {
        clog!("Cancelado: sin comando.");
        return;
    }
    match crate::samsung::at_manual::send_manual_at(None, &raw) {
        Ok((port_name, result)) => {
            clog!("Puerto módem: {port_name}");
            clog!(
                "{}",
                crate::samsung::at_manual::format_manual_outcome(&result)
            );
        }
        Err(error) => clog!("No se pudo mandar el comando: {error}"),
    }
}

/// 7f. Download/Odin: verificar el PIT contra el respaldo
/// guardado por el flujo 7.6. Paso aparte, con el teléfono
/// de vuelta en Download a mano: se lee el PIT actual del
/// equipo y se compara byte a byte con el respaldo. Informa
/// intacto o cambiado; si cambió, dice claro que hay que
/// restaurar el PIT desde el respaldo, sin hacerlo
/// automáticamente.
fn odin_pit_alias_verify() {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let path = ask("Ruta del respaldo del PIT (fichero .pit)");
    if path.is_empty() {
        clog!("Cancelado: sin ruta de respaldo.");
        return;
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            clog!("No se pudo leer el respaldo {path}: {error}");
            return;
        }
    };
    let backup = match parse_pit(&bytes) {
        Ok(pit) => pit,
        Err(error) => {
            clog!("No se pudo interpretar el respaldo {path}: {error}");
            return;
        }
    };
    let mut session = match OdinOpener::new().by_id(device.id).open() {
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
    match verify_pit_against_backup(&mut session, &backup) {
        Ok(true) => clog!("PIT intacto: el PIT del teléfono coincide byte a byte con el respaldo."),
        Ok(false) => clog!("PIT CAMBIADO: el PIT del teléfono ya no coincide con el respaldo. Restaura el PIT desde el respaldo antes de usar el teléfono; esta herramienta no lo restaura sola."),
        Err(error) => clog!("No se pudo verificar el PIT: {error}"),
    }
    let _ = session.end_session();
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
fn odin_zero_partitions() {
    let Some(device) = pick_device_by_mode(DeviceMode::DownloadMode) else {
        return;
    };
    let mut session = match OdinOpener::new()
        .by_id(device.id)
        .with_retries(ODIN_OPEN_MAX_ATTEMPTS)
        .open()
    {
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
    // Aviso del cierre del volcado (ver
    // OdinSession::take_pit_close_warning): el PIT se acepta
    // igual, pero el fallo queda en el log.
    if let Some(warning) = session.take_pit_close_warning() {
        clog!("Aviso: {warning}");
    }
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
    let Some(device) = wait_for_download_device(ODIN_REAPPEAR_TIMEOUT) else {
        clog!("El equipo no reapareció en Download Mode en 30 s (o se canceló la espera): sin escribir nada, vuelve a intentarlo.");
        return;
    };
    clog!("Equipo de vuelta en Download Mode: {}", device.display());
    let mut session = match OdinOpener::new()
        .by_id(device.id)
        .with_retries(ODIN_OPEN_MAX_ATTEMPTS)
        .open()
    {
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
    // tras una escritura; si la escritura falla la sesión
    // sigue abierta y se cierra aquí.
    let mut session_closed = false;
    match session.overwrite_partitions_with_zeros_and_reboot(&selected) {
        Ok(outcome) => {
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
        Err(error) => {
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

/// EDL: leer información del equipo (HELLO de Sahara +
/// chip id si el equipo está en modo Command). Espejo en
/// consola de panels_edl::show_edl_sahara; la lectura
/// genérica de "Información del equipo" usa el mismo lector
/// (read_edl_info).
fn edl_read_info() {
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
    match read_edl_info(&mut session) {
        Ok(info) => {
            clog!("{}", info.display());
            // El HELLO no trae chip id: solo se lee en modo
            // Command, y el modo viene en los detalles.
            let command_mode = info
                .extra
                .iter()
                .any(|(key, value)| key == "sahara mode" && value == "Command");
            if command_mode {
                match session.chip_id() {
                    Ok(chip) => clog!(
                        "  chip id: msm 0x{:08x}, oem 0x{:08x}, model 0x{:08x}",
                        chip.msm_id,
                        chip.oem_id,
                        chip.model_id
                    ),
                    Err(error) => clog!("  chip id falló: {error}"),
                }
            }
        }
        Err(error) => clog!("No se pudo leer la información: {error}"),
    }
}

/// Ofrece un loader incluido por SoC (assets/qualcomm-firehose/):
/// primero el SoC, luego el fichero; devuelve la ruta verificada
/// en disco, o None si el usuario prefiere escribir la ruta a
/// mano (o cancela). Espejo en consola del selector de la GUI.
fn pick_bundled_loader() -> Option<String> {
    let all_socs = socs();
    if all_socs.is_empty() {
        return None;
    }
    let mut soc_items: Vec<String> = vec!["Escribir la ruta a mano".to_string()];
    soc_items.extend(all_socs.iter().map(|soc| soc.to_string()));
    let picked = Select::new()
        .with_prompt("Loader incluido: SoC (o escribir la ruta a mano)")
        .items(&soc_items)
        .default(0)
        .interact_opt()
        .ok()??;
    if picked == 0 {
        return None;
    }
    let soc = &soc_items[picked];
    let loaders = loaders_for_soc(soc);
    let mut file_items: Vec<String> = vec!["Atrás".to_string()];
    file_items.extend(
        loaders
            .iter()
            .map(|loader| format!("{} ({} bytes)", loader.file, loader.size)),
    );
    let file_picked = Select::new()
        .with_prompt(format!("Loader incluido para {soc}"))
        .items(&file_items)
        .default(0)
        .interact_opt()
        .ok()??;
    if file_picked == 0 {
        return None;
    }
    let loader = loaders[file_picked - 1];
    match resolve_loader(loader.file) {
        Ok(path) => Some(path.to_string_lossy().into_owned()),
        Err(error) => {
            clog!("Loader incluido no verificado en disco: {error}");
            None
        }
    }
}

/// Abre una sesión Firehose en consola (espejo de
/// panels_edl::open_firehose): pregunta el loader, el tipo
/// de memoria y si el programmer ya corre; si no, handshake
/// Sahara + subida del loader + arranque. Devuelve None si
/// algo falla (el motivo ya se imprimió).
fn open_console_firehose(device: &UsbDevice) -> Option<FirehoseSession> {
    let already_running =
        crate::ask_yes_no("¿El programmer Firehose ya está corriendo (saltar Sahara y la subida)?");
    let loader_path = if already_running {
        String::new()
    } else if let Some(bundled) = pick_bundled_loader() {
        clog!("Loader incluido: {bundled}");
        bundled
    } else {
        ask("Ruta del loader (programmer Firehose .mbn/.elf, específico del SoC): ")
    };
    if !already_running && loader_path.is_empty() {
        clog!("Ruta del loader vacía.");
        return None;
    }
    let memory_name = ask_or_cancel("Tipo de memoria para <configure> (emmc, ufs...): ", "emmc")?;
    let vip_tables_dir = ask(
        "Directorio con las tablas de digests VIP (DigestsToSign.bin.mbn + ChainedTableOfDigests<N>.bin; vacío = sin VIP): ",
    );
    let vip_tables = if vip_tables_dir.trim().is_empty() {
        None
    } else {
        match VipTables::load(std::path::Path::new(vip_tables_dir.trim())) {
            Ok(tables) => Some(tables),
            Err(error) => {
                clog!("Tablas de digests VIP: {error}");
                return None;
            }
        }
    };
    let config = FirehoseConfig {
        memory_name,
        vip_tables,
        ..Default::default()
    };
    if already_running {
        let Some(info) = find_device_info(device.id) else {
            clog!("El dispositivo se desconectó.");
            return None;
        };
        return match FirehoseSession::start_on_device(&info, config) {
            Ok(session) => {
                if let Some(warning) = &session.vip_warning {
                    clog!("VIP: {warning}");
                }
                clog!(
                    "Firehose arrancado (memoria {}, sector {} bytes).",
                    session.memory_name,
                    session.sector_size
                );
                Some(session)
            }
            Err(error) => {
                clog!("No se pudo arrancar Firehose: {error}");
                None
            }
        };
    }
    let mut sahara = match SaharaSession::open_by_id(device.id) {
        Ok(session) => session,
        Err(error) => {
            clog!("No se pudo abrir EDL: {error}");
            return None;
        }
    };
    match sahara.hello_handshake() {
        Ok(hello) => clog!(
            "Sahara HELLO: versión {}, compatible {}, paquete máximo {}, modo {:?}",
            hello.version,
            hello.compatible,
            hello.max_length,
            hello.mode
        ),
        Err(error) => {
            clog!("Handshake Sahara falló: {error}");
            clog!(
                "Si el equipo ya corre un programmer Firehose, elige que ya está corriendo y reintenta."
            );
            return None;
        }
    }
    let loader = match std::fs::read(&loader_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            clog!("No se pudo leer {loader_path}: {error}");
            return None;
        }
    };
    let extras_text =
        ask("Imágenes Sahara extra (id:ruta, separadas por comas; vacío = solo el loader): ");
    let extras = match parse_image_map(&extras_text) {
        Ok(pairs) => pairs,
        Err(error) => {
            clog!("Imágenes extra: {error}");
            return None;
        }
    };
    let mut extra_bytes: Vec<(u32, Vec<u8>)> = Vec::with_capacity(extras.len());
    for (id, path) in &extras {
        match std::fs::read(path) {
            Ok(bytes) => extra_bytes.push((*id, bytes)),
            Err(error) => {
                clog!("No se pudo leer la imagen extra {path}: {error}");
                return None;
            }
        }
    }
    if extra_bytes.is_empty() {
        clog!("Subiendo loader ({} bytes)...", loader.len());
        if let Err(error) = sahara.upload_loader(&loader) {
            clog!("La subida del loader falló: {error}");
            return None;
        }
    } else {
        clog!(
            "Subiendo loader ({} bytes) + {} imagen(es) extra...",
            loader.len(),
            extra_bytes.len()
        );
        let extra_refs: Vec<(u32, &[u8])> = extra_bytes
            .iter()
            .map(|(id, bytes)| (*id, bytes.as_slice()))
            .collect();
        if let Err(error) = sahara.upload_loader_with_extras(&loader, &extra_refs) {
            clog!("La subida del loader falló: {error}");
            return None;
        }
    }
    clog!("Loader subido.");
    match FirehoseSession::start(sahara.into_transport(), config) {
        Ok(session) => {
            if let Some(warning) = &session.vip_warning {
                clog!("VIP: {warning}");
            }
            clog!(
                "Firehose arrancado (memoria {}, sector {} bytes).",
                session.memory_name,
                session.sector_size
            );
            Some(session)
        }
        Err(error) => {
            clog!("No se pudo arrancar Firehose: {error}");
            clog!(
                "El equipo puede haber re-enumerado tras subir el loader: elige que ya está corriendo y reintenta."
            );
            None
        }
    }
}

/// EDL: leer el GPT de un LUN con Firehose (las particiones
/// del equipo). Espejo en consola de panels_edl::show_edl_gpt.
fn edl_read_gpt() {
    let Some(device) = pick_device_by_mode(DeviceMode::Edl) else {
        return;
    };
    let Some(mut session) = open_console_firehose(&device) else {
        return;
    };
    let Some(lun_text) = ask_or_cancel("LUN del que leer el GPT: ", "0") else {
        return;
    };
    let Some(lun) = parse_u32(lun_text.trim()) else {
        clog!("LUN no es un número: {}", lun_text.trim());
        return;
    };
    match session.read_gpt(lun) {
        Ok(partitions) => {
            clog!("GPT LUN {lun} ({} particiones):", partitions.len());
            for part in &partitions {
                clog!(
                    "  {} (LUN {}, sector inicial {}, {} sectores, {} bytes)",
                    part.label,
                    part.physical_partition_number,
                    part.start_sector,
                    part.num_sectors,
                    part.size_bytes(session.sector_size)
                );
            }
        }
        Err(error) => clog!("No se pudo leer el GPT: {error}"),
    }
}

/// EDL: leer una partición entera por su etiqueta del GPT y
/// guardarla en un fichero. La partición entera queda en RAM:
/// por encima de 512 MiB se niega igual que el panel (misma
/// regla que panels_edl_firehose).
fn edl_read_partition() {
    let Some(device) = pick_device_by_mode(DeviceMode::Edl) else {
        return;
    };
    let Some(mut session) = open_console_firehose(&device) else {
        return;
    };
    let partition = ask("Partición (etiqueta del GPT, p. ej. boot): ");
    if partition.is_empty() {
        clog!("Nombre de partición vacío.");
        return;
    }
    let size = match session.find_partition(&partition) {
        Ok(part) => part.size_bytes(session.sector_size),
        Err(error) => {
            clog!("Partición \"{partition}\" no encontrada: {error}");
            return;
        }
    };
    const MAX_READ_PARTITION_BYTES: u64 = 512 * 1024 * 1024;
    if size > MAX_READ_PARTITION_BYTES {
        clog!(
            "La partición \"{partition}\" tiene {size} bytes (más del límite de {MAX_READ_PARTITION_BYTES} para leerla entera); léela por trozos con read_raw_sectors."
        );
        return;
    }
    let out_path = ask("Guardar en fichero: ");
    if out_path.is_empty() {
        clog!("Fichero de salida vacío.");
        return;
    }
    match session.read_partition(&partition) {
        Ok(bytes) => match std::fs::write(&out_path, &bytes) {
            Ok(()) => clog!(
                "Partición \"{partition}\" leída ({} bytes) y guardada en {out_path}.",
                bytes.len()
            ),
            Err(error) => clog!("No se pudo guardar {out_path}: {error}"),
        },
        Err(error) => clog!("No se pudo leer la partición: {error}"),
    }
}

/// EDL: programar una partición desde un fichero (flash por
/// Firehose). Pide confirmación explícita (por defecto NO).
/// Antes de escribir, la sesión toma una copia de seguridad
/// exacta de la partición y aborta si la copia falla; tras
/// programar, relee y compara SHA-256.
fn edl_program_partition() {
    let Some(device) = pick_device_by_mode(DeviceMode::Edl) else {
        return;
    };
    let Some(mut session) = open_console_firehose(&device) else {
        return;
    };
    let partition = ask("Partición (etiqueta del GPT, p. ej. boot): ");
    if partition.is_empty() {
        clog!("Nombre de partición vacío.");
        return;
    }
    let path = ask("Fichero con la imagen: ");
    if path.is_empty() {
        clog!("Fichero con la imagen vacío.");
        return;
    }
    let data = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            clog!("No se pudo leer {path}: {error}");
            return;
        }
    };
    if let Some(reason) = edl_critical_reason(partition.trim()) {
        clog!("ATENCIÓN: partición CRÍTICA: {reason}");
    }
    clog!(
        "ATENCIÓN: esto escribe en la partición \"{partition}\" del equipo de verdad ({} bytes). Se toma copia de seguridad antes de escribir.",
        data.len()
    );
    if !crate::ask_yes_no(&format!(
        "¿Programar la partición \"{partition}\" con {path}?"
    )) {
        clog!("Cancelado.");
        return;
    }
    let filename = std::path::Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| partition.clone());
    let critical = is_critical_edl_partition_name(&partition);
    let result = if critical {
        session.program_critical(&partition, &filename, &data)
    } else {
        session.program(&partition, &filename, &data)
    };
    match result {
        Ok(()) => {
            edl_console_backup_line(&session);
            clog!("Partición \"{partition}\" programada OK.");
        }
        Err(error) => clog!("El programado falló: {error}"),
    }
}

/// Enseña en consola la copia de seguridad que la sesión tomó
/// antes de escribir/borrar (o que no tocaba copia, en
/// userdata). Espejo de panels_edl_firehose::send_backup_line.
fn edl_console_backup_line(session: &FirehoseSession) {
    match session.last_backup() {
        Some(backup) => clog!(
            "Copia de seguridad antes de escribir: {} ({} bytes, sha256 {}).",
            backup.path.display(),
            backup.size,
            backup.sha256
        ),
        None => clog!("No se tomó copia (userdata está excluido de las copias automáticas)."),
    }
}

/// EDL: borrar una partición por nombre, con confirmación
/// explícita (por defecto NO). `what` describe la operación
/// en los mensajes.
fn edl_erase_named(partition: &str, what: &str) {
    let Some(device) = pick_device_by_mode(DeviceMode::Edl) else {
        return;
    };
    let Some(mut session) = open_console_firehose(&device) else {
        return;
    };
    if partition == "userdata" {
        clog!("ATENCIÓN: esto borra TODOS los datos de usuario del equipo (factory reset). No se toma copia de userdata (regla del proyecto).");
    } else {
        clog!(
            "ATENCIÓN: esto borra la partición \"{partition}\" ({what}) del equipo de verdad. Se toma copia de seguridad antes de borrar."
        );
    }
    if !crate::ask_yes_no(&format!("¿Borrar {what}?")) {
        clog!("Cancelado.");
        return;
    }
    let critical = is_critical_edl_partition_name(partition);
    let result = if critical {
        session.erase_critical(partition)
    } else {
        session.erase(partition)
    };
    match result {
        Ok(()) => {
            edl_console_backup_line(&session);
            clog!(
                "Partición \"{partition}\" borrada OK. El equipo sigue en EDL: reinícialo a mano."
            );
        }
        Err(error) => clog!("El borrado falló: {error}"),
    }
}

/// EDL: borrar la partición frp por nombre (wipe frp).
fn edl_wipe_frp() {
    edl_erase_named("frp", "la partición frp (FRP)");
}

/// EDL: borrar userdata (wipe data / factory reset).
fn edl_wipe_data() {
    edl_erase_named("userdata", "todos los datos de usuario (factory reset)");
}

/// EDL: leer el ramdump del equipo en modo Memory Debug (0x900e)
/// y guardar cada región en un fichero del directorio pedido
/// (nombre de fichero de la tabla del equipo).
fn edl_ramdump() {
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
    let hello = match session.hello_handshake() {
        Ok(hello) => hello,
        Err(error) => {
            clog!("Handshake Sahara falló: {error}");
            return;
        }
    };
    if hello.mode != SaharaMode::MemoryDebug {
        clog!(
            "El equipo no está en modo Memory Debug (0x900e): el modo es {:?}. El ramdump necesita un equipo que enumere como 05c6:900e.",
            hello.mode
        );
        return;
    }
    let Some(dir) = ask_or_cancel("Directorio de salida del ramdump: ", "ramdump") else {
        return;
    };
    let dir = dir.trim().to_string();
    match dump_memory_to_dir(&mut session, &dir) {
        Ok(regions) => {
            clog!("Ramdump OK: {} regiones en {dir}:", regions.len());
            for (region, size) in &regions {
                clog!("  {} ({}): {} bytes", region.region, region.filename, size);
            }
        }
        Err(error) => clog!("El ramdump falló: {error}"),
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
/// tamaño. Pide confirmación. No borra por nombre. Antes de borrar valida el rango
/// contra la tabla de particiones (rechaza el bootloader
/// splloader/uboot y los rangos fuera de tabla) y guarda un backup
/// de la zona en spd_erase_0x{address:08x}_{size}.bak; si el
/// backup falla, no se borra nada. Tras borrar relee la zona y
/// exige que esté a cero.
fn spd_erase() {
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
    let backup_path = SpdSession::erase_backup_path(address, size);
    clog!(
        "  borrar 0x{address:08x} (+{size} bytes) (backup en {}) {}",
        backup_path.display(),
        "DE VERDAD"
    );
    let answer = ask("¿Borrar? (s para sí): ");
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        clog!("Cancelado.");
        return;
    }
    match session.erase_guarded(address, size, &backup_path) {
        Ok(backup_bytes) => {
            clog!(
                "Backup de 0x{address:08x} ({backup_bytes} bytes) guardado en {}.",
                backup_path.display()
            );
            clog!(
                "Borrado OK ({} bytes en 0x{address:08x}), readback a cero verificado.",
                size
            );
        }
        Err(error) => clog!("Borrado falló: {error}"),
    }
}

/// 13. Spreadtrum: escribe un fichero en flash por dirección.
/// Necesita FDL1 o FDL2 corriendo. Antes de escribir lee la zona
/// y la guarda como backup (<fichero>.bak): si la lectura del
/// backup falla, no se escribe nada. Tras escribir lee la zona
/// de vuelta y la compara con lo escrito.
fn spd_write() {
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
    let feature_answer =
        ask("¿FDL de feature phone (SC6531E), ignorar el error 0xA4 tras END_DATA? (s para sí): ");
    let feature_phone = matches!(feature_answer.to_lowercase().as_str(), "s" | "si" | "sí");
    clog!(
        "  escribir {} bytes en 0x{address:08x} (backup en {path}.bak) {}",
        data.len(),
        "DE VERDAD"
    );
    let answer = ask("¿Escribir? (s para sí): ");
    if !matches!(answer.to_lowercase().as_str(), "s" | "si" | "sí") {
        clog!("Cancelado.");
        return;
    }
    session.set_ignore_flash_cfg_error(feature_phone);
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
    match session.write_flash(address, &data) {
        Ok(()) => match session.read_flash(address, 0, data.len()) {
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
        },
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
                clog!(
                    "El puerto MTK apareció como {port} (driver VCOM): usando la conexión serie."
                );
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

/// MTK: verificar los assets DA/payloads en disco (tamaño +
/// SHA-256 contra la tabla de mtk::da::assets). Solo bajo
/// demanda: hashear los 78 ficheros (~150 MB) en cada
/// arranque sería demasiado lento. Imprime una línea por
/// asset con problema y el resumen final; si todo está bien,
/// solo el resumen.
fn mtk_verify_assets() {
    clog!(
        "Verificando los {} assets MTK DA en disco (tamaño + SHA-256)...",
        ASSET_FILES.len()
    );
    let report = verify_all_assets();
    for problem in report.problems() {
        clog!("{}", problem.line());
    }
    clog!("{}", report.summary_line());
}

/// Elige un dispositivo del catálogo MTK para el
/// procedimiento (su DA/preloader y su conjunto "Wipe
/// data"). None exterior = cancelado (Esc/Ctrl+C): no se
/// sigue; Some(None) = sin dispositivo (DA por defecto);
/// Some(Some(device)) = ese dispositivo.
fn pick_mtk_catalog_device() -> Option<Option<MtkDevice>> {
    let devices = embedded_devices();
    let mut items: Vec<String> = vec!["(sin dispositivo: DA por defecto)".to_string()];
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

/// Cadena DA de consola: elige el equipo en
/// BROM/Preloader, abre el BROM, lee el chip info, sube la
/// DA1, arranca la DA2 y lee la flash info + GPT/PMT. Antes
/// pregunta el dispositivo del catálogo (su DA y su
/// preloader son la sugerencia) y el preloader (para el EMI
/// si la DA pide configuración DRAM). La cadena en sí vive
/// en mtk::da_chain (una sola vez para consola, GUI y
/// probe) y cubre Legacy, XFlash y XML. None si algo falló
/// (el motivo ya quedó en el log). Sin DA2 corriendo y sin
/// flash info no hay cadena: sin límites no se escribe ni
/// se borra nada. El dispositivo del catálogo va en el
/// `device` del resultado (lo usan los modos de borrado).
fn mtk_da_chain() -> Option<DaChain> {
    let Some(session) = pick_mtk_brom_session() else {
        return None;
    };
    // Dispositivo del catálogo (opcional): su DA y su
    // preloader son la sugerencia inicial (el usuario puede
    // poner otra ruta: Enter vacío acepta la sugerencia).
    let Some(catalog_device) = pick_mtk_catalog_device() else {
        return None;
    };
    let (default_da, using_catalog_da) =
        match catalog_device.as_ref().and_then(|device| device.da_path()) {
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
    let Some(sla_key_path) = ask_or_cancel(
        "Ruta de la clave SLA de 256 bytes (vacío = sin SLA, se salta)",
        "",
    ) else {
        return None;
    };
    let sla_key_path = sla_key_path.trim().to_string();
    // La cadena en sí vive en mtk::da_chain (una sola vez
    // para consola, GUI y probe): se emite en español por
    // clog!, sin los centinelas MTK-GPT:/MTK-PMT: (los usa
    // el desplegable del panel de borrado de la GUI).
    let mut chain = run_da_chain_shared(
        &mut |line| clog!("{line}"),
        ChainLang::Spanish,
        session,
        &path,
        &preloader_path,
        &auth_path,
        &sla_key_path,
        false,
    )?;
    // Dispositivo del catálogo: la cadena no lo conoce (la
    // GUI no lo tiene); la consola lo añade al resultado.
    chain.device = catalog_device;
    Some(chain)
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
/// FRP and data), Patch Misc (formateo por recovery),
/// borrar una partición por nombre y restaurar una copia.
/// Cada acción abre su propia cadena DA (con su dispositivo
/// del catálogo).
fn mtk_partition_manager() {
    loop {
        clog!();
        clog!("--- MTK: Partition manager ---");
        let items = [
            "Listar particiones",
            "Wipe FRP",
            "Wipe data",
            "Wipe FRP and data",
            "Patch Misc (recovery wipe)",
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
            1 => mtk_wipe_mode(MtkEraseMode::Frp),
            2 => mtk_wipe_mode(MtkEraseMode::Userdata),
            3 => mtk_wipe_mode(MtkEraseMode::FrpAndUserdata),
            4 => mtk_patch_misc(),
            5 => {
                let Some(name) = ask_or_cancel("Partición a borrar", "frp") else {
                    continue;
                };
                let name = name.trim().to_string();
                if name.is_empty() {
                    clog!("Cancelado: nombre vacío.");
                    continue;
                }
                mtk_erase_partition(&name);
            }
            6 => mtk_restore_partition_backup(),
            _ => return,
        }
    }
}

/// Copia de seguridad de una partición antes de borrarla
/// (fase 1 del borrado en dos fases). Envoltorio de
/// procedures::backup_partition_before_erase, que hace el
/// trabajo; aquí solo se anota el plan en español. Devuelve
/// Ok(Some(resumen)) si se guardó copia, Ok(None) si no
/// tocaba copia (userdata sin sparse), y Err(motivo) si la
/// copia falló: el llamador cancela el borrado. `dir` es
/// None cuando no se copia nada.
fn console_backup_partition(
    chain: &mut DaChain,
    name: &str,
    sparse_userdata: bool,
    dir: Option<&Path>,
) -> Result<Option<String>, String> {
    match backup_partition_before_erase(
        &mut chain.session,
        name,
        sparse_userdata,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        dir,
        chain.hw_code,
    ) {
        Ok(BackupBeforeErase::Skipped) => {
            clog!("Copia de userdata omitida (sparse no pedido): se borra userdata sin copia.");
            Ok(None)
        }
        Ok(BackupBeforeErase::Saved(info)) => Ok(Some(info)),
        Err(BackupBeforeEraseError::NoDir) => Err("sin directorio de backup".to_string()),
        Err(BackupBeforeEraseError::Failed(error)) => Err(error),
    }
}

/// Comprobación puntual tras el borrado: relee los primeros
/// 4 KiB y verifica que están a cero (sin relectura
/// completa: en particiones de varios GB no es viable).
/// Envoltorio de procedures::spot_check_partition, que hace
/// la lectura; aquí solo se anota el resultado en español.
fn console_spot_check(chain: &mut DaChain, name: &str) {
    let Some((address, _size)) = partition_range(chain.gpt.as_ref(), chain.pmt.as_ref(), name)
    else {
        clog!("Spot-check omitido ({name}): partición no encontrada en las tablas.");
        return;
    };
    match spot_check_partition(&mut chain.session, address) {
        SpotCheck::Ok => {
            clog!("Spot-check OK ({name}): los primeros 4 KiB se leen como cero.");
        }
        SpotCheck::NotZero => {
            clog!("AVISO: spot-check FALLÓ ({name}): los primeros 4 KiB no son todo ceros tras el borrado.");
        }
        SpotCheck::ReadFailed(error) => {
            clog!("Spot-check falló al leer ({name}): {error}");
        }
        SpotCheck::AddressTooBig => {
            clog!("Spot-check omitido ({name}): la dirección no cabe en u32.");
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
/// tabla leída del equipo solo confirma que existen.
fn mtk_wipe_mode(mode: MtkEraseMode) {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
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
    } else if matches!(mode, MtkEraseMode::Userdata | MtkEraseMode::FrpAndUserdata) {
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
    let backup_dir = match default_backup_dir("partition-backups") {
        Ok(dir) => Some(dir),
        Err(error) => {
            clog!("Borrado cancelado: no se pudo localizar el directorio de backup: {error}");
            let _ = chain.session.finish();
            return;
        }
    };
    for name in &to_erase {
        match console_backup_partition(&mut chain, name, sparse_userdata, backup_dir.as_deref()) {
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
        match erase_partition_any(
            &mut chain.session,
            name,
            chain.gpt.as_ref(),
            chain.pmt.as_ref(),
        ) {
            Ok(()) => {
                clog!("Partición {name} borrada.");
                console_spot_check(&mut chain, name);
            }
            Err(error) => {
                clog!("Borrado falló en {name}: {error}. Se para el resto del plan.");
                let _ = chain.session.finish();
                return;
            }
        }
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
/// viable). El borrado es crudo por rango
/// (FORMAT_CMD 0xD4), NO el NandErase dedicado de Odin (que
/// solo existe para userdata en Samsung Download).
fn mtk_erase_partition(name: &str) {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    // Qué se va a borrar, antes de pedir confirmación: offset
    // y tamaño de la tabla (GPT o PMT). Si la partición no
    // está en ninguna tabla, se sigue: el backup y el borrado
    // dirán el error real.
    match partition_range(chain.gpt.as_ref(), chain.pmt.as_ref(), name) {
        Some((address, size)) => {
            clog!("Partición {name}: offset 0x{address:x}, {size} bytes.");
        }
        None => {
            clog!("Partición {name}: no está en la tabla GPT ni PMT leída.");
        }
    }
    if is_critical_partition_name(name) {
        clog!("ATENCIÓN: {name} es una partición crítica (sin arranque o sin IMEI si se pierde).");
        if !crate::ask_yes_no(&format!("¿Borrar la partición crítica {name} de verdad?")) {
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
    let backup_dir = match default_backup_dir("partition-backups") {
        Ok(dir) => Some(dir),
        Err(error) => {
            clog!("Borrado cancelado: no se pudo localizar el directorio de backup: {error}");
            let _ = chain.session.finish();
            return;
        }
    };
    match console_backup_partition(&mut chain, name, sparse_userdata, backup_dir.as_deref()) {
        Ok(Some(info)) => clog!("Copia guardada: {info}"),
        Ok(None) => {}
        Err(error) => {
            clog!("Borrado cancelado: la copia falló: {error}. No se borró nada.");
            let _ = chain.session.finish();
            return;
        }
    }
    match erase_partition_any(
        &mut chain.session,
        name,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
    ) {
        Ok(()) => {
            clog!("Partición {name} borrada.");
            // Comprobación puntual: primeros 4 KiB a cero.
            console_spot_check(&mut chain, name);
        }
        Err(error) => clog!("Borrado falló: {error}"),
    }
    match chain.session.finish() {
        Ok(()) => clog!("DA finished"),
        Err(error) => clog!("DA finish falló: {error}"),
    }
}

/// MTK: Patch Misc (recovery wipe): escribe en `misc` el
/// BCB `boot-recovery --wipe_data` para que al reiniciar el
/// teléfono entre en recovery y formatee la userdata él
/// mismo (el "Format Userdata (Patch Misc Partition)" de
/// EFT Pro). Envoltorio de consola de
/// mtk::patch_misc_wipe_data, que hace el trabajo: backup
/// de `misc` → escribir el BCB → verificar por readback →
/// reiniciar en modo Normal. Aquí solo se muestra el plan
/// antes de pedir confirmación y se imprime el resultado
/// del flujo (incluidos sus errores, que llevan cada uno su
/// instrucción: restaurar el backup y no reiniciar, o
/// reiniciar a mano).
///
/// OJO con el finish: el flujo ya reinicia el teléfono por
/// dentro al terminar bien (no hay que llamar a finish
/// otra vez), y si el flujo falla NO se llama a finish: un
/// readback que no coincide prohíbe reiniciar, y un aborto
/// a mitad de escritura puede haber dejado `misc` a
/// medias. En esos casos la sesión DA queda abierta y el
/// teléfono se reinicia a mano. Antes del flujo (plan
/// imposible, cancelación del usuario, sin directorio de
/// backup) sí se hace finish, como en el borrado: ahí no se
/// ha tocado nada.
fn mtk_patch_misc() {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    // Qué se va a tocar, antes de pedir confirmación: `misc`
    // tiene que existir y medir al menos 1088 B (el BCB). Si
    // el plan falla, no se ha tocado nada: finish y vuelta.
    match plan_patch_misc(chain.gpt.as_ref(), chain.pmt.as_ref()) {
        Ok(plan) => {
            clog!(
                "Partición {}: offset 0x{:x}, {} bytes.",
                plan.partition,
                plan.offset,
                plan.size
            );
        }
        Err(error) => {
            clog!("Patch Misc cancelado: {error}");
            let _ = chain.session.finish();
            return;
        }
    }
    clog!("ATENCIÓN: esto escribe en misc el BCB boot-recovery --wipe_data y reinicia el teléfono: al arrancar entrará en recovery y formateará TODOS los datos de usuario (factory reset). El formateo lo hace el recovery del propio teléfono, no esta herramienta. Antes de escribir se guarda una copia de seguridad de misc.");
    if !crate::ask_yes_no("¿Escribir el BCB de wipe_data en misc y reiniciar?") {
        clog!("Cancelado.");
        let _ = chain.session.finish();
        return;
    }
    let backup_dir = match default_backup_dir("partition-backups") {
        Ok(dir) => Some(dir),
        Err(error) => {
            clog!("Patch Misc cancelado: no se pudo localizar el directorio de backup: {error}");
            let _ = chain.session.finish();
            return;
        }
    };
    match patch_misc_wipe_data(
        &mut chain.session,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        &PatchMiscOptions {
            backup_dir,
            hw_code: chain.hw_code,
        },
    ) {
        Ok(outcome) => {
            for line in &outcome.log {
                clog!("{line}");
            }
            // Si se reinició, el flujo ya hizo finish por
            // dentro: no se llama otra vez.
        }
        Err(error) => {
            clog!("Patch Misc falló: {error}");
            clog!("No se reinició nada: la sesión DA queda abierta, reinicia el teléfono a mano para salir del modo DA.");
        }
    }
}

/// Restaurar una partición desde una copia .bin (raw o
/// sparse) por consola: pide la ruta de la copia, la
/// inspecciona (sidecar + formato + tamaño + SHA-256) y, si
/// no trae partición en el sidecar, pide el nombre. La
/// copia se verifica entera antes de escribir nada; el
/// tamaño tiene que ser exactamente el de la partición.
fn mtk_restore_partition_backup() {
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
    // La restauración solo existe en legacy (escribe por
    // DaSession): con una sesión XFlash se aborta con un
    // mensaje claro, sin escribir nada.
    let Some(legacy) = chain.session.as_legacy_mut() else {
        clog!(
            "La restauración de copias solo funciona con la DA legacy; la sesión activa es XFlash."
        );
        let _ = chain.session.finish();
        return;
    };
    clog!("ATENCIÓN: esto escribe la copia en la partición {partition_name} del equipo. No hay vuelta atrás.");
    if !crate::ask_yes_no(&format!(
        "¿Restaurar la copia en la partición {partition_name}?"
    )) {
        clog!("Cancelado.");
        let _ = chain.session.finish();
        return;
    }
    match restore_partition_backup(
        legacy,
        std::path::Path::new(&path),
        Some(partition_name.as_str()),
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
    ) {
        Ok(report) => {
            clog!("{}", report.display());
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
/// log) si algo falló. Solo existe en legacy: el llamador
/// (mtk_write_seccfg) ya comprobó que la sesión es legacy y
/// pasa su sesión directamente.
fn console_backup_seccfg(
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    format: SecCfgFormat,
) -> bool {
    let mut emit = |line: String| clog!("{line}");
    let mut out = SeccfgOut::new(&mut emit, ChainLang::Spanish);
    match backup_current_seccfg(&mut out, session, gpt, pmt, None, format) {
        Some(backup) => {
            out.say(SeccfgMsg::BackupSaved {
                path: backup.path,
                sha256: backup.sha256,
            });
            true
        }
        None => false,
    }
}

/// MTK: leer el seccfg (V3 o V4) con verificación del hash.
/// Solo lectura.
fn mtk_read_seccfg() {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    // El seccfg solo existe en legacy: con una sesión
    // XFlash se aborta con un mensaje claro, sin tocar nada.
    let Some(legacy) = chain.session.as_legacy_mut() else {
        clog!("El seccfg solo funciona con la DA legacy; la sesión activa es XFlash.");
        let _ = chain.session.finish();
        return;
    };
    let mut emit = |line: String| clog!("{line}");
    let mut out = SeccfgOut::new(&mut emit, ChainLang::Spanish);
    match detect_seccfg(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        None,
        false,
    ) {
        SeccfgDetect::Found(format) => {
            if let Some(current) = read_current_seccfg(
                &mut out,
                legacy,
                chain.gpt.as_ref(),
                None,
                format,
                SeccfgReadContext::Read,
            ) {
                clog!("{}", current.display);
            }
        }
        SeccfgDetect::Unknown => {}
        SeccfgDetect::ReadFailed => {
            // Como antes: si no se pudo leer, la sesión se
            // termina en silencio (sin la línea "DA finished").
            let _ = chain.session.finish();
            return;
        }
    }
    out.finish_session(legacy);
}

/// MTK: escribir el seccfg (bloquear/desbloquear) con sus
/// guardas (verificar antes, no-op, readback +
/// restauración). Muestra el estado actual junto al objetivo
/// antes de confirmar. DESTRUCTIVO: primero se toma una
/// copia de seguridad en disco; si la copia falla, solo se
/// escribe con una segunda confirmación explícita (por
/// defecto NO).
fn mtk_write_seccfg() {
    let Some(mut chain) = mtk_da_chain() else {
        return;
    };
    // El seccfg solo existe en legacy: con una sesión
    // XFlash se aborta con un mensaje claro, sin tocar nada.
    let Some(legacy) = chain.session.as_legacy_mut() else {
        clog!("El seccfg solo funciona con la DA legacy; la sesión activa es XFlash.");
        let _ = chain.session.finish();
        return;
    };
    let mut emit = |line: String| clog!("{line}");
    let mut out = SeccfgOut::new(&mut emit, ChainLang::Spanish);
    let format = match detect_seccfg(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        chain.pmt.as_ref(),
        None,
        false,
    ) {
        SeccfgDetect::Found(format) => format,
        // Como antes: si no se pudo leer o el formato es
        // desconocido, la sesión se termina en silencio.
        _ => {
            let _ = chain.session.finish();
            return;
        }
    };
    // Estado actual, para mostrarlo junto al objetivo.
    let Some(current) = read_current_seccfg(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        None,
        format,
        SeccfgReadContext::Read,
    ) else {
        let _ = chain.session.finish();
        return;
    };
    clog!("Estado actual: {}", current.display);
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
    clog!(
        "ATENCIÓN: esto cambia el estado de bloqueo del equipo ({}) de verdad.",
        desired.display()
    );
    if !crate::ask_yes_no(&format!("¿Escribir seccfg ({})?", desired.display())) {
        clog!("Cancelado.");
        let _ = chain.session.finish();
        return;
    }
    if !console_backup_seccfg(legacy, chain.gpt.as_ref(), chain.pmt.as_ref(), format) {
        // Sin copia: solo con anulación explícita (segunda
        // confirmación, por defecto NO).
        clog!("ATENCIÓN: la copia de seguridad falló; sin copia no hay vuelta atrás si algo sale mal.");
        if !crate::ask_yes_no("¿Escribir el seccfg SIN copia de seguridad?") {
            clog!("Cancelado: sin copia no se escribe nada.");
            let _ = chain.session.finish();
            return;
        }
        out.say(SeccfgMsg::WriteWithoutBackupWarning);
    }
    write_seccfg_op(
        &mut out,
        legacy,
        chain.gpt.as_ref(),
        None,
        format,
        desired,
        critical,
    );
    out.finish_session(legacy);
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

/// Las 18 acciones de Mi Assistant (misma numeración 1–18
/// que miasst), como etiquetas del submenú de consola. La 10
/// es Wipe EFS (confirmado por Lachi 2026-12-09, con YES y
/// aviso de daño permanente).
const MI_ASSISTANT_ACTIONS: [&str; 18] = [
    "1 Read Info",
    "2 Flash Official Recovery ROM",
    "3 ROMs That Can Be Flashed",
    "4 Format Data",
    "5 Format Cache",
    "6 Format Storage",
    "7 Format Data + Storage",
    "8 Format FRP",
    "9 Wipe Data Storage",
    "10 Wipe EFS",
    "11 Reboot",
    "12 Reboot to recovery",
    "13 Reboot to fastboot",
    "14 Reboot to bootloader",
    "15 Shutdown",
    "16 Get Minidump",
    "17 List Files",
    "18 Pull File",
];

/// Submenú "Xiaomi → Mi Assistant": las 18 acciones de
/// miasst sobre el equipo en recovery → Connect with
/// MiAssistant. Cada acción conecta de nuevo (kill-server
/// previo + apertura USB + handshake); al terminar se
/// vuelve al submenú. Esc o "Volver" vuelve a Xiaomi.
fn mi_assistant_menu() {
    loop {
        clog!();
        clog!("--- Xiaomi: Mi Assistant ---");
        clog!("El equipo tiene que estar en recovery → Connect with MiAssistant. ALEJA mata el servidor adb antes de conectar (si no, el open falla con Access denied).");
        let mut items: Vec<String> = MI_ASSISTANT_ACTIONS
            .iter()
            .map(|item| item.to_string())
            .collect();
        items.push("Volver".to_string());
        let selection = Select::new()
            .with_prompt("Elige una acción (flechas + Enter, Esc para volver)")
            .items(&items)
            .default(0)
            .interact_opt();
        let index = match selection {
            Ok(Some(index)) => index,
            _ => return,
        };
        if index == MI_ASSISTANT_ACTIONS.len() {
            return;
        }
        mi_assistant_action(index + 1);
    }
}

/// Despacha una acción de Mi Assistant por su número
/// (1–18, como miasst).
fn mi_assistant_action(number: usize) {
    match number {
        1 => mi_assistant_read_info(),
        2 => mi_assistant_flash(),
        3 => mi_assistant_check_roms(),
        4 => mi_assistant_confirmed("Format Data", |conn, confirm| {
            miassistant::format_data(conn, confirm)
        }),
        5 => mi_assistant_simple("Format Cache", |conn| miassistant::format_cache(conn)),
        6 => mi_assistant_confirmed("Format Storage", |conn, confirm| {
            miassistant::format_storage(conn, confirm)
        }),
        7 => mi_assistant_confirmed("Format Data + Storage", |conn, confirm| {
            miassistant::format_data_storage(conn, confirm)
        }),
        8 => mi_assistant_format_frp(),
        9 => mi_assistant_confirmed("Wipe Data Storage", |conn, confirm| {
            miassistant::wipe_data_storage(conn, confirm)
        }),
        10 => mi_assistant_confirmed("Wipe EFS", |conn, confirm| {
            miassistant::wipe_efs(conn, confirm)
        }),
        11 => mi_assistant_simple("Reboot", |conn| miassistant::reboot(conn)),
        12 => mi_assistant_simple("Reboot to recovery", |conn| {
            miassistant::reboot_recovery(conn)
        }),
        13 => mi_assistant_simple("Reboot to fastboot", |conn| {
            miassistant::reboot_fastboot(conn)
        }),
        14 => mi_assistant_simple("Reboot to bootloader", |conn| {
            miassistant::reboot_bootloader(conn)
        }),
        15 => mi_assistant_simple("Shutdown", |conn| miassistant::shutdown(conn)),
        16 => mi_assistant_simple("Get Minidump", |conn| miassistant::get_minidump(conn)),
        17 => mi_assistant_list_files(),
        18 => mi_assistant_pull_file(),
        _ => clog!("Acción no válida."),
    }
}

/// Conecta en modo Mi Assistant (kill-server previo +
/// apertura USB + handshake CNXN con banner `sideload::`).
/// Imprime el error y devuelve None si no se puede.
fn mi_assistant_connect() -> Option<miassistant::AdbConnection> {
    match miassistant::connect() {
        Ok(conn) => Some(conn),
        Err(error) => {
            clog!("No se pudo conectar en modo Mi Assistant: {error}");
            None
        }
    }
}

/// Pide confirmación tecleando YES: muestra el aviso y
/// devuelve true solo si se teclea exactamente YES
/// (cualquier otra cosa cancela sin enviar nada).
fn mi_assistant_confirm_yes(warning: &str) -> bool {
    clog!("{warning}");
    ask("Teclea YES para confirmar (cualquier otra cosa cancela): ") == "YES"
}

/// Una acción de una línea sobre una conexión nueva:
/// conecta, ejecuta y muestra la respuesta o el error.
fn mi_assistant_simple<F>(label: &str, action: F)
where
    F: FnOnce(&mut miassistant::AdbConnection) -> Result<String, miassistant::MiAssistantError>,
{
    let Some(mut conn) = mi_assistant_connect() else {
        return;
    };
    match action(&mut conn) {
        Ok(response) => clog!("{label}: {response}"),
        Err(error) => clog!("{label}: {error}"),
    }
}

/// Una acción destructiva sobre una conexión nueva:
/// conecta y ejecuta `action` pasándole un callback que
/// pide teclear YES con el aviso que trae la acción. Sin
/// YES no se envía nada al teléfono.
fn mi_assistant_confirmed<F>(label: &str, action: F)
where
    F: FnOnce(
        &mut miassistant::AdbConnection,
        &mut dyn FnMut(&str) -> bool,
    ) -> Result<String, miassistant::MiAssistantError>,
{
    let Some(mut conn) = mi_assistant_connect() else {
        return;
    };
    let mut confirm = |warning: &str| mi_assistant_confirm_yes(warning);
    match action(&mut conn, &mut confirm) {
        Ok(response) => clog!("{label}: {response}"),
        Err(error) => clog!("{label}: {error}"),
    }
}

/// Mi Assistant 1: Read Info (11 campos + banner).
fn mi_assistant_read_info() {
    let Some(mut conn) = mi_assistant_connect() else {
        return;
    };
    match miassistant::read_info(&mut conn) {
        Ok(info) => {
            for line in info.summary_lines() {
                clog!("{line}");
            }
        }
        Err(error) => clog!("Read Info: {error}"),
    }
}

/// Mi Assistant 3: ROMs That Can Be Flashed (opción 3 de
/// miasst): las ROMs aprobadas por el servidor para este
/// equipo, con sus enlaces bigota para bajarlas a mano.
/// ALEJA no descarga ROMs.
fn mi_assistant_check_roms() {
    let Some(mut conn) = mi_assistant_connect() else {
        return;
    };
    let info = match miassistant::read_info(&mut conn) {
        Ok(info) => info,
        Err(error) => {
            clog!("Read Info: {error}");
            return;
        }
    };
    match miassistant::check_roms(&info) {
        Ok(roms) => {
            if roms.is_empty() {
                clog!("The server approved no ROM for this device (nothing can be flashed).");
            } else {
                clog!("ROMs that can be flashed on this device (download by hand; ALEJA does not download ROMs):");
                for rom in &roms {
                    clog!("{} ({})", rom.version, rom.filename);
                    clog!("  md5: {}", rom.md5);
                    clog!("  {}", rom.download_url);
                }
            }
        }
        Err(error) => clog!("ROMs That Can Be Flashed: {error}"),
    }
}

/// Mi Assistant 2: Flash Official Recovery ROM. Pide la
/// ruta del ZIP, muestra MD5/SHA1, valida con el servidor
/// (con aviso Erase + YES si el servidor dice que borra),
/// y transfiere en dos pasadas con progreso 1/2
/// Transferring y 2/2 Installing.
///
/// El MD5/SHA1 se calcula aquí para mostrarlo y se pasa
/// ya calculado al flash: el ZIP se hashea una sola vez.
fn mi_assistant_flash() {
    let zip = ask("Ruta del ZIP del ROM Recovery oficial: ");
    if zip.is_empty() {
        return;
    }
    let path = Path::new(&zip);
    if !path.is_file() {
        clog!("No existe el fichero: {zip}");
        return;
    }
    clog!("Calculating MD5/SHA1 of the ROM file...");
    let mut last_shown = 0u64;
    let hashes = miassistant::hash_zip(
        path,
        Some(&mut |read, total| {
            if total == 0 {
                return;
            }
            let pct = read * 100 / total;
            if pct >= last_shown + 10 || read == total {
                last_shown = pct;
                clog!("Hashing... {pct}%");
            }
        }),
    );
    let (md5, sha1) = match hashes {
        Ok(hashes) => hashes,
        Err(error) => {
            clog!("No se pudo hashear el ROM: {error}");
            return;
        }
    };
    clog!("MD5: {md5}");
    clog!("SHA1: {sha1}");
    let Some(mut conn) = mi_assistant_connect() else {
        return;
    };
    let info = match miassistant::read_info(&mut conn) {
        Ok(info) => info,
        Err(error) => {
            clog!("Read Info: {error}");
            return;
        }
    };
    // Progreso 1/2 y 2/2, con una línea cada 5% (o al
    // cambiar de fase, o al 100%): un flash entero son
    // ~100 eventos de progreso y no hace falta verlos todos.
    let mut shown_phase = 0u8;
    let mut shown_pct = 0u8;
    let mut progress = |p: miassistant::FlashProgress| {
        if p.phase != shown_phase || p.percent >= shown_pct.saturating_add(5) || p.percent == 100 {
            shown_phase = p.phase;
            shown_pct = p.percent;
            clog!("{}", p.message);
        }
    };
    let mut confirm = |warning: &str| mi_assistant_confirm_yes(warning);
    match miassistant::sideload::flash_rom_prehashed(
        &mut conn,
        &info,
        path,
        (md5, sha1),
        &mut confirm,
        &mut progress,
    ) {
        Ok(final_message) => clog!("Flash OK: {final_message}"),
        Err(error) => clog!("Flash: {error}"),
    }
}

/// Mi Assistant 8: Format FRP. El signedMiToken lo pega el
/// usuario: viene del servidor de Xiaomi y ALEJA no lo
/// genera. Sin token no funciona.
fn mi_assistant_format_frp() {
    let Some(mut conn) = mi_assistant_connect() else {
        return;
    };
    clog!("Pega el signedMiToken: viene del servidor de Xiaomi y ALEJA no lo genera. Sin token no funciona.");
    let token = ask("signedMiToken: ");
    if token.is_empty() {
        clog!("Sin token no se puede hacer Format FRP.");
        return;
    }
    match miassistant::format_frp(&mut conn, &token) {
        Ok(outcome) => {
            clog!("Mi Token: {}", outcome.mitoken);
            clog!("Format FRP: {}", outcome.response);
        }
        Err(error) => clog!("Format FRP: {error}"),
    }
}

/// Mi Assistant 17: List Files (sync v2, `LIS2`). Ruta por
/// defecto /cache/.
fn mi_assistant_list_files() {
    let Some(path) = ask_or_cancel("Ruta remota (por defecto /cache/): ", "/cache/") else {
        return;
    };
    let Some(mut conn) = mi_assistant_connect() else {
        return;
    };
    match miassistant::list_files(&mut conn, &path) {
        Ok(entries) => {
            if entries.is_empty() {
                clog!("No entries in {path}.");
            } else {
                clog!("{} entries in {path}:", entries.len());
                for entry in &entries {
                    clog!(
                        "{}{}  {} bytes",
                        if miassistant::sync::is_dir_mode(entry.mode) {
                            "<dir> "
                        } else {
                            ""
                        },
                        entry.name,
                        entry.size
                    );
                }
            }
        }
        Err(error) => clog!("List Files: {error}"),
    }
}

/// Mi Assistant 18: Pull File (sync v2, `RCV2`, por
/// streaming con `.part` y renombrado al final). Ruta por
/// defecto /cache/recovery/log (el log del recovery tras
/// un flash abortado; nunca last_log, que es solo el
/// arranque).
fn mi_assistant_pull_file() {
    let Some(remote) = ask_or_cancel(
        "Fichero remoto (por defecto /cache/recovery/log): ",
        "/cache/recovery/log",
    ) else {
        return;
    };
    let dest = ask("Destino local: ");
    if dest.is_empty() {
        return;
    }
    let Some(mut conn) = mi_assistant_connect() else {
        return;
    };
    let mut next_report = 10 * 1024 * 1024u64;
    let mut progress = |received: u64| {
        if received >= next_report {
            clog!("Pull File: {received} bytes received...");
            next_report += 10 * 1024 * 1024;
        }
    };
    match miassistant::pull_file(&mut conn, &remote, Path::new(&dest), Some(&mut progress)) {
        Ok(total) => clog!("Pull File OK: {total} bytes saved to {dest}"),
        Err(error) => clog!("Pull File: {error}"),
    }
}

/// Aviso del requisito previo de Apple (driver + servicio)
/// cuando falta: se avisa, no se bloquea (el driver de la
/// versión Store de iTunes vive en otra ruta y la
/// comprobación puede no verlo; si el equipo no aparece,
/// el mensaje dice cómo instalarlo).
fn warn_apple_prerequisite() {
    match apple_mobile_device_status() {
        AppleMobileDeviceStatus::Available => {}
        AppleMobileDeviceStatus::MissingDriver => {
            clog!("Aviso: {APPLE_MOBILE_DEVICE_HINT}");
        }
        AppleMobileDeviceStatus::ServiceNotRunning => {
            clog!("Aviso: el driver de Apple está instalado pero el servicio «Apple Mobile Device Service» no está en marcha (servicios de Windows).");
        }
    }
}

/// Elige un UDID de iPhone en modo normal (idevice_id -l).
/// Con uno solo lo usa directo; con varios deja elegir;
/// sin ninguno, lo dice y devuelve None.
fn pick_iphone_udid() -> Option<String> {
    let udids = match list_udids() {
        Ok(udids) => udids,
        Err(error) => {
            clog!("No se pudo listar iPhones: {error}");
            return None;
        }
    };
    if udids.is_empty() {
        clog!("No hay ningún iPhone en modo normal (o falta Apple Mobile Device Support).");
        return None;
    }
    if udids.len() == 1 {
        return Some(udids.into_iter().next().unwrap_or_default());
    }
    let mut items: Vec<String> = udids.clone();
    items.push("Cancelar".to_string());
    let selection = Select::new()
        .with_prompt("Elige un iPhone (Esc para cancelar)")
        .items(&items)
        .default(0)
        .interact_opt();
    match selection {
        Ok(Some(index)) => udids.get(index).cloned(),
        _ => None,
    }
}

/// Elige un iPhone en el modo USB dado (VID 0x05ac). Si no
/// hay ninguno en ese modo, lo dice y devuelve None.
fn pick_iphone_device(mode: DeviceMode) -> Option<UsbDevice> {
    let devices: Vec<UsbDevice> = list_devices()
        .into_iter()
        .filter(|device| device.mode == mode && is_iphone_device(device.vendor_id))
        .collect();
    if devices.is_empty() {
        clog!(
            "No hay ningún iPhone (VID 0x05ac) en modo {}.",
            mode.label()
        );
        return None;
    }
    pick_device(&devices)
}

/// iPhone: información del equipo por `ideviceinfo` (modo
/// normal, equipo confiado). Solo lectura.
fn iphone_info_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    match iphone_device_info(Some(&udid)) {
        Ok(info) => {
            for line in info.display_lines() {
                clog!("{line}");
            }
        }
        Err(error) => clog!("No se pudo leer la información del iPhone: {error}"),
    }
}

/// iPhone: batería por `idevicediagnostics` (modo normal,
/// equipo confiado). Solo lectura.
fn iphone_battery_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    match iphone_battery_info(Some(&udid)) {
        Ok(battery) => {
            for line in battery.display_lines() {
                clog!("{line}");
            }
        }
        Err(error) => clog!("No se pudo leer la batería del iPhone: {error}"),
    }
}

/// iPhone: almacenamiento por `ideviceinfo -q
/// com.apple.disk_usage` (modo normal, equipo confiado).
/// Solo lectura.
fn iphone_storage_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    match iphone_storage_info(Some(&udid)) {
        Ok(storage) => {
            for line in storage.display_lines() {
                clog!("{line}");
            }
            clog!("Nota: en iOS 17 los valores de libre que reporta el equipo no coinciden con los que muestra Ajustes; se muestran los dos sin elegir uno.");
        }
        Err(error) => clog!("No se pudo leer el almacenamiento del iPhone: {error}"),
    }
}

/// iPhone: reiniciar o apagar por `idevicediagnostics`.
/// Pide confirmación: el equipo se reinicia o se apaga.
fn iphone_power_action(action: PowerAction) {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let confirmed = match Select::new()
        .with_prompt(format!(
            "¿Seguro que quieres {} el iPhone? Se pierde el trabajo sin guardar.",
            action.label()
        ))
        .items(&["Sí", "No, cancelar"])
        .default(1)
        .interact_opt()
    {
        Ok(Some(0)) => true,
        _ => false,
    };
    if !confirmed {
        clog!("Cancelado.");
        return;
    }
    match iphone_power_device(Some(&udid), action) {
        Ok(()) => clog!("Orden de {} enviada.", action.label()),
        Err(error) => clog!("No se pudo {} el iPhone: {error}", action.label()),
    }
}

/// iPhone: captura de pantalla por `idevicescreenshot`
/// (modo normal, equipo confiado). Requiere la Developer
/// Disk Image montada; sin ella el comando falla y lo dice.
fn iphone_screenshot_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let path = ask("Ruta donde guardar la captura (.png; vacío = screenshot.png)");
    let path = if path.trim().is_empty() {
        "screenshot.png".to_string()
    } else {
        path.trim().to_string()
    };
    match iphone_take_screenshot(Some(&udid), Path::new(&path)) {
        Ok((saved, format)) => clog!("Captura guardada en {} ({format}).", saved.display()),
        Err(error) => clog!("No se pudo hacer la captura: {error}"),
    }
}

/// iPhone: listar apps instaladas por `ideviceinstaller
/// -l` (modo normal, equipo confiado). Solo lectura.
fn iphone_list_apps_action() {
    warn_apple_prerequisite();
    if !apps_ready() {
        clog!(
            "Falta el motor de apps (ideviceinstaller.exe y libzip.dll): {}",
            missing_apps_files().join(", ")
        );
        return;
    }
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let scope = match Select::new()
        .with_prompt("¿Qué apps listar?")
        .items(&["Usuario", "Sistema", "Todas"])
        .default(0)
        .interact_opt()
    {
        Ok(Some(0)) => AppListScope::User,
        Ok(Some(1)) => AppListScope::System,
        Ok(Some(2)) => AppListScope::All,
        _ => return,
    };
    match iphone_list_apps(Some(&udid), scope) {
        Ok(apps) => {
            if apps.is_empty() {
                clog!("No hay apps instaladas en este ámbito.");
            } else {
                for app in apps {
                    clog!("{}", app.display_line());
                }
            }
        }
        Err(error) => clog!("No se pudieron listar las apps del iPhone: {error}"),
    }
}

/// iPhone: instalar un .ipa firmado por
/// `ideviceinstaller -i` (modo normal, equipo confiado).
/// La subida dura minutos en paquetes grandes.
fn iphone_install_app_action() {
    warn_apple_prerequisite();
    if !apps_ready() {
        clog!(
            "Falta el motor de apps (ideviceinstaller.exe y libzip.dll): {}",
            missing_apps_files().join(", ")
        );
        return;
    }
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let path = ask("Ruta del .ipa firmado a instalar (vacío = cancelar)");
    if path.trim().is_empty() {
        clog!("Cancelado.");
        return;
    }
    let mut log = |line: &str| clog!("{line}");
    match iphone_install_app(Some(&udid), Path::new(path.trim()), &mut log) {
        Ok(bundle_id) => clog!("App instalada: {bundle_id}."),
        Err(error) => clog!("No se pudo instalar el .ipa: {error}"),
    }
}

/// iPhone: actualizar una app ya instalada con un .ipa
/// firmado (`ideviceinstaller -g`). Mismo flujo que
/// instalar, con `Upgrading` / `Upgrade: Complete`.
fn iphone_upgrade_app_action() {
    warn_apple_prerequisite();
    if !apps_ready() {
        clog!(
            "Falta el motor de apps (ideviceinstaller.exe y libzip.dll): {}",
            missing_apps_files().join(", ")
        );
        return;
    }
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let path = ask("Ruta del .ipa firmado para actualizar (vacío = cancelar)");
    if path.trim().is_empty() {
        clog!("Cancelado.");
        return;
    }
    let mut log = |line: &str| clog!("{line}");
    match iphone_upgrade_app(Some(&udid), Path::new(path.trim()), &mut log) {
        Ok(bundle_id) => clog!("App actualizada: {bundle_id}."),
        Err(error) => clog!("No se pudo actualizar con el .ipa: {error}"),
    }
}

/// iPhone: desinstalar una app por su bundle id
/// (`ideviceinstaller -U`). Pide confirmación: la app y
/// sus datos se borran del equipo.
fn iphone_uninstall_app_action() {
    warn_apple_prerequisite();
    if !apps_ready() {
        clog!(
            "Falta el motor de apps (ideviceinstaller.exe y libzip.dll): {}",
            missing_apps_files().join(", ")
        );
        return;
    }
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let bundle_id = ask("Bundle id a desinstalar (p. ej. com.example.app; vacío = cancelar)");
    let bundle_id = bundle_id.trim().to_string();
    if bundle_id.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let confirmed = match Select::new()
        .with_prompt(format!(
            "¿Seguro que quieres desinstalar {bundle_id}? La app y sus datos se borran del equipo."
        ))
        .items(&["Sí, desinstalar", "No, cancelar"])
        .default(1)
        .interact_opt()
    {
        Ok(Some(0)) => true,
        _ => false,
    };
    if !confirmed {
        clog!("Cancelado.");
        return;
    }
    match iphone_uninstall_app(Some(&udid), &bundle_id) {
        Ok(()) => clog!("App desinstalada: {bundle_id}."),
        Err(error) => clog!("No se pudo desinstalar {bundle_id}: {error}"),
    }
}

/// iPhone: log en vivo (`idevicesyslog`, streaming línea
/// a línea). Opción 1: volcar N líneas y parar. Opción 2:
/// seguir el log hasta Ctrl-C (la cancelación mata al
/// hijo; el log no se guarda en memoria, se imprime al
/// pasar). El filtro por texto se aplica al mostrar
/// (igual que en la GUI).
fn iphone_syslog_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let process = ask("Proceso (vacío = todos; p. ej. SpringBoard)");
    let process = process.trim();
    let text = ask("Texto a buscar (vacío = sin filtro)");
    let text = text.trim();
    let quiet = match Select::new()
        .with_prompt("¿Excluir procesos ruidosos habituales (SpringBoard, CommCenter, kernel…)?")
        .items(&["No", "Sí"])
        .default(0)
        .interact_opt()
    {
        Ok(Some(1)) => true,
        _ => false,
    };
    let mode = match Select::new()
        .with_prompt("¿Volcar N líneas o seguir el log hasta Ctrl-C?")
        .items(&["Volcar N líneas", "Seguir hasta Ctrl-C"])
        .default(0)
        .interact_opt()
    {
        Ok(Some(1)) => 1,
        _ => 0,
    };
    let max_lines = if mode == 0 {
        let count = ask("¿Cuántas líneas? (p. ej. 50)");
        match count.trim().parse::<usize>() {
            Ok(count) if count > 0 => Some(count),
            _ => {
                clog!("Número no válido.");
                return;
            }
        }
    } else {
        None
    };
    let filter = SyslogFilter {
        process: if process.is_empty() {
            None
        } else {
            Some(process.to_string())
        },
        exclude: None,
        quiet,
        text: if text.is_empty() {
            None
        } else {
            Some(text.to_string())
        },
    };
    let text_filter = filter.text.clone();
    let mut lines = 0usize;
    let mut on_line = |line: &str| {
        if line_matches_text(line, text_filter.as_deref()) {
            clog!("{line}");
            lines += 1;
        }
    };
    match iphone_stream_syslog(Some(&udid), &filter, max_lines, &mut on_line) {
        Ok(count) => {
            let _ = count;
            clog!("Log en vivo parado ({lines} líneas).");
        }
        Err(error) => clog!("Error del log en vivo: {error}"),
    }
}

/// iPhone: bajar los crash reports del equipo
/// (`idevicecrashreport`) a una carpeta. No borra nada
/// del equipo (copia con `-k`) y extrae el `.crash`
/// legible de cada informe (`-e`). Al final lista los
/// reportes bajados (nombre, tipo y tamaño).
fn iphone_crash_reports_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let dir = ask("Carpeta destino (p. ej. crash-reports; vacío = cancelar)");
    let dir = dir.trim().to_string();
    if dir.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let filter = ask("Filtro por nombre (vacío = todos)");
    let filter = filter.trim();
    let options = CrashOptions {
        keep: true,
        extract: true,
        filter: if filter.is_empty() {
            None
        } else {
            Some(filter.to_string())
        },
    };
    let dir_path = PathBuf::from(&dir);
    match iphone_download_crash_reports(Some(&udid), &dir_path, &options, &mut |line| {
        clog!("{line}")
    }) {
        Ok(reports) => {
            if reports.is_empty() {
                clog!("Sin crash reports en el equipo.");
            } else {
                clog!("{} crash reports en {dir}:", reports.len());
                for report in &reports {
                    clog!("  {}", report.display_line());
                }
            }
        }
        Err(error) => clog!("No se pudieron bajar los crash reports: {error}"),
    }
}

/// iPhone: crear una copia de seguridad local por
/// `idevicebackup2 backup` (modo normal, equipo
/// confiado). La copia queda en `<carpeta>/<UDID>/`. Sin
/// --full es incremental sobre la copia anterior del mismo
/// equipo. El progreso (`Receiving ... N%`) se imprime al
/// pasar; la primera copia dura minutos.
fn iphone_create_backup_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let dir = ask("Carpeta de backups (p. ej. iphone-backups; vacío = cancelar)");
    let dir = dir.trim().to_string();
    if dir.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let full = match Select::new()
        .with_prompt("¿Copia completa (--full) o incremental?")
        .items(&["Incremental", "Completa (--full)"])
        .default(0)
        .interact_opt()
    {
        Ok(Some(1)) => true,
        Ok(Some(_)) => false,
        _ => return,
    };
    let dir_path = PathBuf::from(&dir);
    let mut log = |line: &str| clog!("{line}");
    match iphone_create_backup(Some(&udid), &dir_path, BackupOptions { full }, &mut log) {
        Ok(()) => clog!("Backup creado en {}.", dir_path.join(&udid).display()),
        Err(error) => clog!("No se pudo crear el backup: {error}"),
    }
}

/// iPhone: listar las copias de seguridad locales de una
/// carpeta (`<carpeta>/<UDID>/` con Info.plist y
/// Manifest.plist). Solo lee el disco: no toca el equipo
/// ni necesita el motor.
fn iphone_list_backups_action() {
    let dir = ask("Carpeta de backups (p. ej. iphone-backups; vacío = cancelar)");
    let dir = dir.trim().to_string();
    if dir.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let backups = list_local_backups(Path::new(&dir));
    if backups.is_empty() {
        clog!("Sin copias de seguridad en {dir}.");
    } else {
        clog!("{} copias de seguridad en {dir}:", backups.len());
        for backup in &backups {
            clog!("  {}", backup.display_line());
        }
    }
}

/// iPhone: detalles de la última copia de un equipo por
/// `idevicebackup2 info` (lee el Info.plist de
/// `<carpeta>/<UDID>/`; no escribe nada en el equipo).
fn iphone_backup_info_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let dir = ask("Carpeta de backups (p. ej. iphone-backups; vacío = cancelar)");
    let dir = dir.trim().to_string();
    if dir.is_empty() {
        clog!("Cancelado.");
        return;
    }
    match iphone_backup_info(Some(&udid), Path::new(&dir)) {
        Ok(info) => {
            for line in info.display_lines() {
                clog!("{line}");
            }
        }
        Err(error) => clog!("No se pudo leer la copia de seguridad: {error}"),
    }
}

/// iPhone: restaurar una copia de seguridad local por
/// `idevicebackup2 restore` (modo normal, equipo
/// confiado). Pide confirmación: el restore sobrescribe
/// los datos del equipo y lo reinicia al terminar. Si la
/// copia está cifrada, pide la contraseña (sin eco en
/// pantalla) y la pasa por BACKUP_PASSWORD, nunca por
/// argv.
fn iphone_restore_backup_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let dir = ask("Carpeta de backups (p. ej. iphone-backups; vacío = cancelar)");
    let dir = dir.trim().to_string();
    if dir.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let dir_path = PathBuf::from(&dir);
    let Some(backup) = list_local_backups(&dir_path)
        .into_iter()
        .find(|backup| backup.udid == udid)
    else {
        clog!("No hay copia de seguridad de ese equipo en {dir}.");
        return;
    };
    for line in backup.info.display_lines() {
        clog!("{line}");
    }
    let confirmed = match Select::new()
        .with_prompt(
            "¿Seguro que quieres restaurar esta copia? Sobrescribe los datos del iPhone y lo reinicia.",
        )
        .items(&["Sí, restaurar", "No, cancelar"])
        .default(1)
        .interact_opt()
    {
        Ok(Some(0)) => true,
        _ => false,
    };
    if !confirmed {
        clog!("Cancelado.");
        return;
    }
    let password = if backup.info.is_encrypted {
        let password = ask_password("Contraseña del backup cifrado");
        if password.is_empty() {
            clog!("Cancelado: el backup está cifrado y no se dio contraseña.");
            return;
        }
        Some(password)
    } else {
        None
    };
    let mut log = |line: &str| clog!("{line}");
    match iphone_restore_backup(
        Some(&udid),
        &dir_path,
        BackupRestoreOptions::default(),
        password.as_deref(),
        &mut log,
    ) {
        Ok(()) => clog!("Restore completado: el iPhone se reinicia."),
        Err(error) => clog!("No se pudo restaurar el backup: {error}"),
    }
}

/// Línea que muestra una entrada AFC en consola:
/// `[DIR] nombre` para directorios, `nombre — tamaño ·
/// fecha` para ficheros.
fn afc_entry_console_line(entry: &AfcEntry) -> String {
    if entry.is_dir {
        format!("[DIR] {}", entry.name)
    } else {
        match &entry.modified {
            Some(modified) => format!("{} — {} · {modified}", entry.name, format_bytes(entry.size)),
            None => format!("{} — {}", entry.name, format_bytes(entry.size)),
        }
    }
}

/// iPhone: listar un directorio del área de medios por AFC
/// (modo normal, equipo confiado). Solo lectura. Muestra
/// también el espacio libre del área de medios.
fn iphone_afc_list_dir_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let path = ask_or_cancel("Ruta remota a listar", "/");
    let Some(path) = path else {
        clog!("Cancelado.");
        return;
    };
    if let Ok(info) = iphone_afc_device_info(Some(&udid)) {
        clog!(
            "Espacio del área de medios: {} libres de {}.",
            format_bytes(info.free_bytes),
            format_bytes(info.total_bytes)
        );
    }
    match iphone_afc_list_dir(Some(&udid), &path) {
        Ok(entries) => {
            if entries.is_empty() {
                clog!("Sin entradas en {path}.");
            } else {
                for entry in &entries {
                    clog!("{}", afc_entry_console_line(entry));
                }
            }
        }
        Err(error) => clog!("No se pudo listar {path}: {error}"),
    }
}

/// iPhone: bajar un fichero del área de medios por AFC a
/// una ruta local (modo normal, equipo confiado). El
/// progreso se muestra cada 10% (o al terminar).
fn iphone_afc_download_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let remote = ask("Ruta remota del fichero (p. ej. /DCIM/IMG_0001.HEIC; vacío = cancelar)");
    let remote = remote.trim().to_string();
    if remote.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let default_local = remote
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("fichero")
        .to_string();
    let local = ask_or_cancel("Ruta local donde guardar", &default_local);
    let Some(local) = local else {
        clog!("Cancelado.");
        return;
    };
    let name = default_local.clone();
    let mut last_pct = 0u64;
    let mut progress = |done: u64, total: u64| {
        let pct = if total == 0 {
            100
        } else {
            done.saturating_mul(100) / total
        };
        if pct >= last_pct + 10 || pct == 100 {
            last_pct = pct;
            clog!("Bajando {name}: {pct}% ({done} / {total} bytes)");
        }
    };
    match iphone_afc_download_file(Some(&udid), &remote, Path::new(&local), &mut progress) {
        Ok(bytes) => clog!("Fichero bajado: {local} ({}).", format_bytes(bytes)),
        Err(error) => clog!("No se pudo bajar {remote}: {error}"),
    }
}

/// iPhone: subir un fichero local al área de medios por AFC
/// (modo normal, equipo confiado). Si el destino remoto
/// termina en `/`, se le añade el nombre del fichero
/// local. El progreso se muestra cada 10% (o al terminar).
fn iphone_afc_upload_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let local = ask("Ruta del fichero local a subir (vacío = cancelar)");
    let local = local.trim().to_string();
    if local.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let remote = ask_or_cancel("Ruta remota de destino (p. ej. /DCIM/; Enter = /)", "/");
    let Some(remote) = remote else {
        clog!("Cancelado.");
        return;
    };
    let name = local
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(&local)
        .to_string();
    let remote_path = if remote.ends_with('/') {
        format!("{remote}{name}")
    } else {
        remote.clone()
    };
    let confirm = ask(&format!(
        "Se subirá {local} a {remote_path}; si existe, se reemplazará. Escribe YES para confirmar"
    ));
    if confirm != "YES" {
        clog!("Cancelado.");
        return;
    }
    let mut last_pct = 0u64;
    let mut progress = |done: u64, total: u64| {
        let pct = if total == 0 {
            100
        } else {
            done.saturating_mul(100) / total
        };
        if pct >= last_pct + 10 || pct == 100 {
            last_pct = pct;
            clog!("Subiendo {name}: {pct}% ({done} / {total} bytes)");
        }
    };
    match iphone_afc_upload_file(Some(&udid), Path::new(&local), &remote, &mut progress) {
        Ok(bytes) => clog!("Fichero subido: {remote} ({}).", format_bytes(bytes)),
        Err(error) => clog!("No se pudo subir {local}: {error}"),
    }
}

/// iPhone: crear una carpeta en el área de medios por AFC
/// (modo normal, equipo confiado). Un solo nivel: el padre
/// tiene que existir.
fn iphone_afc_make_dir_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let path = ask("Ruta remota de la carpeta nueva (p. ej. /Fotos; vacío = cancelar)");
    let path = path.trim().to_string();
    if path.is_empty() {
        clog!("Cancelado.");
        return;
    }
    match iphone_afc_make_dir(Some(&udid), &path) {
        Ok(()) => clog!("Carpeta creada: {path}."),
        Err(error) => clog!("No se pudo crear {path}: {error}"),
    }
}

/// iPhone: borrar un fichero o una carpeta vacía del área
/// de medios por AFC (modo normal, equipo confiado). Pide
/// confirmación tecleando YES: el borrado no se puede
/// deshacer.
fn iphone_afc_remove_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let path = ask("Ruta remota a borrar (vacío = cancelar)");
    let path = path.trim().to_string();
    if path.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let confirm = ask(&format!(
        "Escribe YES para confirmar el borrado de {path} (cualquier otra cosa cancela)"
    ));
    if confirm != "YES" {
        clog!("Cancelado.");
        return;
    }
    match iphone_afc_remove_entry(Some(&udid), &path) {
        Ok(()) => clog!("Entrada borrada: {path}."),
        Err(error) => clog!("No se pudo borrar {path}: {error}"),
    }
}

/// iPhone: listar un directorio de los Documents de una app
/// por House Arrest (modo normal, equipo confiado). Solo
/// lectura.
fn iphone_afc_list_app_documents_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let bundle_id = ask("Bundle id de la app (p. ej. com.example.app; vacío = cancelar)");
    let bundle_id = bundle_id.trim().to_string();
    if bundle_id.is_empty() {
        clog!("Cancelado.");
        return;
    }
    let path = ask_or_cancel("Ruta dentro de Documents", "/");
    let Some(path) = path else {
        clog!("Cancelado.");
        return;
    };
    match iphone_afc_list_app_documents(Some(&udid), &bundle_id, &path) {
        Ok(entries) => {
            if entries.is_empty() {
                clog!("Sin entradas en {path} (Documents de {bundle_id}).");
            } else {
                for entry in &entries {
                    clog!("{}", afc_entry_console_line(entry));
                }
            }
        }
        Err(error) => clog!("No se pudo listar {path} (Documents de {bundle_id}): {error}"),
    }
}

/// iPhone: informe de verificación (lote 6): reúne modelo,
/// iOS, batería, almacenamiento, apps, copias locales y
/// estado del motor en un documento Markdown. Lo que no se
/// puede leer se marca como aviso, no se inventa. Pregunta
/// si se guarda en un fichero .md.
fn iphone_report_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    let dir = ask("Carpeta de copias de seguridad locales (p. ej. iphone-backups; vacío = no comprobar copias)");
    let dir = dir.trim().to_string();
    let report = iphone_generate_report(Some(&udid), Path::new(&dir));
    for line in report.display_lines() {
        clog!("{line}");
    }
    if report.is_ok() {
        clog!("Veredicto: todo correcto.");
    } else {
        clog!(
            "Veredicto: {} avisos (ver el resumen del informe).",
            report.warnings.len()
        );
    }
    let path = ask("Guardar el informe en un fichero .md (ruta; vacío = no guardar)");
    let path = path.trim().to_string();
    if path.is_empty() {
        return;
    }
    let content = report.to_markdown();
    match std::fs::write(&path, content) {
        Ok(()) => clog!("Informe guardado en {path}."),
        Err(error) => clog!("No se pudo guardar el informe en {path}: {error}"),
    }
}

/// iPhone: entrar a Recovery (`ideviceenterrecovery`).
/// El equipo tiene que estar en modo normal y confiado.
fn iphone_enter_recovery_action() {
    warn_apple_prerequisite();
    let Some(udid) = pick_iphone_udid() else {
        return;
    };
    match iphone_enter_recovery(&udid) {
        Ok(()) => clog!("Orden de entrada a Recovery enviada. El equipo debe aparecer como iPhone Recovery (0x05ac:0x1281)."),
        Err(error) => clog!("No se pudo entrar a Recovery: {error}"),
    }
}

/// iPhone: salir de Recovery (`irecovery -n`): reinicia a
/// modo normal. En DFU no sirve (DFU solo sale con
/// reinicio por botones o con un restore).
fn iphone_exit_recovery_action() {
    if !extended_ready() {
        clog!(
            "Falta el motor extendido (irecovery.exe y sus DLLs): {}",
            missing_extended_files().join(", ")
        );
        return;
    }
    match iphone_exit_recovery(None) {
        Ok(()) => clog!("Orden de reinicio a modo normal enviada."),
        Err(error) => clog!("No se pudo salir de Recovery: {error}"),
    }
}

/// iPhone: actualizar/restaurar con IPSW firmado por Apple
/// (`idevicerestore`). El equipo tiene que estar en
/// Recovery. Tanto actualizar como borrar requieren
/// confirmación antes de escribir; el borrado (`-e`) destruye
/// los datos. El override del
/// tamaño declarado del cryptex es opt-in y solo surte
/// efecto con el idevicerestore con el parche de 3SENN
/// (ver iphone/restore.rs).
fn iphone_restore_action() {
    if !extended_ready() {
        clog!(
            "Falta el motor extendido (idevicerestore.exe y sus DLLs): {}",
            missing_extended_files().join(", ")
        );
        return;
    }
    let Some(device) = pick_iphone_device(DeviceMode::IphoneRecovery) else {
        return;
    };
    let _ = device;
    let ipsw = ask("Ruta del .ipsw firmado por Apple para el modelo");
    if ipsw.is_empty() {
        return;
    }
    if !Path::new(&ipsw).is_file() {
        clog!("No existe el fichero: {ipsw}");
        return;
    }
    let expected_sha1 =
        ask("SHA-1 esperado del IPSW (40 hex, vacío = solo se calcula y se muestra)");
    let expected_sha1 = if expected_sha1.trim().is_empty() {
        None
    } else {
        Some(expected_sha1.trim().to_string())
    };
    let erase = match Select::new()
        .with_prompt("¿Actualizar (preserva datos) o borrar todo (restaurar, DESTRUYE los datos)?")
        .items(&[
            "Actualizar (preserva datos)",
            "Borrar todo (-e)",
            "Cancelar",
        ])
        .default(0)
        .interact_opt()
    {
        Ok(Some(0)) => false,
        Ok(Some(1)) => true,
        _ => return,
    };
    let (confirm_prompt, confirm_action) = if erase {
        (
            "El borrado DESTRUYE todos los datos del iPhone. ¿Confirmas?",
            "Sí, borrar todo",
        )
    } else {
        (
            "Se escribirá iOS desde el IPSW firmado. ¿Confirmas la actualización?",
            "Sí, actualizar",
        )
    };
    let confirmed = matches!(
        Select::new()
            .with_prompt(confirm_prompt)
            .items(&[confirm_action, "No, cancelar"])
            .default(1)
            .interact_opt(),
        Ok(Some(0))
    );
    if !confirmed {
        clog!("Cancelado.");
        return;
    }
    // Override del cryptex (opt-in): vacío = sin override
    // (comportamiento upstream). Solo tiene sentido si el
    // registro de un intento anterior muestra install_splat
    // con "Failed preallocation due to space".
    let cryptex_text = ask("Tamaño declarado del cryptex en MiB (vacío = sin override; solo si el log mostró «Failed preallocation due to space»)");
    let cryptex_size_mib = if cryptex_text.is_empty() {
        None
    } else {
        match cryptex_text.parse::<u64>() {
            Ok(size) => match validate_cryptex_size_mib(size, None) {
                Ok(()) => Some(size),
                Err(error) => {
                    clog!("Tamaño no válido: {error}");
                    return;
                }
            },
            Err(_) => {
                clog!("Tamaño no válido: «{cryptex_text}» no es un número entero.");
                return;
            }
        }
    };
    if cryptex_size_mib.is_some() {
        clog!("Aviso: el override solo surte efecto con el idevicerestore con el parche de 3SENN; con el binario sin parchear se ignora. El registro lo confirma con la línea «Declaring Cryptex1,SystemOSSize as …».");
    }
    let options = RestoreOptions {
        ipsw: PathBuf::from(&ipsw),
        ecid: None,
        erase,
        cryptex_size_mib,
        expected_sha1,
    };
    clog!(
        "Restaurando con {} (esto dura minutos; Ctrl+C o Stop lo paran)...",
        ipsw
    );
    match iphone_restore(&options, &mut |line| clog!("{line}")) {
        Ok(report) => {
            if report.finished {
                clog!("Status: Restore Finished. El iPhone debe arrancar.");
            } else {
                clog!("El restore terminó sin «Status: Restore Finished»: revisa el registro de arriba.");
            }
            if let Some((declared, real)) = report.cryptex_override {
                clog!(
                    "Override del cryptex confirmado: declarado {declared} MiB (real {real} MiB)."
                );
            } else if cryptex_size_mib.is_some() {
                clog!("El registro NO confirma el override: el idevicerestore no tiene el parche de 3SENN.");
            }
        }
        Err(error) => clog!("Restore fallido: {error}"),
    }
}

/// iPhone: consultar el estado en Recovery/DFU
/// (`irecovery -q`).
fn iphone_dfu_query_action() {
    if !extended_ready() {
        clog!(
            "Falta el motor extendido (irecovery.exe y sus DLLs): {}",
            missing_extended_files().join(", ")
        );
        return;
    }
    match dfu_query(None) {
        Ok(query) => {
            let lines = query.display_lines();
            if lines.is_empty() {
                clog!("irecovery no devolvió datos (¿hay un iPhone en Recovery o DFU conectado?).");
            } else {
                for line in lines {
                    clog!("{line}");
                }
            }
        }
        Err(error) => clog!("No se pudo consultar el equipo: {error}"),
    }
}

/// iPhone: entrar a DFU (pasos MANUALES con los botones).
/// Muestra los pasos y espera a que el equipo aparezca en
/// DFU (hasta 90 s).
fn iphone_dfu_entry_action() {
    let home_button = match Select::new()
        .with_prompt("¿Qué iPhone es?")
        .items(&[
            "iPhone 8 o posterior (sin botón Home)",
            "iPhone 7 o anterior (con botón Home)",
            "Cancelar",
        ])
        .default(0)
        .interact_opt()
    {
        Ok(Some(0)) => false,
        Ok(Some(1)) => true,
        _ => return,
    };
    for step in dfu_entry_steps(home_button) {
        clog!("{step}");
    }
    clog!("Esperando a que aparezca en DFU (hasta 90 s)...");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        if list_devices()
            .iter()
            .any(|device| device.mode == DeviceMode::IphoneDfu)
        {
            clog!(
                "Equipo en DFU detectado (0x05ac:0x1227). Usa «consultar DFU» para ver su estado."
            );
            return;
        }
        if std::time::Instant::now() >= deadline {
            clog!("No apareció ningún equipo en DFU en 90 s. Repite los pasos (la pantalla tiene que quedar en negro, sin logo).");
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

/// Acciones Huawei (huawei/): unlock temporal y permanente,
/// flash y backup. La lógica vive en el módulo; aquí
/// solo se preguntan los datos y se imprimen los pasos.
/// El usuario confirma lo destructivo antes de que se
/// ejecute nada (unlock permanente, flash de
/// particiones críticas).
fn huawei_log() -> impl FnMut(&str) {
    |line: &str| clog!("{line}")
}

/// Elige un conjunto de bootloader de huawei-bootloaders/
/// con las flechas. None si no hay ninguno o se cancela.
fn huawei_pick_bootloader_set() -> Option<String> {
    let sets = crate::huawei::list_bootloader_sets();
    if sets.is_empty() {
        clog!("No hay bootloaders en huawei-bootloaders/ (los aporta el usuario: carpeta con manifest.xml + imágenes).");
        return None;
    }
    let items: Vec<String> = sets
        .iter()
        .map(|set| format!("{} ({} imágenes)", set.title, set.images.len()))
        .collect();
    let selection = Select::new()
        .with_prompt("Bootloader (board software)")
        .items(&items)
        .default(0)
        .interact_opt();
    match selection {
        Ok(Some(index)) => Some(sets[index].name.clone()),
        _ => None,
    }
}

/// Confirmación con flechas (Sí/No, por defecto No).
fn huawei_confirm(prompt: &str) -> bool {
    matches!(
        Select::new()
            .with_prompt(prompt)
            .items(&["No, cancelar", "Sí"])
            .default(0)
            .interact_opt(),
        Ok(Some(1))
    )
}

/// Huawei: leer información por fastboot (serie, Board ID,
/// modelo, build, FBLOCK, clave de fábrica).
fn huawei_read_info() {
    clog!("Esperando fastboot Huawei (hasta 120 s)...");
    match crate::huawei::read_info(&mut huawei_log()) {
        Ok(_) => clog!("Información leída."),
        Err(error) => clog!("No se pudo leer la información: {error}"),
    }
}

/// Huawei: unlock temporal — subir el factory fastboot a
/// RAM por COM 1.0 y dejar el equipo en fastboot
/// desbloqueado esa sesión (hasta el reboot).
fn huawei_temp_unlock() {
    let Some(set) = huawei_pick_bootloader_set() else {
        return;
    };
    clog!("El equipo debe estar en modo descarga (testpoint + cable).");
    let visible = crate::huawei::list_com1_ports();
    if visible.is_empty() {
        clog!("No se ve ningún COM 1.0 todavía; esperando a que aparezca...");
    } else {
        clog!("COM 1.0 visible: {}.", visible.join(", "));
    }
    match crate::huawei::temp_unlock(&set, &mut huawei_log()) {
        Ok(report) => {
            clog!(
                "Unlock temporal OK: {} por {} (fastboot listo).",
                report.bootloader_set,
                report.port
            );
            clog!("El unlock dura hasta que el equipo se reinicie.");
        }
        Err(error) => clog!("Unlock temporal falló: {error}"),
    }
}

/// Huawei: unlock permanente — unlock temporal + escritura
/// de FBLOCK/WVLOCK/USRKEY en NVME + `fastboot oem unlock`.
/// Borra los datos del equipo; pide el código de 16
/// caracteres y confirmación explícita.
fn huawei_permanent_unlock() {
    let Some(set) = huawei_pick_bootloader_set() else {
        return;
    };
    let code = loop {
        let code = ask("Código de desbloqueo (16 caracteres A-Z0-9): ");
        if code.is_empty() {
            return;
        }
        match crate::huawei::validate_unlock_code(&code) {
            Ok(()) => break code,
            Err(error) => clog!("{error}"),
        }
    };
    let disable_fblock = huawei_confirm("¿Desbloquear FBLOCK (NVME) además de escribir el código?");
    clog!("AVISO: el unlock permanente BORRA los datos del equipo.");
    if !huawei_confirm("¿Unlock permanente? (borra los datos)") {
        clog!("Cancelado.");
        return;
    }
    match crate::huawei::permanent_unlock(&set, &code, disable_fblock, true, &mut huawei_log()) {
        Ok(_) => clog!("Unlock permanente: NVME escrito y 'oem unlock' enviado. Confirma en la pantalla del equipo."),
        Err(error) => clog!("Unlock permanente falló: {error}"),
    }
}

/// Huawei: listar particiones por `getvar:ptable`.
fn huawei_list_partitions() {
    match crate::huawei::list_partitions(&mut huawei_log()) {
        Ok(_) => {}
        Err(error) => clog!("No se pudo listar particiones: {error}"),
    }
}

/// Huawei: flashear una partición por fastboot, con backup
/// exacto previo (salvo userdata). Las particiones
/// críticas exigen confirmación explícita; si el backup no
/// se puede hacer, no se flashea.
fn huawei_flash_partition() {
    let partition = ask("Partición a flashear (p. ej. boot, system): ");
    if partition.is_empty() {
        return;
    }
    let file = ask("Fichero de imagen: ");
    if file.is_empty() {
        return;
    }
    if !Path::new(&file).is_file() {
        clog!("No existe el fichero: {file}");
        return;
    }
    let confirmed = if crate::huawei::is_critical_partition(&partition) {
        clog!("AVISO: '{partition}' es una partición crítica.");
        huawei_confirm(&format!("¿Flashear {partition} con {file}?"))
    } else {
        huawei_confirm(&format!("¿Flashear {partition} con {file}?"))
    };
    if !confirmed {
        clog!("Cancelado.");
        return;
    }
    let backup_dir = PathBuf::from(crate::huawei::BACKUP_DIR);
    let mut progress = 0u8;
    match crate::huawei::flash_partition(
        &partition,
        Path::new(&file),
        &backup_dir,
        confirmed,
        &mut huawei_log(),
        &mut |p| {
            if p != progress {
                progress = p;
                clog!("  backup: {p}%");
            }
        },
    ) {
        Ok(report) => {
            clog!("{}", report.output);
            clog!("Flash de {} OK.", report.partition);
            if let Some(backup) = report.backup {
                clog!(
                    "Backup previo: {} bytes en {}.",
                    backup.bytes,
                    backup.path.display()
                );
            }
        }
        Err(error) => clog!("Flash falló: {error}"),
    }
}

/// Huawei: backup de una partición (volcado a fichero por
/// `oem dump-emmc`, con fallback `oem dump-storage`).
fn huawei_dump_partition() {
    let partition = ask("Partición a respaldar (p. ej. oeminfo, frp): ");
    if partition.is_empty() {
        return;
    }
    let default_path = format!("{}/{}.img", crate::huawei::BACKUP_DIR, partition);
    let out = ask_or_cancel("Fichero de salida:", &default_path);
    let Some(out) = out else {
        return;
    };
    if let Some(parent) = Path::new(&out).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let mut progress = 0u8;
    match crate::huawei::dump_partition(&partition, Path::new(&out), &mut huawei_log(), &mut |p| {
        if p != progress {
            progress = p;
            clog!("  volcado: {p}%");
        }
    }) {
        Ok(report) => clog!(
            "Backup de {} OK: {} bytes en {} ({}).",
            report.partition,
            report.bytes,
            report.path.display(),
            report.method
        ),
        Err(error) => clog!("Backup falló: {error}"),
    }
}

/// Huawei: backup de oeminfo (versiones y certificados).
fn huawei_backup_oeminfo() {
    let default_path = format!("{}/oeminfo.img", crate::huawei::BACKUP_DIR);
    let out = ask_or_cancel("Fichero de salida:", &default_path);
    let Some(out) = out else {
        return;
    };
    if let Some(parent) = Path::new(&out).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let mut progress = 0u8;
    match crate::huawei::backup_oeminfo(Path::new(&out), &mut huawei_log(), &mut |p| {
        if p != progress {
            progress = p;
            clog!("  volcado: {p}%");
        }
    }) {
        Ok(report) => clog!(
            "Backup de oeminfo OK: {} bytes en {}.",
            report.bytes,
            report.path.display()
        ),
        Err(error) => clog!("Backup de oeminfo falló: {error}"),
    }
}

/// Huawei: restaurar oeminfo desde un backup.
fn huawei_restore_oeminfo() {
    let file = ask("Fichero de backup de oeminfo: ");
    if file.is_empty() {
        return;
    }
    if !Path::new(&file).is_file() {
        clog!("No existe el fichero: {file}");
        return;
    }
    if !huawei_confirm("¿Restaurar oeminfo desde este backup?") {
        clog!("Cancelado.");
        return;
    }
    match crate::huawei::restore_oeminfo(Path::new(&file), true, &mut huawei_log()) {
        Ok(_) => clog!("oeminfo restaurado."),
        Err(error) => clog!("Restaurar oeminfo falló: {error}"),
    }
}

/// Huawei: permitir el downgrade borrando las versiones de
/// oeminfo. Confirmación explícita.
fn huawei_enable_downgrade() {
    if !huawei_confirm("¿Permitir downgrade? (borra las versiones guardadas en oeminfo)") {
        clog!("Cancelado.");
        return;
    }
    match crate::huawei::enable_downgrade(true, &mut huawei_log()) {
        Ok(_) => clog!("Downgrade permitido."),
        Err(error) => clog!("Permitir downgrade incompleto: {error}"),
    }
}

/// Huawei: verificar los bootloaders en disco
/// (huawei-bootloaders/: manifiestos + SHA-1).
fn huawei_verify_assets() {
    let results = crate::huawei::verify_assets(&mut huawei_log());
    let failed = results.iter().filter(|(_, result)| result.is_err()).count();
    if results.is_empty() {
        clog!("Sin bootloaders que verificar.");
    } else if failed == 0 {
        clog!("Todos los bootloaders verificados.");
    } else {
        clog!("{failed} conjunto(s) con fallos.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mi_assistant_actions_are_the_eighteen_from_miasst() {
        assert_eq!(MI_ASSISTANT_ACTIONS.len(), 18);
        // Misma numeración 1–18 que miasst, en orden.
        for (index, item) in MI_ASSISTANT_ACTIONS.iter().enumerate() {
            let number = index + 1;
            assert!(
                item.starts_with(&format!("{number} ")),
                "la acción {number} debería empezar por \"{number} \": {item}"
            );
        }
        assert!(MI_ASSISTANT_ACTIONS[0].contains("Read Info"));
        assert!(MI_ASSISTANT_ACTIONS[1].contains("Flash Official Recovery ROM"));
        assert!(MI_ASSISTANT_ACTIONS[2].contains("ROMs That Can Be Flashed"));
        assert!(MI_ASSISTANT_ACTIONS[7].contains("Format FRP"));
        // La 10 es Wipe EFS (confirmado por Lachi 2026-12-09).
        assert!(MI_ASSISTANT_ACTIONS[9].contains("Wipe EFS"));
        assert!(MI_ASSISTANT_ACTIONS[10].contains("Reboot"));
        assert!(MI_ASSISTANT_ACTIONS[15].contains("Get Minidump"));
        assert!(MI_ASSISTANT_ACTIONS[16].contains("List Files"));
        assert!(MI_ASSISTANT_ACTIONS[17].contains("Pull File"));
    }
}
