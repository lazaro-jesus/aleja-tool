// cli.rs — operaciones iPhone mediante los CLIs de
// libimobiledevice (ideviceinfo, idevice_id,
// ideviceenterrecovery, idevicerestore, irecovery,
// idevicediagnostics, idevicescreenshot, ideviceinstaller,
// idevicesyslog, idevicecrashreport, idevicebackup2).
//
// Igual que adb/cli.rs: cada llamada es un proceso corto
// (sin servidor propio: en Windows los CLIs hablan con el
// servicio Apple Mobile Device en 127.0.0.1:27015), con
// timeout y cancelación (botón Stop de la GUI mata al
// hijo). El restore y la instalación de apps son la
// excepción: duran minutos y su salida se retransmite
// línea a línea (run_streaming), para que el panel vea el
// progreso. El log en vivo es otro caso: corre sin
// límite de tiempo hasta que el usuario lo para
// (run_streaming_inner con timeout None).
//
// Localización de un ejecutable (en orden): carpeta
// libimobiledevice/ del zip (assets.rs) primero; si falta,
// instalación existente (PATH y la ruta típica de MSYS2
// UCRT64 en Windows). Si no hay ninguno, error claro.
//
// Requisito previo (no empaquetable: software propietario
// de Apple): Apple Mobile Device Support instalado, con su
// driver (usbaapl64.inf) y su servicio en marcha. Sin él,
// los CLIs de modo normal no ven el equipo; Recovery/DFU
// van por libusb (irecovery/idevicerestore) y no dependen
// del servicio. Ver apple_mobile_device_status.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;
use crate::core::file_log::format_display_timestamp;

use super::apps::{
    install_app_args, install_success_marker, installed_bundle_id, list_apps_args, parse_apps_list,
    uninstall_app_args, uninstall_success_marker, upgrade_app_args, upgrade_success_marker,
    validate_bundle_id, validate_ipa, AppListScope, InstalledApp,
};
use super::assets;
use super::backup::{
    backup_args, backup_info_args, backup_list_args, list_local_backups, parse_backup_file_list,
    parse_backup_info, restore_backup_args, validate_backup_dir, BackupInfo, BackupOptions,
    BackupRestoreOptions, BACKUP_SUCCESS_MARKER, RESTORE_SUCCESS_MARKER,
};
use super::crash::{crash_report_args, list_crash_files, CrashOptions, CrashReport};
use super::dfu::{irecovery_args, parse_irecovery_query_output, DfuQuery, IrecoveryCommand};
use super::diagnostics::{
    battery_gas_gauge_args, battery_ioregentry_args, check_screenshot_bytes, parse_battery_plist,
    parse_storage_output, power_args, screenshot_args, screenshot_output_path, storage_args,
    BatteryInfo, PowerAction, StorageInfo, BATTERY_IOREG_ENTRIES, SCREENSHOT_DDI_HINT,
};
use super::info::{parse_ideviceinfo_output, IphoneInfo};
use super::report::{EngineCheck, VerificationReport};
use super::restore::{
    cryptex_override_confirmed, idevicerestore_args, validate_ipsw, RestoreOptions,
    CRYPTEX_SIZE_ENV,
};
use super::syslog::{syslog_args, SyslogFilter};

/// Tiempo para los comandos cortos (info, listado,
/// consulta DFU).
pub const SHORT_TIMEOUT: Duration = Duration::from_secs(30);

/// Tiempo para entrar/salir de Recovery.
pub const RECOVERY_TIMEOUT: Duration = Duration::from_secs(60);

/// Tiempo máximo de un restore completo (el flasheo del
/// IPSW dura minutos).
pub const RESTORE_TIMEOUT: Duration = Duration::from_secs(1800);

/// Tiempo máximo de un backup o un restore de backup: una
/// copia completa de un equipo lleno dura minutos (como el
/// restore de IPSW).
pub const BACKUP_TIMEOUT: Duration = Duration::from_secs(1800);

/// Tiempo máximo de instalar/actualizar una app (la
/// subida del .ipa por AFC y la instalación duran minutos
/// en paquetes grandes).
pub const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

/// Tiempo máximo de bajar los crash reports (la copia por
/// AFC de muchos informes puede tardar minutos).
pub const CRASH_TIMEOUT: Duration = Duration::from_secs(300);

/// Localiza un ejecutable del motor: carpeta del zip
/// primero, instalación existente después. None si no hay
/// ninguno.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    if let Ok(path) = assets::tool_path(name) {
        if path.is_file() {
            return Some(path);
        }
    }
    find_installed_tool(name)
}

fn find_installed_tool(name: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(path) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for dir in path.split(sep) {
            if !dir.is_empty() {
                candidates.push(PathBuf::from(dir).join(name));
            }
        }
    }
    if cfg!(windows) {
        // MSYS2 UCRT64, la instalación típica desde la que
        // sale el motor extendido.
        candidates.push(PathBuf::from(r"C:\msys64\ucrt64\bin").join(name));
    }
    for path in candidates {
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// Ejecuta un programa corto y recoge su salida (stdout +
/// stderr). Err si no arranca, si se agota el timeout o si
/// el usuario lo para; si termina con código distinto de 0,
/// Err con su salida.
fn run_capture(
    executable: &Path,
    args: &[String],
    timeout: Duration,
    tool: &str,
) -> Result<String, ChannelError> {
    run_capture_env(executable, args, timeout, tool, None)
}

/// Ejecuta un programa corto y recoge solo su stdout (sin
/// stderr): para salidas que se parsean línea a línea, donde
/// una línea de stderr (un aviso de libimobiledevice, que
/// sale con código 0) se colaría como dato.
fn run_capture_stdout(
    executable: &Path,
    args: &[String],
    timeout: Duration,
    tool: &str,
) -> Result<String, ChannelError> {
    let output = run_program(executable, args, timeout, tool, None)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_capture_env(
    executable: &Path,
    args: &[String],
    timeout: Duration,
    tool: &str,
    env: Option<(&str, String)>,
) -> Result<String, ChannelError> {
    let output = run_program(executable, args, timeout, tool, env)?;
    Ok(program_text(&output))
}

/// Salida de un programa ejecutado con run_program.
struct ProgramOutput {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn program_text(output: &ProgramOutput) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&stderr);
    }
    text
}

