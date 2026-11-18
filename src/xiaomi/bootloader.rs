// bootloader.rs — Estado del bootloader Xiaomi por Fastboot y
// entrada a EDL.
//
// Parte de xiaomi/ (ver mod.rs). No hay transporte propio: todo pasa
// por FastbootConnection (fastboot/protocol.rs) y AdbConnection
// (adb/mod.rs). El parseo es puro y testeable sin hardware.
//
// Formato real de `fastboot oem device-info` (INFO del bootloader,
// el OKAY final viene vacío: por eso se usa command_with_info(),
// que recoge las INFO en vez de ignorarlas):
//   (bootloader) Verity mode: true
//   (bootloader) Device unlocked: false
//   (bootloader) Device critical unlocked: false
//   (bootloader) Charger screen enabled: false
// El prefijo "(bootloader)" lo pone el cliente fastboot al imprimir;
// el equipo puede mandarlo o no, así que el parser lo acepta en
// ambos casos y es insensible a mayúsculas en claves y valores.

use crate::adb::AdbConnection;
use crate::core::bulk_channel::ChannelError;
use crate::fastboot::FastbootConnection;

/// Estado del bootloader leído con `fastboot oem device-info`.
/// Los campos que el bootloader no devolvió quedan en None.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XiaomiBootloaderInfo {
    /// `Device unlocked`: true si el bootloader está desbloqueado.
    pub device_unlocked: Option<bool>,
    /// `Device critical unlocked`: true si las particiones
    /// críticas también están desbloqueadas.
    pub device_critical_unlocked: Option<bool>,
    /// `Charger screen enabled`: pantalla de carga activada.
    pub charger_screen_enabled: Option<bool>,
}

impl XiaomiBootloaderInfo {
    /// True si el bootloader está desbloqueado (None si no se supo).
    pub fn unlocked(&self) -> Option<bool> {
        self.device_unlocked
    }

    pub fn display(&self) -> String {
        let show = |label: &str, value: &Option<bool>| {
            format!(
                "{}={}",
                label,
                match value {
                    Some(true) => "true",
                    Some(false) => "false",
                    None => "-",
                }
            )
        };
        format!(
            "Xiaomi bootloader: {} {} {}",
            show("unlocked", &self.device_unlocked),
            show("critical_unlocked", &self.device_critical_unlocked),
            show("charger_screen", &self.charger_screen_enabled),
        )
    }
}

/// Parsea las líneas INFO de `oem device-info` en un
/// XiaomiBootloaderInfo. Función pura: no toca USB. Acepta las líneas
/// con o sin el prefijo "(bootloader)" y claves/valores en cualquier
/// caso; las líneas que no reconoce se ignoran.
pub fn parse_oem_device_info(lines: &[String]) -> XiaomiBootloaderInfo {
    let mut info = XiaomiBootloaderInfo::default();
    for line in lines {
        let line = strip_bootloader_prefix(line);
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = parse_bool_value(value.trim());
        match key.as_str() {
            "device unlocked" => info.device_unlocked = value,
            "device critical unlocked" => info.device_critical_unlocked = value,
            "charger screen enabled" => info.charger_screen_enabled = value,
            _ => {}
        }
    }
    info
}

/// Quita el prefijo "(bootloader)" que el cliente fastboot pone al
/// imprimir las líneas INFO (el equipo a veces lo manda ya puesto).
fn strip_bootloader_prefix(line: &str) -> &str {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("(bootloader)") {
        rest.trim_start()
    } else if let Some(rest) = trimmed.strip_prefix("(BOOTLOADER)") {
        rest.trim_start()
    } else {
        trimmed
    }
}

/// Parsea un valor booleano de texto: true/false, 1/0, yes/no.
fn parse_bool_value(text: &str) -> Option<bool> {
    match text.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// Parsea el valor de `getvar anti` (nivel de anti-rollback de
/// Xiaomi). Acepta el valor pelado ("4"), con prefijo ("anti: 4" o
/// "(bootloader) anti: 4") y en hexadecimal ("0x4"). Devuelve None
/// si no hay un número que parsear.
pub fn parse_anti_rollback_value(output: &str) -> Option<u64> {
    let text = strip_bootloader_prefix(output).trim();
    let text = text
        .strip_prefix("anti:")
        .or_else(|| text.strip_prefix("ANTI:"))
        .unwrap_or(text)
        .trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse::<u64>().ok()
    }
}

/// Lee el estado del bootloader con `fastboot oem device-info`.
/// El equipo tiene que estar en Fastboot. Si el bootloader no conoce
/// el comando (equipos muy viejos), devuelve el error de Fastboot.
pub fn device_info(
    connection: &mut FastbootConnection,
) -> Result<XiaomiBootloaderInfo, ChannelError> {
    let (infos, _okay) = connection.command_with_info("oem device-info")?;
    Ok(parse_oem_device_info(&infos))
}

