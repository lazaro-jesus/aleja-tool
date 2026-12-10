// huawei/procedures.rs — Procedimientos Huawei: unlock
// temporal, unlock permanente, FRP, flash, backup (volcado),
// oeminfo y downgrade.
//
// El flujo siempre es el mismo: COM 1.0 (testpoint) ->
// subir el factory fastboot a RAM -> fastboot por USB.
// Cada procedimiento registra sus pasos con `on_line`
// (consola y GUI usan el mismo texto) y devuelve un
// informe; nada escribe sin que el llamador lo haya
// confirmado antes (las confirmaciones viven en menu.rs y
// en el panel GUI, no aquí).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;
use crate::fastboot::FastbootCli;

use super::assets::{load_bootloader_set, verify_bootloader_sets};
use super::detect::{wait_for_com1, wait_for_fastboot};
use super::fastboot_usb::HuaweiFastboot;
use super::manifest::BootloaderSet;
use super::nvme::{read_device_info, validate_unlock_code, write_unlock_code, HuaweiDeviceInfo};
use super::vcom::VcomFlasher;

/// Espera estándar de ALEJA para que aparezca un puerto o
/// un equipo (120 s, como port_wait).
pub const HUAWEI_WAIT_TIMEOUT: Duration = Duration::from_secs(120);

/// Carpeta donde se guardan los backups de particiones.
pub const BACKUP_DIR: &str = "huawei-backups";

/// Particiones que exigen confirmación explícita antes de
/// flashearse (boot, recovery, vbmeta, bootloader, NV...).
pub const CRITICAL_PARTITIONS: &[&str] = &[
    "boot",
    "boot_a",
    "boot_b",
    "recovery",
    "recovery_ramdisk",
    "recovery_a",
    "recovery_b",
    "vbmeta",
    "vbmeta_system",
    "vbmeta_vendor",
    "xloader",
    "fastboot",
    "nvme",
    "oeminfo",
    "dtb",
    "dts",
    "kernel",
    "teeos",
    "trustfirmware",
    "trustzone",
    "modem",
    "modem_fw",
    "hisi",
];

/// True si la partición es crítica (confirmación explícita
/// antes de flashear).
pub fn is_critical_partition(partition: &str) -> bool {
    CRITICAL_PARTITIONS.contains(&partition)
}

/// Resultado de subir el factory fastboot a RAM.
#[derive(Clone, Debug)]
pub struct TempUnlockReport {
    /// Puerto COM 1.0 usado.
    pub port: String,
    /// Conjunto de bootloader subido.
    pub bootloader_set: String,
    /// Serie USB del fastboot resultante.
    pub serial: Option<String>,
}

/// Sube el factory fastboot a RAM: espera el COM 1.0, sube
/// cada imagen del manifiesto a su dirección y espera a que
/// el equipo re-enumere en fastboot. El unlock es temporal:
/// dura hasta el reboot.
pub fn temp_unlock(
    bootloader_set: &str,
    on_line: &mut dyn FnMut(&str),
) -> Result<TempUnlockReport, ChannelError> {
    let set = load_bootloader_set(bootloader_set).map_err(|error| ChannelError::NotFound(error))?;
    set.validate().map_err(ChannelError::Protocol)?;
    on_line(&format!(
        "Bootloader '{}' verificado ({} imágenes, {} bytes).",
        set.title,
        set.images.len(),
        set.total_size()
    ));
    on_line("Esperando el puerto HUAWEI USB COM 1.0 (haz el testpoint y conecta el cable)...");
    let Some(port) = wait_for_com1(HUAWEI_WAIT_TIMEOUT) else {
        return Err(ChannelError::Protocol(
            "no HUAWEI USB COM 1.0 port appeared".to_string(),
        ));
    };
    on_line(&format!("COM 1.0 en {port}."));
    upload_bootloader_set(&set, &port, on_line)?;
    on_line("Bootloader subido a RAM. Esperando fastboot por USB...");
    let info = wait_for_fastboot(HUAWEI_WAIT_TIMEOUT).ok_or_else(|| {
        ChannelError::Protocol("the device did not enumerate as fastboot".to_string())
    })?;
    let serial = info.serial_number().map(str::to_string);
    on_line(&format!(
        "Fastboot listo{}.",
        serial
            .as_deref()
            .map(|s| format!(" (serie {s})"))
            .unwrap_or_default()
    ));
    Ok(TempUnlockReport {
        port,
        bootloader_set: set.title.clone(),
        serial,
    })
}