/// Ejecuta un programa con timeout y cancelación, como
/// run_program en adb/cli.rs: el hijo se mata si se agota
/// el timeout o el usuario pulsa Stop.
fn run_program(
    executable: &Path,
    args: &[String],
    timeout: Duration,
    tool: &str,
    env: Option<(&str, String)>,
) -> Result<ProgramOutput, ChannelError> {
    let mut command = Command::new(executable);
    command.args(args);
    if let Some((key, value)) = env {
        command.env(key, value);
    }
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW evita una consola fugaz desde la GUI.
        command.creation_flags(0x0800_0000);
    }
    let mut child: Child = command.spawn().map_err(|error| {
        ChannelError::Usb(format!(
            "no se pudo lanzar {}: {error}",
            executable.display()
        ))
    })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if cancel_requested() {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(ChannelError::Cancelled);
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(ChannelError::Protocol(format!(
                        "{tool} {} no respondió en {} s",
                        args.join(" "),
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(ChannelError::Usb(format!(
                    "esperar a {}: {error}",
                    executable.display()
                )));
            }
        }
    };
    let Some(status) = status else {
        let _ = out_thread.join();
        let _ = err_thread.join();
        return Err(ChannelError::Protocol(format!(
            "{tool} {} terminó sin código de salida",
            args.join(" ")
        )));
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    let output = ProgramOutput {
        success: status.success(),
        stdout,
        stderr,
    };
    if output.success {
        return Ok(output);
    }
    let message = program_text(&output).trim().to_string();
    Err(ChannelError::Protocol(if message.is_empty() {
        format!("{tool} terminó con código {}", status.code().unwrap_or(-1))
    } else {
        message
    }))
}

/// UDIDs de los equipos en modo normal que ve
/// `idevice_id -l` (uno por línea). Vacío si no hay
/// ninguno (o si falta el driver/servicio de Apple).
/// Solo stdout: idevice_id escribe avisos por stderr
/// (p. ej. de usbmuxd) con código 0, y esas líneas no
/// son UDIDs.
pub fn list_udids() -> Result<Vec<String>, ChannelError> {
    let Some(tool) = find_tool("idevice_id.exe") else {
        return Err(ChannelError::NotFound(
            "idevice_id.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    let text = run_capture_stdout(&tool, &["-l".to_string()], SHORT_TIMEOUT, "idevice_id")?;
    Ok(parse_idevice_id_list(&text))
}

/// Parsea la salida de `idevice_id -l`: un UDID por
/// línea, sin líneas vacías.
fn parse_idevice_id_list(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Información del equipo por `ideviceinfo` (modo
/// normal, equipo confiado). Sin UDID se usa el único
/// conectado; con varios, hay que pasar uno.
pub fn device_info(udid: Option<&str>) -> Result<IphoneInfo, ChannelError> {
    let Some(tool) = find_tool("ideviceinfo.exe") else {
        return Err(ChannelError::NotFound(
            "ideviceinfo.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    let mut args: Vec<String> = Vec::new();
    if let Some(udid) = udid {
        if !udid.is_empty() {
            args.push("-u".to_string());
            args.push(udid.to_string());
        }
    }
    let text = run_capture(&tool, &args, SHORT_TIMEOUT, "ideviceinfo")?;
    Ok(parse_ideviceinfo_output(&text))
}

/// Batería del equipo por `idevicediagnostics` (modo
/// normal, equipo confiado). Se prueba, en orden:
/// `ioregentry AppleSmartBattery`, `ioregentry
/// AppleARMPMUCharger` (iPhone 7 y anteriores) y
/// `diagnostics GasGauge`. Si ninguna devuelve datos de
/// batería, Err claro (no un BatteryInfo vacío que
/// parecería «0 mAh»).
pub fn battery_info(udid: Option<&str>) -> Result<BatteryInfo, ChannelError> {
    let Some(tool) = find_tool("idevicediagnostics.exe") else {
        return Err(ChannelError::NotFound(
            "idevicediagnostics.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    for entry in BATTERY_IOREG_ENTRIES {
        let args = battery_ioregentry_args(udid, entry);
        if let Ok(text) = run_capture_stdout(&tool, &args, SHORT_TIMEOUT, "idevicediagnostics") {
            let battery = parse_battery_plist(&text);
            if !battery.is_empty() {
                return Ok(battery);
            }
        }
    }
    let args = battery_gas_gauge_args(udid);
    if let Ok(text) = run_capture_stdout(&tool, &args, SHORT_TIMEOUT, "idevicediagnostics") {
        let battery = parse_battery_plist(&text);
        if !battery.is_empty() {
            return Ok(battery);
        }
    }
    Err(ChannelError::Protocol(
        "idevicediagnostics no devolvió datos de batería (el equipo no expone AppleSmartBattery ni GasGauge en este iOS, o no está confiado)"
            .to_string(),
    ))
}

/// Almacenamiento del equipo por `ideviceinfo -q
/// com.apple.disk_usage` (modo normal, equipo confiado).
/// Si el equipo no reporta ningún valor, Err claro.
pub fn storage_info(udid: Option<&str>) -> Result<StorageInfo, ChannelError> {
    let Some(tool) = find_tool("ideviceinfo.exe") else {
        return Err(ChannelError::NotFound(
            "ideviceinfo.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = storage_args(udid);
    let text = run_capture(&tool, &args, SHORT_TIMEOUT, "ideviceinfo")?;
    let storage = parse_storage_output(&text);
    if storage.is_empty() {
        return Err(ChannelError::Protocol(
            "ideviceinfo no devolvió datos de almacenamiento (com.apple.disk_usage vacío en este iOS)"
                .to_string(),
        ));
    }
    Ok(storage)
}

/// Reinicia o apaga el equipo por `idevicediagnostics`
/// (modo normal, equipo confiado). El éxito se confirma
/// con la frase que imprime el CLI ("Restarting device."
/// / "Shutting down device."): sin ella, Err aunque el
/// proceso termine con código 0.
pub fn power_device(udid: Option<&str>, action: PowerAction) -> Result<(), ChannelError> {
    let Some(tool) = find_tool("idevicediagnostics.exe") else {
        return Err(ChannelError::NotFound(
            "idevicediagnostics.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = power_args(udid, action);
    let text = run_capture(&tool, &args, RECOVERY_TIMEOUT, "idevicediagnostics")?;
    if text.contains(action.success_text()) {
        Ok(())
    } else {
        Err(ChannelError::Protocol(format!(
            "idevicediagnostics {} no confirmó la orden (salida: {})",
            action.command(),
            text.trim()
        )))
    }
}

/// Captura de pantalla por `idevicescreenshot` (modo
/// normal, equipo confiado). La ruta sin extensión se
/// completa con `.png`; otra extensión se rechaza antes de
/// lanzar nada. Devuelve (ruta final, formato detectado).
/// El éxito se verifica leyendo el fichero guardado y
/// comprobando su cabecera PNG/TIFF: si el CLI falla (lo
/// habitual sin Developer Disk Image montada, porque el
/// servicio screenshotr no existe), el error lo dice claro
/// con la pista de la DDI.
pub fn take_screenshot(
    udid: Option<&str>,
    path: &Path,
) -> Result<(PathBuf, &'static str), ChannelError> {
    let path = screenshot_output_path(path).map_err(ChannelError::Protocol)?;
    let Some(tool) = find_tool("idevicescreenshot.exe") else {
        return Err(ChannelError::NotFound(
            "idevicescreenshot.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = screenshot_args(udid, &path);
    run_capture(&tool, &args, SHORT_TIMEOUT, "idevicescreenshot")
        .map_err(|error| ChannelError::Protocol(format!("{error}. {SCREENSHOT_DDI_HINT}")))?;
    let bytes = std::fs::read(&path).map_err(|error| {
        ChannelError::Protocol(format!(
            "idevicescreenshot terminó sin dejar el fichero {}: {error}. {SCREENSHOT_DDI_HINT}",
            path.display()
        ))
    })?;
    let format = check_screenshot_bytes(&bytes).map_err(ChannelError::Protocol)?;
    Ok((path, format))
}

/// Apps instaladas por `ideviceinstaller -l` (modo
/// normal, equipo confiado). El ámbito por defecto es
/// usuario; `All` lista también las del sistema. Una
/// lista vacía es válida (un equipo sin apps de usuario
/// no es un error).
pub fn list_apps(
    udid: Option<&str>,
    scope: AppListScope,
) -> Result<Vec<InstalledApp>, ChannelError> {
    let Some(tool) = find_tool("ideviceinstaller.exe") else {
        return Err(ChannelError::NotFound(
            "ideviceinstaller.exe no encontrado: falta el motor de apps de iPhone (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = list_apps_args(udid, scope);
    // Solo stdout: la lista va por stdout y los avisos
    // por stderr se colarían como apps.
    let text = run_capture_stdout(&tool, &args, SHORT_TIMEOUT, "ideviceinstaller")?;
    Ok(parse_apps_list(&text))
}

/// Instala un .ipa firmado por `ideviceinstaller -i`
/// (modo normal, equipo confiado). El .ipa se valida en
/// el host ANTES de tocar el equipo: si no existe, no es
/// un ZIP o no trae `Payload/*.app/Info.plist`,
/// ideviceinstaller no se lanza. La salida se retransmite
/// línea a línea por `on_line` (progreso de la subida y
/// de la instalación); al terminar se devuelve el bundle
/// id instalado, leído de la línea `Installing '...'`.
/// Solo .ipa firmado para el equipo: iOS rechaza el
/// paquete sin firma válida (el CLI falla con ERROR y
/// código 128).
pub fn install_app(
    udid: Option<&str>,
    ipa: &Path,
    on_line: &mut dyn FnMut(&str),
) -> Result<String, ChannelError> {
    install_or_upgrade_app(udid, ipa, true, on_line)
}

/// Actualiza una app ya instalada con un .ipa firmado
/// (`ideviceinstaller -g`): mismo flujo que install_app
/// con `Upgrading` / `Upgrade: Complete`.
pub fn upgrade_app(
    udid: Option<&str>,
    ipa: &Path,
    on_line: &mut dyn FnMut(&str),
) -> Result<String, ChannelError> {
    install_or_upgrade_app(udid, ipa, false, on_line)
}

fn install_or_upgrade_app(
    udid: Option<&str>,
    ipa: &Path,
    install: bool,
    on_line: &mut dyn FnMut(&str),
) -> Result<String, ChannelError> {
    validate_ipa(ipa).map_err(ChannelError::Protocol)?;
    let Some(tool) = find_tool("ideviceinstaller.exe") else {
        return Err(ChannelError::NotFound(
            "ideviceinstaller.exe no encontrado: falta el motor de apps de iPhone (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = if install {
        install_app_args(udid, ipa)
    } else {
        upgrade_app_args(udid, ipa)
    };
    let verb = if install { "instalar" } else { "actualizar" };
    let marker = if install {
        install_success_marker()
    } else {
        upgrade_success_marker()
    };
    let lines = run_streaming(
        &tool,
        &args,
        INSTALL_TIMEOUT,
        "ideviceinstaller",
        None,
        on_line,
    )?;
    let text = lines.join("\n");
    if !text.contains(marker) {
        return Err(ChannelError::Protocol(format!(
            "ideviceinstaller no confirmó la operación al {verb} {} (falta «{marker}» en la salida)",
            ipa.display()
        )));
    }
    installed_bundle_id(&text).ok_or_else(|| {
        ChannelError::Protocol(format!(
            "ideviceinstaller confirmó la operación al {verb} pero el registro no trae el bundle id instalado"
        ))
    })
}

/// Desinstala una app por su bundle id
/// (`ideviceinstaller -U`, modo normal, equipo
/// confiado). El éxito se confirma con `Uninstall:
/// Complete` en la salida: sin ella, Err aunque el
/// proceso termine con código 0.
pub fn uninstall_app(udid: Option<&str>, bundle_id: &str) -> Result<(), ChannelError> {
    validate_bundle_id(bundle_id).map_err(ChannelError::Protocol)?;
    let Some(tool) = find_tool("ideviceinstaller.exe") else {
        return Err(ChannelError::NotFound(
            "ideviceinstaller.exe no encontrado: falta el motor de apps de iPhone (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = uninstall_app_args(udid, bundle_id);
    let text = run_capture(&tool, &args, SHORT_TIMEOUT, "ideviceinstaller")?;
    if text.contains(uninstall_success_marker()) {
        Ok(())
    } else {
        Err(ChannelError::Protocol(format!(
            "ideviceinstaller no confirmó la desinstalación de {bundle_id} (falta «{}» en la salida)",
            uninstall_success_marker()
        )))
    }
}

/// Log en vivo por `idevicesyslog` (modo normal, equipo
/// confiado). El proceso vuelca líneas hasta que el
/// usuario lo para (Stop en la GUI, Ctrl-C en consola),
/// se desconecta el equipo o se llega a `max_lines`
/// (None = sin límite: en vivo). Cada línea se
/// retransmite por `on_line` tal cual (sin filtrar: el
/// filtro de texto lo aplica el llamador con
/// line_matches_text). Devuelve el número de líneas
/// retransmitidas. Que no llegue ninguna línea no es
/// error: el equipo puede no registrar nada en ese rato.
pub fn stream_syslog(
    udid: Option<&str>,
    filter: &SyslogFilter,
    max_lines: Option<usize>,
    on_line: &mut dyn FnMut(&str),
) -> Result<usize, ChannelError> {
    filter.validate().map_err(ChannelError::Protocol)?;
    let Some(tool) = find_tool("idevicesyslog.exe") else {
        return Err(ChannelError::NotFound(
            "idevicesyslog.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = syslog_args(udid, filter);
    let outcome = run_streaming_inner(
        &tool,
        &args,
        "idevicesyslog",
        None,
        StreamLimits {
            timeout: None,
            max_lines,
        },
        on_line,
    )?;
    Ok(outcome.lines)
}

/// Crash reports del equipo por `idevicecrashreport`
/// (modo normal, equipo confiado). La carpeta se crea si
/// no existe (el CLI exige que exista). Las opciones
/// seguras (`-k -e`) se copian sin borrarlos del equipo
/// y se extrae el `.crash` legible (ver crash.rs). La
/// salida se retransmite línea a línea por `on_line`
/// (`Copy: <nombre>` por fichero). Devuelve los reportes
/// bajados (`.crash` y `.plist`), ordenados por nombre.
/// Sin reportes en el equipo devuelve una lista vacía
/// (no es error).
pub fn download_crash_reports(
    udid: Option<&str>,
    dir: &Path,
    options: &CrashOptions,
    on_line: &mut dyn FnMut(&str),
) -> Result<Vec<CrashReport>, ChannelError> {
    let Some(tool) = find_tool("idevicecrashreport.exe") else {
        return Err(ChannelError::NotFound(
            "idevicecrashreport.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    std::fs::create_dir_all(dir).map_err(|error| {
        ChannelError::Protocol(format!(
            "no se pudo crear la carpeta de crash reports {}: {error}",
            dir.display()
        ))
    })?;
    let args = crash_report_args(udid, dir, options);
    run_streaming(
        &tool,
        &args,
        CRASH_TIMEOUT,
        "idevicecrashreport",
        None,
        on_line,
    )?;
    Ok(list_crash_files(dir))
}

/// Copia de seguridad local por `idevicebackup2 backup`
/// (modo normal, equipo confiado). La carpeta raíz se
/// crea si no existe (el CLI exige que exista); la copia
/// queda en `<carpeta>/<UDID>/` (Info.plist,
/// Manifest.plist, Status.plist). La salida se
/// retransmite línea a línea por `on_line` (progreso
/// `Receiving ... N%`); al terminar se exige la frase
/// `Backup Successful.` en la salida. Sin ella, Err
/// aunque el proceso termine con código 0.
pub fn create_backup(
    udid: Option<&str>,
    dir: &Path,
    options: BackupOptions,
    on_line: &mut dyn FnMut(&str),
) -> Result<(), ChannelError> {
    let Some(tool) = find_tool("idevicebackup2.exe") else {
        return Err(ChannelError::NotFound(
            "idevicebackup2.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    std::fs::create_dir_all(dir).map_err(|error| {
        ChannelError::Protocol(format!(
            "no se pudo crear la carpeta de backups {}: {error}",
            dir.display()
        ))
    })?;
    let args = backup_args(udid, dir, options);
    let lines = run_streaming(
        &tool,
        &args,
        BACKUP_TIMEOUT,
        "idevicebackup2",
        None,
        on_line,
    )?;
    let text = lines.join("\n");
    if text.contains(BACKUP_SUCCESS_MARKER) {
        Ok(())
    } else {
        Err(ChannelError::Protocol(format!(
            "idevicebackup2 no confirmó el backup en {} (falta «{BACKUP_SUCCESS_MARKER}» en la salida)",
            dir.display()
        )))
    }
}

/// Restaura la última copia correcta del equipo por
/// `idevicebackup2 restore` (modo normal, equipo
/// confiado). La carpeta se valida en el host ANTES de
/// lanzar nada (Info.plist + Manifest.plist; si el
/// backup está cifrado hace falta la contraseña, que se
/// pasa por la variable BACKUP_PASSWORD, nunca por
/// argv). La salida se retransmite línea a línea por
/// `on_line` (progreso `Sending ... N%`); al terminar
/// se exige la frase `Restore Successful.` en la
/// salida. El equipo se reinicia al terminar (salvo que
/// el CLI se llame con --no-reboot, que el tool no
/// expone).
pub fn restore_backup(
    udid: Option<&str>,
    dir: &Path,
    options: BackupRestoreOptions,
    password: Option<&str>,
    on_line: &mut dyn FnMut(&str),
) -> Result<(), ChannelError> {
    let Some(tool) = find_tool("idevicebackup2.exe") else {
        return Err(ChannelError::NotFound(
            "idevicebackup2.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    // Sin UDID no se puede validar la carpeta en el host:
    // si la raíz trae una sola copia, es esa; si trae
    // varias, hay que elegir el equipo (y si no trae
    // ninguna, no hay nada que restaurar).
    let udid = match udid.filter(|udid| !udid.is_empty()) {
        Some(udid) => udid.to_string(),
        None => {
            let backups = list_local_backups(dir);
            match backups.len() {
                0 => {
                    return Err(ChannelError::Protocol(format!(
                        "no hay copias de seguridad en {}",
                        dir.display()
                    )));
                }
                1 => backups[0].udid.clone(),
                _ => {
                    return Err(ChannelError::Protocol(
                        "hay varias copias en la carpeta: elige el equipo (UDID) a restaurar"
                            .to_string(),
                    ));
                }
            }
        }
    };
    validate_backup_dir(dir, &udid, password).map_err(ChannelError::Protocol)?;
    let args = restore_backup_args(Some(&udid), dir, options);
    let env = password.map(|password| ("BACKUP_PASSWORD", password.to_string()));
    let lines = run_streaming(&tool, &args, BACKUP_TIMEOUT, "idevicebackup2", env, on_line)?;
    let text = lines.join("\n");
    if text.contains(RESTORE_SUCCESS_MARKER) {
        Ok(())
    } else {
        Err(ChannelError::Protocol(format!(
            "idevicebackup2 no confirmó el restore desde {} (falta «{RESTORE_SUCCESS_MARKER}» en la salida)",
            dir.display()
        )))
    }
}

/// Detalles de la última copia de un equipo por
/// `idevicebackup2 info` (lee el Info.plist de
/// `<carpeta>/<UDID>/`; no escribe nada en el equipo).
/// Sin UDID se usa el equipo conectado.
pub fn backup_info(udid: Option<&str>, dir: &Path) -> Result<BackupInfo, ChannelError> {
    let Some(tool) = find_tool("idevicebackup2.exe") else {
        return Err(ChannelError::NotFound(
            "idevicebackup2.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = backup_info_args(udid, dir);
    let text = run_capture_stdout(&tool, &args, SHORT_TIMEOUT, "idevicebackup2")?;
    let info = parse_backup_info(&text);
    if info.is_empty() {
        return Err(ChannelError::Protocol(format!(
            "idevicebackup2 info no devolvió datos de la copia en {}",
            dir.display()
        )));
    }
    Ok(info)
}

/// Ficheros de la última copia de un equipo por
/// `idevicebackup2 list` (CSV, una fila por fichero).
/// Sin UDID se usa el equipo conectado. Una copia sin
/// ficheros listados es válida (lista vacía, no error).
pub fn list_backup_files(udid: Option<&str>, dir: &Path) -> Result<Vec<Vec<String>>, ChannelError> {
    let Some(tool) = find_tool("idevicebackup2.exe") else {
        return Err(ChannelError::NotFound(
            "idevicebackup2.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = backup_list_args(udid, dir);
    let text = run_capture_stdout(&tool, &args, SHORT_TIMEOUT, "idevicebackup2")?;
    Ok(parse_backup_file_list(&text))
}

/// Mete el equipo en Recovery (`ideviceenterrecovery`):
/// el equipo tiene que estar en modo normal y confiado
/// (emparejado). Después, el equipo aparece como
/// 0x05ac:0x1281. Con UDID vacío no se pasa argumento:
/// ideviceenterrecovery usa el único equipo conectado
/// (misma convención que device_info con `-u`).
pub fn enter_recovery(udid: &str) -> Result<(), ChannelError> {
    let Some(tool) = find_tool("ideviceenterrecovery.exe") else {
        return Err(ChannelError::NotFound(
            "ideviceenterrecovery.exe no encontrado: falta el motor libimobiledevice (ver panel iPhone)".to_string(),
        ));
    };
    run_capture(
        &tool,
        &enter_recovery_args(udid),
        RECOVERY_TIMEOUT,
        "ideviceenterrecovery",
    )?;
    Ok(())
}

/// Argumentos de `ideviceenterrecovery` para un UDID:
/// vacío → sin argumento (único equipo conectado).
fn enter_recovery_args(udid: &str) -> Vec<String> {
    if udid.is_empty() {
        Vec::new()
    } else {
        vec![udid.to_string()]
    }
}

/// Ejecuta un comando de irecovery y devuelve su salida.
fn run_irecovery(command: &IrecoveryCommand, ecid: Option<&str>) -> Result<String, ChannelError> {
    let Some(tool) = find_tool("irecovery.exe") else {
        return Err(ChannelError::NotFound(
            "irecovery.exe no encontrado: falta el motor extendido (ver panel iPhone)".to_string(),
        ));
    };
    let args = irecovery_args(command, ecid);
    run_capture(&tool, &args, SHORT_TIMEOUT, "irecovery")
}

/// Consulta el estado del equipo en Recovery/DFU
/// (`irecovery -q`).
pub fn dfu_query(ecid: Option<&str>) -> Result<DfuQuery, ChannelError> {
    let text = run_irecovery(&IrecoveryCommand::Query, ecid)?;
    Ok(parse_irecovery_query_output(&text))
}

/// Saca el equipo de Recovery reiniciándolo a modo normal
/// (`irecovery -n`). En DFU no sirve: DFU solo sale con
/// reinicio por botones o con un restore.
pub fn exit_recovery(ecid: Option<&str>) -> Result<(), ChannelError> {
    run_irecovery(&IrecoveryCommand::RebootToNormal, ecid)?;
    Ok(())
}

/// Envía un comando iBoot al equipo en Recovery/DFU
/// (`irecovery -c`).
pub fn dfu_send_command(ecid: Option<&str>, command: &str) -> Result<String, ChannelError> {
    run_irecovery(&IrecoveryCommand::SendCommand(command.to_string()), ecid)
}

/// Envía un fichero al equipo en Recovery/DFU
/// (`irecovery -f`): solo iBSS/iBEC de un IPSW firmado
/// (ver dfu.rs). El fichero tiene que existir: irecovery
/// no distingue "fichero ausente" de un fallo del equipo,
/// así que se comprueba antes de invocar nada.
pub fn dfu_send_file(ecid: Option<&str>, path: &Path) -> Result<String, ChannelError> {
    if !path.is_file() {
        return Err(ChannelError::Protocol(format!(
            "no existe el fichero: {}",
            path.display()
        )));
    }
    run_irecovery(&IrecoveryCommand::SendFile(path.to_path_buf()), ecid)
}

/// Resultado de un restore.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// True si el registro trae "Status: Restore Finished".
    pub finished: bool,
    /// (declarado, real) si el registro confirma que el
    /// override del cryptex se aplicó.
    pub cryptex_override: Option<(u64, u64)>,
    /// Todas las líneas del registro del restore.
    pub lines: Vec<String>,
}

/// Actualiza/restaura el equipo con el IPSW
/// (idevicerestore). El equipo tiene que estar en
/// Recovery. La salida se retransmite línea a línea por
/// `on_line` (progreso en el panel); al terminar se
/// devuelve el informe. El override del cryptex solo se
/// pasa si options.cryptex_size_mib tiene valor (nunca
/// forzado) y solo surte efecto con el idevicerestore con
/// el parche de 3SENN (ver restore.rs).
pub fn restore(
    options: &RestoreOptions,
    on_line: &mut dyn FnMut(&str),
) -> Result<RestoreReport, ChannelError> {
    // El IPSW se valida en el host ANTES de tocar el
    // equipo: si el fichero es malo (no existe, no es un
    // ZIP, no trae BuildManifest.plist o su SHA-1 no
    // coincide con el esperado), idevicerestore no se
    // lanza. El SHA-1 calculado sale en el registro.
    let sha1 = validate_ipsw(&options.ipsw, options.expected_sha1.as_deref())
        .map_err(ChannelError::Protocol)?;
    on_line(&format!("IPSW SHA-1: {sha1}"));
    let Some(tool) = find_tool("idevicerestore.exe") else {
        return Err(ChannelError::NotFound(
            "idevicerestore.exe no encontrado: falta el motor extendido (ver panel iPhone)"
                .to_string(),
        ));
    };
    let args = idevicerestore_args(options);
    let env = options
        .cryptex_size_mib
        .map(|size| (CRYPTEX_SIZE_ENV, size.to_string()));
    let output = run_streaming(
        &tool,
        &args,
        RESTORE_TIMEOUT,
        "idevicerestore",
        env,
        on_line,
    )?;
    let text = output.join("\n");
    Ok(RestoreReport {
        finished: text.contains("Status: Restore Finished"),
        cryptex_override: cryptex_override_confirmed(&text),
        lines: output,
    })
}

/// Límites de una ejecución en streaming (ver
/// run_streaming_inner).
struct StreamLimits {
    /// None = sin límite de tiempo (log en vivo: corre
    /// hasta que el usuario lo para o el hijo termina).
    timeout: Option<Duration>,
    /// None = sin límite de líneas.
    max_lines: Option<usize>,
}

/// Resultado de una ejecución en streaming.
struct StreamOutcome {
    /// Líneas retransmitidas por on_line.
    lines: usize,
    /// True si se paró por llegar a max_lines (el hijo
    /// se mató a propósito, no es un error).
    stopped_by_max_lines: bool,
}

/// Ejecuta un programa largo retransmitiendo su salida
/// línea a línea (stdout y stderr mezclados, en orden de
/// llegada). Timeout y cancelación como en run_program.
/// Devuelve todas las líneas (el restore y la instalación
/// las necesitan para confirmar el éxito por el registro).
#[allow(clippy::too_many_arguments)]
fn run_streaming(
    executable: &Path,
    args: &[String],
    timeout: Duration,
    tool: &str,
    env: Option<(&str, String)>,
    on_line: &mut dyn FnMut(&str),
) -> Result<Vec<String>, ChannelError> {
    let mut lines: Vec<String> = Vec::new();
    let mut collect = |line: &str| {
        lines.push(line.to_string());
        on_line(line);
    };
    run_streaming_inner(
        executable,
        args,
        tool,
        env,
        StreamLimits {
            timeout: Some(timeout),
            max_lines: None,
        },
        &mut collect,
    )?;
    Ok(lines)
}

/// Núcleo del streaming (el mismo bucle para el restore,
/// la instalación y el log en vivo): lanza el proceso,
/// retransmite sus líneas por on_line y espera a que
/// termine, a que el usuario lo pare (cancelación) o a
/// que se agoten los límites. Sin límite de tiempo el
/// proceso corre indefinidamente (log en vivo); con
/// max_lines se mata al hijo al llegar y se devuelve Ok.
/// A diferencia de run_streaming, NO acumula las líneas:
/// un log en vivo de minutos no cabe en memoria dos
/// veces (el llamador ya las guarda donde tocan).
#[allow(clippy::too_many_arguments)]
fn run_streaming_inner(
    executable: &Path,
    args: &[String],
    tool: &str,
    env: Option<(&str, String)>,
    limits: StreamLimits,
    on_line: &mut dyn FnMut(&str),
) -> Result<StreamOutcome, ChannelError> {
    let mut command = Command::new(executable);
    command.args(args);
    if let Some((key, value)) = env {
        command.env(key, value);
    }
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child: Child = command.spawn().map_err(|error| {
        ChannelError::Usb(format!(
            "no se pudo lanzar {}: {error}",
            executable.display()
        ))
    })?;
    let (tx, rx) = mpsc::channel::<String>();
    // stdout y stderr son tipos distintos (ChildStdout /
    // ChildStderr): un hilo por cada uno, no un bucle sobre
    // una lista (no compila).
    if let Some(stdout) = child.stdout.take() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }
    drop(tx);
    let mut count: usize = 0;
    let deadline = limits.timeout.map(|timeout| Instant::now() + timeout);
    // Estado de salida del hijo, si ya se observó: el
    // bucle lo devuelve (sin variable mutable que el
    // compilador marque como no leída).
    let exit_status: Option<std::process::ExitStatus> = loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                on_line(&line);
                count += 1;
                if let Some(max) = limits.max_lines {
                    if count >= max {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Ok(StreamOutcome {
                            lines: count,
                            stopped_by_max_lines: true,
                        });
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel_requested() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ChannelError::Cancelled);
                }
                if let Some(deadline) = deadline {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(ChannelError::Protocol(format!(
                            "{tool} no terminó en {} s",
                            limits.timeout.map(|t| t.as_secs()).unwrap_or(0)
                        )));
                    }
                }
                match child.try_wait() {
                    Ok(Some(status)) => {
                        // Terminó: vaciar lo que quede.
                        while let Ok(line) = rx.try_recv() {
                            on_line(&line);
                            count += 1;
                        }
                        break Some(status);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(ChannelError::Usb(format!(
                            "esperar a {}: {error}",
                            executable.display()
                        )));
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // Los dos lectores terminaron: el hijo está
                // a punto de terminar (o ya terminó).
                match child.try_wait() {
                    Ok(Some(status)) => {
                        break Some(status);
                    }
                    Ok(None) => {
                        // Sin lectores pero vivo: esperar al
                        // estado sin bloquear la cancelación.
                        let status = child.wait().map_err(|error| {
                            ChannelError::Usb(format!(
                                "esperar a {}: {error}",
                                executable.display()
                            ))
                        })?;
                        break Some(status);
                    }
                    Err(error) => {
                        return Err(ChannelError::Usb(format!(
                            "esperar a {}: {error}",
                            executable.display()
                        )));
                    }
                }
            }
        }
    };
    let status = match exit_status {
        Some(status) => status,
        None => child.wait().map_err(|error| {
            ChannelError::Usb(format!("esperar a {}: {error}", executable.display()))
        })?,
    };
    if !status.success() {
        return Err(ChannelError::Protocol(format!(
            "{tool} terminó con código {}",
            status.code().unwrap_or(-1)
        )));
    }
    Ok(StreamOutcome {
        lines: count,
        stopped_by_max_lines: false,
    })
}

/// Informe de verificación del equipo (lote 6): reúne
/// modelo, iOS, batería, almacenamiento, apps de usuario,
/// copias locales y estado del motor. Cada comprobación que
/// falla se queda como aviso con su motivo, NO tumba el
/// informe: un informe con avisos sigue siendo un informe
/// (ver report.rs). Sin equipo conectado, todas las lecturas
/// del equipo fallan y el informe lo dice.
pub fn generate_report(udid: Option<&str>, backup_dir: &Path) -> VerificationReport {
    let generated_at = format_display_timestamp(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0),
    );
    let (info, info_error) = match device_info(udid) {
        Ok(info) => (Some(info), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let (battery, battery_error) = match battery_info(udid) {
        Ok(battery) => (Some(battery), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let (storage, storage_error) = match storage_info(udid) {
        Ok(storage) => (Some(storage), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let (apps, apps_error) = match list_apps(udid, AppListScope::User) {
        Ok(apps) => (Some(apps), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let mut local_backups = list_local_backups(backup_dir);
    if let Some(udid) = udid {
        if !udid.is_empty() {
            local_backups.retain(|backup| backup.udid == udid);
        }
    }
    // Sin motor base no se puede afirmar nada del extendido:
    // todo él falta también (ver assets::missing_core_tools).
    let missing_core = assets::missing_core_tools();
    let missing_extended = if missing_core.is_empty() {
        assets::missing_extended_files()
    } else {
        assets::extended_files()
    };
    let engine = EngineCheck {
        missing_core_tools: missing_core.iter().map(|name| name.to_string()).collect(),
        missing_extended_files: missing_extended
            .iter()
            .map(|name| name.to_string())
            .collect(),
        apps_ready: assets::apps_ready(),
        apple_mobile_device: apple_mobile_device_status(),
    };
    VerificationReport::new(
        generated_at,
        udid.filter(|udid| !udid.is_empty())
            .map(|udid| udid.to_string()),
        info,
        info_error,
        battery,
        battery_error,
        storage,
        storage_error,
        apps,
        apps_error,
        local_backups,
        backup_dir.to_path_buf(),
        engine,
    )
}

/// Estado del requisito previo de Apple en Windows:
/// Apple Mobile Device Support (driver + servicio).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppleMobileDeviceStatus {
    /// Driver presente y servicio en marcha.
    Available,
    /// Falta el driver (o no se pudo comprobar).
    MissingDriver,
    /// Driver presente pero el servicio no está en marcha.
    ServiceNotRunning,
}

/// Comprueba el requisito previo de Apple (solo Windows:
/// en otro sistema devuelve MissingDriver, porque el
/// driver de Apple no existe ahí). No toca el equipo.
pub fn apple_mobile_device_status() -> AppleMobileDeviceStatus {
    if !cfg!(windows) {
        return AppleMobileDeviceStatus::MissingDriver;
    }
    let driver_paths = [
        r"C:\Program Files\Common Files\Apple\Mobile Device Support\Drivers\usbaapl64.inf",
        r"C:\Program Files (x86)\Common Files\Apple\Mobile Device Support\Drivers\usbaapl64.inf",
    ];
    if !driver_paths.iter().any(|path| Path::new(path).is_file()) {
        return AppleMobileDeviceStatus::MissingDriver;
    }
    // Servicio en marcha: `sc query` y buscar RUNNING.
    let output = Command::new("sc")
        .args(["query", "Apple Mobile Device Service"])
        .output();
    match output {
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            if text.contains("RUNNING") {
                AppleMobileDeviceStatus::Available
            } else {
                AppleMobileDeviceStatus::ServiceNotRunning
            }
        }
        Err(_) => AppleMobileDeviceStatus::ServiceNotRunning,
    }
}

/// Texto de ayuda cuando falta el requisito previo de
/// Apple (para el panel): cómo instalarlo, sin
/// empaquetarlo (software propietario de Apple).
pub const APPLE_MOBILE_DEVICE_HINT: &str = "Falta Apple Mobile Device Support (driver y servicio de Apple; no se puede empaquetar). Instálalo con: winget install --id Apple.AppleMobileDeviceSupport -e  (o desde la app Apple Devices de Microsoft Store). Después, desbloquea el iPhone y toca «Confiar en este ordenador».";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_tool_returns_none_for_unknown_name() {
        // Un nombre que no está en ninguna tabla ni en
        // PATH: None (no pánico, no ruta inventada).
        assert!(find_tool("nope-definitivamente-no-existe.exe").is_none());
    }

    #[test]
    fn apple_status_is_missing_driver_off_windows() {
        // En esta máquina Linux no hay driver de Apple: el
        // estado es MissingDriver (en Windows depende del
        // equipo, así que este test solo vale fuera de
        // Windows).
        if !cfg!(windows) {
            assert_eq!(
                apple_mobile_device_status(),
                AppleMobileDeviceStatus::MissingDriver
            );
        }
    }

    #[test]
    fn restore_timeout_is_30_minutes() {
        assert_eq!(RESTORE_TIMEOUT, Duration::from_secs(1800));
    }

    #[test]
    fn backup_timeout_is_30_minutes() {
        assert_eq!(BACKUP_TIMEOUT, Duration::from_secs(1800));
    }

    #[test]
    fn idevice_id_list_parses_one_udid_per_line() {
        assert_eq!(
            parse_idevice_id_list("00008030-001A2B3C4D5E6F7\n\n  00008030-001A2B3C4D5E6F8  \n"),
            vec![
                "00008030-001A2B3C4D5E6F7".to_string(),
                "00008030-001A2B3C4D5E6F8".to_string(),
            ]
        );
        assert!(parse_idevice_id_list("").is_empty());
        assert!(parse_idevice_id_list("\n  \n").is_empty());
    }

    #[test]
    fn enter_recovery_args_omits_empty_udid() {
        // UDID vacío → sin argumento: ideviceenterrecovery
        // usa el único equipo conectado, en vez de recibir
        // "" como UDID y fallar.
        assert!(enter_recovery_args("").is_empty());
        assert_eq!(
            enter_recovery_args("00008030-001A2B3C4D5E6F7"),
            vec!["00008030-001A2B3C4D5E6F7".to_string()]
        );
    }

    #[test]
    fn dfu_send_file_rejects_missing_file_before_invoking() {
        // La comprobación va antes de buscar irecovery: no
        // hace falta el binario para que falle.
        let error = dfu_send_file(None, Path::new("/no/existe/iBSS.n51ap.RELEASE.im4p"))
            .expect_err("fichero ausente");
        assert!(
            error.to_string().contains("no existe el fichero"),
            "{error}"
        );
    }

    #[test]
    fn apple_hint_mentions_winget() {
        assert!(APPLE_MOBILE_DEVICE_HINT.contains("winget"));
        assert!(APPLE_MOBILE_DEVICE_HINT.contains("Confiar"));
    }

    #[test]
    fn take_screenshot_rejects_non_png_before_invoking() {
        // La comprobación de la extensión va antes de
        // buscar idevicescreenshot: no hace falta el
        // binario para que falle.
        let error = take_screenshot(None, Path::new("cap.jpg")).expect_err("extensión no png");
        assert!(error.to_string().contains(".png"), "{error}");
    }

    #[test]
    fn power_device_fails_without_tool() {
        // Sin idevicediagnostics en PATH ni en assets no
        // hay binario: NotFound, no un falso éxito.
        if find_tool("idevicediagnostics.exe").is_none() {
            let error = power_device(None, PowerAction::Restart).expect_err("sin binario");
            assert!(
                error.to_string().contains("idevicediagnostics.exe"),
                "{error}"
            );
        }
    }

    #[test]
    fn stream_syslog_rejects_invalid_filter_before_invoking() {
        // La validación va antes de buscar idevicesyslog:
        // proceso y exclusión a la vez fallan sin lanzar
        // nada (el binario no hace falta para que falle).
        let filter = SyslogFilter {
            process: Some("SpringBoard".to_string()),
            exclude: Some("kernel".to_string()),
            quiet: false,
            text: None,
        };
        let mut lines = Vec::new();
        let mut on_line = |line: &str| lines.push(line.to_string());
        let error = stream_syslog(None, &filter, None, &mut on_line).expect_err("filtro inválido");
        assert!(
            error.to_string().contains("no se pueden usar a la vez"),
            "{error}"
        );
        assert!(lines.is_empty());
    }

    #[test]
    fn crash_timeout_is_five_minutes() {
        assert_eq!(CRASH_TIMEOUT, Duration::from_secs(300));
    }

    #[test]
    fn generate_report_without_device_reports_warnings() {
        // Sin equipo conectado, las lecturas del equipo
        // fallan y el informe lo dice con avisos, sin
        // tumbarse: el informe se genera igual.
        let report = generate_report(None, Path::new("iphone-backups"));
        assert!(!report.generated_at.is_empty());
        assert!(!report.is_ok());
        assert!(report.info.is_none());
        assert!(report.battery.is_none());
        assert!(report.storage.is_none());
        assert!(report.apps.is_none());
        assert!(report.summary_line().starts_with("AVISOS"));
        assert!(!report.display_lines().is_empty());
    }
}