/// Lee el nivel de anti-rollback con `fastboot getvar anti`.
/// Devuelve Ok(None) si el bootloader contesta pero el valor no
/// parsea; si el bootloader no conoce la variable, devuelve el
/// error de Fastboot (el llamador decide si eso es "sin dato" o
/// un fallo).
pub fn anti_rollback(
    connection: &mut FastbootConnection,
) -> Result<Option<u64>, ChannelError> {
    let output = connection.get_var("anti")?;
    Ok(parse_anti_rollback_value(&output))
}

/// Reinicia el equipo a EDL (Qualcomm 9008) por Fastboot.
/// En equipos con el bootloader bloqueado el comando puede estar
/// deshabilitado y devuelve FAIL: eso es el bootloader negándose,
/// no un fallo de transporte. Una vez en EDL, el que habla es
/// qualcomm::SaharaSession.
pub fn enter_edl_via_fastboot(
    connection: &mut FastbootConnection,
) -> Result<(), ChannelError> {
    connection.command("oem edl")?;
    Ok(())
}

/// Reinicia el equipo a EDL (Qualcomm 9008) por ADB (`reboot edl`).
/// El equipo tiene que estar arrancado y con ADB autorizado. Una
/// vez en EDL, el que habla es qualcomm::SaharaSession.
pub fn enter_edl_via_adb(connection: &mut AdbConnection) -> Result<(), ChannelError> {
    connection.shell("reboot edl")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        parse_anti_rollback_value, parse_oem_device_info, XiaomiBootloaderInfo,
    };

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(|line| line.to_string()).collect()
    }

    #[test]
    fn device_info_locked_parses_with_prefix() {
        let info = parse_oem_device_info(&lines(
            "(bootloader) Verity mode: true\n\
             (bootloader) Device unlocked: false\n\
             (bootloader) Device critical unlocked: false\n\
             (bootloader) Charger screen enabled: false",
        ));
        assert_eq!(
            info,
            XiaomiBootloaderInfo {
                device_unlocked: Some(false),
                device_critical_unlocked: Some(false),
                charger_screen_enabled: Some(false),
            }
        );
        assert_eq!(info.unlocked(), Some(false));
    }

    #[test]
    fn device_info_unlocked_parses_without_prefix() {
        let info = parse_oem_device_info(&lines(
            "Device unlocked: true\n\
             Device critical unlocked: true\n\
             Charger screen enabled: false",
        ));
        assert_eq!(info.device_unlocked, Some(true));
        assert_eq!(info.device_critical_unlocked, Some(true));
        assert_eq!(info.charger_screen_enabled, Some(false));
        assert!(info.unlocked().unwrap_or(false));
    }

    #[test]
    fn device_info_ignores_unknown_lines_and_empty_input() {
        let info = parse_oem_device_info(&lines(
            "Verity mode: true\n\
             Something else entirely\n\
             Device unlocked: True",
        ));
        assert_eq!(info.device_unlocked, Some(true));
        assert_eq!(info.device_critical_unlocked, None);
        assert_eq!(info.charger_screen_enabled, None);

        let empty = parse_oem_device_info(&[]);
        assert_eq!(empty, XiaomiBootloaderInfo::default());
    }

    #[test]
    fn device_info_accepts_numeric_bool_values() {
        let info = parse_oem_device_info(&lines(
            "Device unlocked: 1\n\
             Device critical unlocked: 0",
        ));
        assert_eq!(info.device_unlocked, Some(true));
        assert_eq!(info.device_critical_unlocked, Some(false));
    }

    #[test]
    fn anti_rollback_parses_plain_decimal() {
        assert_eq!(parse_anti_rollback_value("4"), Some(4));
        assert_eq!(parse_anti_rollback_value("  2  "), Some(2));
    }

    #[test]
    fn anti_rollback_parses_with_prefix_and_hex() {
        assert_eq!(parse_anti_rollback_value("anti: 4"), Some(4));
        assert_eq!(
            parse_anti_rollback_value("(bootloader) anti: 2"),
            Some(2)
        );
        assert_eq!(parse_anti_rollback_value("0x4"), Some(4));
        assert_eq!(parse_anti_rollback_value("0X1a"), Some(26));
    }

    #[test]
    fn anti_rollback_returns_none_for_garbage() {
        assert_eq!(parse_anti_rollback_value(""), None);
        assert_eq!(parse_anti_rollback_value("unknown"), None);
        assert_eq!(parse_anti_rollback_value("anti: "), None);
    }

    #[test]
    fn bootloader_info_display_shows_unknown_as_dash() {
        let info = XiaomiBootloaderInfo {
            device_unlocked: Some(true),
            ..Default::default()
        };
        assert_eq!(
            info.display(),
            "Xiaomi bootloader: unlocked=true critical_unlocked=- charger_screen=-"
        );
    }
}