/// Sube todas las imágenes de un conjunto por COM 1.0.
fn upload_bootloader_set(
    set: &BootloaderSet,
    port: &str,
    on_line: &mut dyn FnMut(&str),
) -> Result<(), ChannelError> {
    let mut flasher = VcomFlasher::open(port)?;
    for image in &set.images {
        if cancel_requested() {
            return Err(ChannelError::Cancelled);
        }
        on_line(&format!(
            "Subiendo {} (0x{:08x})...",
            image.role, image.address
        ));
        let mut last_progress = 0u8;
        flasher.write_image(&image.path, image.address, &mut |progress| {
            if progress != last_progress {
                last_progress = progress;
                on_line(&format!("  {}: {progress}%", image.role));
            }
        })?;
        on_line(&format!("  {} subido.", image.role));
    }
    Ok(())
}

/// Unlock permanente: unlock temporal + escritura de
/// FBLOCK/WVLOCK/USRKEY en NVME + `fastboot oem unlock
/// <código>` con el módulo fastboot existente. Tras el
/// `oem unlock`, el equipo muestra la pantalla de
/// confirmación: el usuario debe aceptarla con volumen +
/// power (el equipo se reinicia y borra los datos).
pub fn permanent_unlock(
    bootloader_set: &str,
    code: &str,
    disable_fblock: bool,
    on_line: &mut dyn FnMut(&str),
) -> Result<(), ChannelError> {
    validate_unlock_code(code).map_err(ChannelError::Protocol)?;
    let temp = temp_unlock(bootloader_set, on_line)?;
    let mut client = HuaweiFastboot::wait_and_open(HUAWEI_WAIT_TIMEOUT)?;
    let info = read_device_info(&mut client);
    for line in info.summary_lines() {
        on_line(&line);
    }
    if info.fblock_unlocked {
        on_line("FBLOCK ya está desbloqueado: se escriben WVLOCK/USRKEY igualmente.");
    }
    on_line("Escribiendo FBLOCK/WVLOCK/USRKEY en NVME...");
    write_unlock_code(&mut client, code, disable_fblock)?;
    on_line("NVME escrito. Reiniciando a fastboot...");
    let _ = client.reboot_bootloader();
    drop(client);
    let serial = temp.serial.clone().unwrap_or_default();
    let mut cli = FastbootCli::connect(&serial)?;
    cli.wait_for_device(HUAWEI_WAIT_TIMEOUT)?;
    on_line("Ejecutando 'fastboot oem unlock <código>'...");
    let output = cli.oem(&["unlock".to_string(), code.to_string()])?;
    on_line(&output);
    on_line("CONFIRMA en la pantalla del equipo (volumen + power): el unlock permanente borra los datos.");
    Ok(())
}

/// Resultado de borrar FRP: un paso por comando.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrpStep {
    pub command: String,
    pub ok: bool,
    pub output: String,
}

/// Borra FRP con el fastboot de fábrica (el mismo patrón
/// de 3 pasos que usa Kirin-Tool): `erase frp`,
/// `erase config`, `oem frp-erase`. Devuelve el resultado
/// por paso; el conjunto es OK solo si los tres lo son.
pub fn wipe_frp(on_line: &mut dyn FnMut(&str)) -> Result<Vec<FrpStep>, ChannelError> {
    let mut client = HuaweiFastboot::wait_and_open(HUAWEI_WAIT_TIMEOUT)?;
    let mut steps = Vec::new();
    for command in ["erase frp", "erase config", "oem frp-erase"] {
        let response = client.command_text(command)?;
        let step = FrpStep {
            command: command.to_string(),
            ok: response.is_okay(),
            output: response.full_text(),
        };
        on_line(&format!(
            "{}: {}",
            command,
            if step.ok { "OKAY" } else { "FAIL" }
        ));
        steps.push(step);
    }
    if steps.iter().all(|step| step.ok) {
        Ok(steps)
    } else {
        Err(ChannelError::Protocol(format!(
            "FRP erase incomplete: {}",
            steps
                .iter()
                .filter(|step| !step.ok)
                .map(|step| step.command.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )))
    }
}

/// Lista las particiones del equipo (`getvar:ptable`): el
/// fastboot de fábrica devuelve una línea INFO `:nombre`
/// por partición.
pub fn list_partitions(on_line: &mut dyn FnMut(&str)) -> Result<Vec<String>, ChannelError> {
    let mut client = HuaweiFastboot::wait_and_open(HUAWEI_WAIT_TIMEOUT)?;
    let text = client.getvar("ptable")?;
    let partitions = parse_ptable(&text);
    on_line(&format!("Particiones ({}):", partitions.len()));
    for name in &partitions {
        on_line(&format!("  {name}"));
    }
    Ok(partitions)
}

/// Parsea la salida de `getvar:ptable`: líneas INFO
/// `:nombre` (la CLI añade el prefijo "(bootloader) ", que
/// aquí se quita si viene).
pub fn parse_ptable(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let payload = line.strip_prefix("(bootloader)").unwrap_or(line).trim();
        if let Some(name) = payload.strip_prefix(':') {
            let name = name.trim();
            if !name.is_empty() && !names.contains(&name.to_string()) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// Resultado de un volcado de partición.
#[derive(Clone, Debug)]
pub struct DumpReport {
    pub partition: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// Comando que funcionó ("dump-emmc" o "dump-storage").
    pub method: String,
}

/// Vuelca una partición a fichero: primero
/// `oem dump-emmc <part> "<ruta>"` y, si falla,
/// `oem dump-storage <part> "<ruta>"` (el mismo orden que
/// Kirin-Tool). El volcado solo funciona con el fastboot de
/// fábrica y el cliente nativo: el fastboot de serie no
/// guarda los datos que sube el equipo (ver docs/huawei.md).
pub fn dump_partition(
    partition: &str,
    out_path: &Path,
    on_line: &mut dyn FnMut(&str),
    on_progress: &mut dyn FnMut(u8),
) -> Result<DumpReport, ChannelError> {
    let mut client = HuaweiFastboot::wait_and_open(HUAWEI_WAIT_TIMEOUT)?;
    dump_partition_with_client(&mut client, partition, out_path, on_line, on_progress)
}

/// Volcado con un cliente ya abierto (para usarlo dentro de
/// otro procedimiento, p. ej. el backup previo al flash).
pub fn dump_partition_with_client(
    client: &mut HuaweiFastboot,
    partition: &str,
    out_path: &Path,
    on_line: &mut dyn FnMut(&str),
    on_progress: &mut dyn FnMut(u8),
) -> Result<DumpReport, ChannelError> {
    for method in ["dump-emmc", "dump-storage"] {
        let command = format!("oem {method} {partition} \"{}\"", out_path.display());
        match client.command_dump_to_file(&command, out_path, on_progress) {
            Ok(bytes) => {
                on_line(&format!(
                    "Volcado de {partition}: {bytes} bytes en {}.",
                    out_path.display()
                ));
                return Ok(DumpReport {
                    partition: partition.to_string(),
                    path: out_path.to_path_buf(),
                    bytes,
                    method: method.to_string(),
                });
            }
            Err(error) => {
                on_line(&format!("{method} falló: {error}"));
            }
        }
    }
    Err(ChannelError::Protocol(format!(
        "cannot dump partition '{partition}': both dump-emmc and dump-storage failed"
    )))
}

/// Resultado de flashear una partición.
#[derive(Clone, Debug)]
pub struct FlashReport {
    pub partition: String,
    /// Backup previo (None solo para userdata, excluida
    /// por regla, o si no había fastboot de fábrica para
    /// volcar: en ese caso NO se flashea).
    pub backup: Option<DumpReport>,
    /// Salida de `fastboot flash`.
    pub output: String,
}

/// Flashea una partición por fastboot con el módulo
/// existente, con backup exacto previo (salvo userdata,
/// excluida por regla). `allow_critical` debe ser true solo
/// si el usuario ya confirmó explícitamente (particiones
/// críticas). Si el backup no se puede hacer, NO se
/// flashea: la regla de backup no se salta.
pub fn flash_partition(
    partition: &str,
    file: &Path,
    backup_dir: &Path,
    allow_critical: bool,
    on_line: &mut dyn FnMut(&str),
    on_progress: &mut dyn FnMut(u8),
) -> Result<FlashReport, ChannelError> {
    if !file.is_file() {
        return Err(ChannelError::NotFound(format!(
            "image file not found: {}",
            file.display()
        )));
    }
    if is_critical_partition(partition) && !allow_critical {
        return Err(ChannelError::Protocol(format!(
            "partition '{partition}' is critical: explicit confirmation required"
        )));
    }
    let backup = if partition == "userdata" {
        on_line("userdata: sin backup previo (excluida por regla).");
        None
    } else {
        std::fs::create_dir_all(backup_dir)
            .map_err(|error| ChannelError::Usb(error.to_string()))?;
        let backup_path = backup_dir.join(format!("{partition}.img"));
        on_line(&format!(
            "Backup previo de {partition} en {}...",
            backup_path.display()
        ));
        let mut client = HuaweiFastboot::wait_and_open(HUAWEI_WAIT_TIMEOUT)?;
        let report =
            dump_partition_with_client(&mut client, partition, &backup_path, on_line, on_progress)?;
        Some(report)
    };
    let mut cli = FastbootCli::connect("")?;
    let output = cli.flash(partition, file, false)?;
    on_line(&format!("Flash de {partition}: OK."));
    Ok(FlashReport {
        partition: partition.to_string(),
        backup,
        output,
    })
}

/// Backup de oeminfo (`oem dump-emmc oeminfo`): la
/// partición que guarda versiones y certificados; Hydra y
/// Kirin-Tool la respaldan antes de tocar FRP.
pub fn backup_oeminfo(
    out_path: &Path,
    on_line: &mut dyn FnMut(&str),
    on_progress: &mut dyn FnMut(u8),
) -> Result<DumpReport, ChannelError> {
    dump_partition("oeminfo", out_path, on_line, on_progress)
}

/// Restaura oeminfo desde un backup (`flash oeminfo <fichero>`).
pub fn restore_oeminfo(file: &Path, on_line: &mut dyn FnMut(&str)) -> Result<String, ChannelError> {
    if !file.is_file() {
        return Err(ChannelError::NotFound(format!(
            "oeminfo backup not found: {}",
            file.display()
        )));
    }
    let mut cli = FastbootCli::connect("")?;
    let output = cli.flash("oeminfo", file, false)?;
    on_line("oeminfo restaurado.");
    Ok(output)
}

/// Resultado de permitir el downgrade: un paso por comando.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DowngradeStep {
    pub command: String,
    pub ok: bool,
    pub output: String,
}

/// Permite el downgrade borrando las versiones guardadas en
/// oeminfo (el mismo patrón que Kirin-Tool):
/// `oem oeminfoerase-amssver/basever/custver/preloadver`.
/// Devuelve el resultado por paso; OK solo si los cuatro
/// lo son.
pub fn enable_downgrade(on_line: &mut dyn FnMut(&str)) -> Result<Vec<DowngradeStep>, ChannelError> {
    let mut client = HuaweiFastboot::wait_and_open(HUAWEI_WAIT_TIMEOUT)?;
    let mut steps = Vec::new();
    for command in [
        "oem oeminfoerase-amssver",
        "oem oeminfoerase-basever",
        "oem oeminfoerase-custver",
        "oem oeminfoerase-preloadver",
    ] {
        let response = client.command_text(command)?;
        let step = DowngradeStep {
            command: command.to_string(),
            ok: response.is_okay(),
            output: response.full_text(),
        };
        on_line(&format!(
            "{}: {}",
            command,
            if step.ok { "OKAY" } else { "FAIL" }
        ));
        steps.push(step);
    }
    if steps.iter().all(|step| step.ok) {
        Ok(steps)
    } else {
        Err(ChannelError::Protocol(
            "enable downgrade incomplete".to_string(),
        ))
    }
}

/// Lee la información del equipo por fastboot (serie,
/// Board ID, modelo, build, FBLOCK, clave de fábrica).
pub fn read_info(on_line: &mut dyn FnMut(&str)) -> Result<HuaweiDeviceInfo, ChannelError> {
    let mut client = HuaweiFastboot::wait_and_open(HUAWEI_WAIT_TIMEOUT)?;
    let info = read_device_info(&mut client);
    for line in info.summary_lines() {
        on_line(&line);
    }
    Ok(info)
}

/// Verifica los bootloaders en disco (conjuntos + SHA-1).
pub fn verify_assets(on_line: &mut dyn FnMut(&str)) -> Vec<(String, Result<(), String>)> {
    let results = verify_bootloader_sets();
    if results.is_empty() {
        on_line("No hay bootloaders en huawei-bootloaders/ (los aporta el usuario).");
    }
    for (name, result) in &results {
        match result {
            Ok(()) => on_line(&format!("{name}: OK.")),
            Err(error) => on_line(&format!("{name}: FALLO: {error}")),
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ptable_names() {
        let text = "(bootloader) :xloader\n(bootloader) :fastboot\n(bootloader) :frp\n";
        assert_eq!(parse_ptable(text), vec!["xloader", "fastboot", "frp"]);
        // Sin el prefijo de la CLI también vale.
        assert_eq!(parse_ptable(":a\n:b\n"), vec!["a", "b"]);
        // Sin ':' no es una partición; sin duplicados.
        assert_eq!(parse_ptable(":a\nplain\n:a\n"), vec!["a"]);
        assert!(parse_ptable("").is_empty());
    }

    #[test]
    fn critical_partitions_cover_boot_and_nvme() {
        assert!(is_critical_partition("boot"));
        assert!(is_critical_partition("vbmeta"));
        assert!(is_critical_partition("oeminfo"));
        assert!(is_critical_partition("nvme"));
        assert!(!is_critical_partition("system"));
        assert!(!is_critical_partition("userdata"));
        assert!(!is_critical_partition("frp"));
    }
}
