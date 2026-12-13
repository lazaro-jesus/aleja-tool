// huawei/nvme.rs — Variables NVME en el fastboot de
// fábrica y lectura de información del equipo.
//
// Mecanismo (PotatoNV/Core.cs, leído, no copiado): escribir
// una variable NVME es mandar como comando fastboot los
// bytes crudos `getvar:nve:<PROP>@` + el valor binario. El
// equipo responde con un texto que contiene "set nv ok".
// - FBLOCK: 1 byte (1 = bloqueado, 0 = desbloqueado).
// - WVLOCK: el código de desbloqueo en ASCII (16 chars).
// - USRKEY: SHA-256 del código, 32 bytes crudos.
// Si escribir FBLOCK falla, PotatoNV prueba `oem hwdog
// certify set <estado>` y luego `oem backdoor set <estado>`;
// un comando que responde "equal" también vale (ya estaba
// en ese estado).
//
// Lectura de info (también PotatoNV/ReadInfo): serie USB,
// `oem read_bsn` (Board ID), `oem get-product-model`,
// `oem get-build-number`, `oem lock-state info` (con
// fallback `oem backdoor info`; FBLOCK desbloqueado si el
// texto casa con FB...UNLOCKED) y `getvar:nve:WVLOCK` (la
// clave de fábrica guardada, 16 caracteres).

use sha2::{Digest, Sha256};

use crate::core::bulk_channel::ChannelError;

use super::fastboot_usb::HuaweiFastboot;

/// Longitud del código de desbloqueo (16 caracteres).
pub const UNLOCK_CODE_LEN: usize = 16;

/// Valida un código de desbloqueo: 16 caracteres A–Z0–9
/// (el formato que genera PotatoNV y el que acepta el
/// fastboot de Huawei).
pub fn validate_unlock_code(code: &str) -> Result<(), String> {
    if code.len() != UNLOCK_CODE_LEN {
        return Err(format!(
            "unlock code must be {UNLOCK_CODE_LEN} characters (got {})",
            code.len()
        ));
    }
    if !code
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err("unlock code must contain only A-Z and 0-9".to_string());
    }
    Ok(())
}

/// SHA-256 del código (32 bytes crudos para USRKEY).
pub fn unlock_code_sha256(code: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(code.as_bytes());
    hasher.finalize().into()
}

/// Escribe una variable NVME: comando crudo
/// `getvar:nve:<prop>@` + valor. Éxito si la respuesta
/// contiene "set nv ok" (insensible a mayúsculas).
pub fn set_nvme_prop(
    client: &mut HuaweiFastboot,
    prop: &str,
    value: &[u8],
) -> Result<(), ChannelError> {
    let mut command = format!("getvar:nve:{prop}@").into_bytes();
    command.extend_from_slice(value);
    let response = client.command(&command)?;
    if !response.is_okay() {
        return Err(ChannelError::Protocol(format!(
            "write nve:{prop} failed: {}",
            response.full_text()
        )));
    }
    if response.full_text().to_lowercase().contains("set nv ok") {
        Ok(())
    } else {
        Err(ChannelError::Protocol(format!(
            "write nve:{prop}: device did not confirm ('set nv ok' missing): {}",
            response.full_text()
        )))
    }
}

/// Lee una variable NVME (`getvar:nve:<prop>`).
pub fn read_nvme_prop(client: &mut HuaweiFastboot, prop: &str) -> Result<String, ChannelError> {
    client.getvar(&format!("nve:{prop}"))
}

/// Busca una racha de 16 caracteres [A-Za-z0-9] en el texto
/// (la clave de fábrica que devuelve `getvar:nve:WVLOCK`).
pub fn find_factory_key(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut run_start = 0usize;
    let mut run_len = 0usize;
    for (i, &byte) in bytes.iter().enumerate() {
        if byte.is_ascii_alphanumeric() {
            if run_len == 0 {
                run_start = i;
            }
            run_len += 1;
            if run_len == UNLOCK_CODE_LEN {
                return Some(text[run_start..=i].to_string());
            }
        } else {
            run_len = 0;
        }
    }
    None
}

/// Lee la clave de fábrica guardada en NVME (WVLOCK).
/// None si no hay ninguna guardada.
pub fn read_factory_key(client: &mut HuaweiFastboot) -> Result<Option<String>, ChannelError> {
    let value = read_nvme_prop(client, "WVLOCK")?;
    Ok(find_factory_key(&value))
}

/// True si el texto de `oem lock-state info` indica FBLOCK
/// desbloqueado. El patrón de PotatoNV es
/// `FB[\w: ]{1,}UNLOCKED` (p. ej. "FB: UNLOCKED"): tras
/// "FB", una racha de al menos un carácter [A-Za-z0-9_: ]
/// que contenga "UNLOCKED" no al principio de la racha
/// (tiene que haber algo entre FB y UNLOCKED, como exige
/// el `{1,}` del patrón; la racha no se traga el
/// "UNLOCKED" porque se busca dentro de ella).
pub fn fblock_unlocked_from_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'F' && bytes[i + 1] == b'B' {
            // Racha tras "FB": solo alfanuméricos, ':' y ' '.
            let mut j = i + 2;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b':' || bytes[j] == b' ')
            {
                j += 1;
            }
            let segment = &text[i + 2..j];
            if let Some(position) = segment.find("UNLOCKED") {
                if position >= 1 {
                    return true;
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

/// Escribe FBLOCK (1 byte: 1 bloqueado, 0 desbloqueado)
/// con los fallbacks de PotatoNV: si el write NVME falla,
/// `oem hwdog certify set <estado>` y luego
/// `oem backdoor set <estado>`; una respuesta "equal" vale
/// como éxito (el estado ya era ese).
pub fn set_fblock(client: &mut HuaweiFastboot, unlocked: bool) -> Result<(), ChannelError> {
    let state: u8 = if unlocked { 0 } else { 1 };
    match set_nvme_prop(client, "FBLOCK", &[state]) {
        Ok(()) => return Ok(()),
        Err(first_error) => {
            for fallback in [
                format!("oem hwdog certify set {state}"),
                format!("oem backdoor set {state}"),
            ] {
                match client.command_text(&fallback) {
                    Ok(response)
                        if response.is_okay()
                            || response.full_text().to_lowercase().contains("equal") =>
                    {
                        return Ok(());
                    }
                    _ => continue,
                }
            }
            Err(first_error)
        }
    }
}

/// Escribe las tres variables del unlock permanente, en
/// orden: FBLOCK, WVLOCK (código ASCII), USRKEY (SHA-256
/// del código, 32 bytes crudos). Si FBLOCK o WVLOCK fallan,
/// no se sigue: el unlock no funcionaría.
pub fn write_unlock_code(
    client: &mut HuaweiFastboot,
    code: &str,
    disable_fblock: bool,
) -> Result<(), ChannelError> {
    validate_unlock_code(code).map_err(ChannelError::Protocol)?;
    set_fblock(client, disable_fblock)?;
    set_nvme_prop(client, "WVLOCK", code.as_bytes())?;
    let hash = unlock_code_sha256(code);
    set_nvme_prop(client, "USRKEY", &hash)?;
    Ok(())
}

/// Información del equipo leída por el fastboot de fábrica.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HuaweiDeviceInfo {
    /// Serie USB (del descriptor, no de fastboot).
    pub serial: Option<String>,
    /// Board ID (`oem read_bsn`).
    pub board_id: Option<String>,
    /// Modelo (`oem get-product-model`).
    pub model: Option<String>,
    /// Build (`oem get-build-number`, sin ':').
    pub build: Option<String>,
    /// FBLOCK desbloqueado (según `oem lock-state info`).
    pub fblock_unlocked: bool,
    /// Texto crudo de `oem lock-state info`.
    pub lock_state_text: String,
    /// Clave de fábrica guardada en WVLOCK, si la hay.
    pub factory_key: Option<String>,
}

impl HuaweiDeviceInfo {
    /// Una línea por campo, para el log/consola.
    pub fn summary_lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!("Serial: {}", self.serial.as_deref().unwrap_or("(unknown)")),
            format!(
                "Board ID: {}",
                self.board_id.as_deref().unwrap_or("(unknown)")
            ),
            format!("Model: {}", self.model.as_deref().unwrap_or("(unknown)")),
            format!("Build: {}", self.build.as_deref().unwrap_or("(unknown)")),
            format!(
                "FBLOCK: {}",
                if self.fblock_unlocked {
                    "UNLOCKED"
                } else {
                    "locked"
                }
            ),
        ];
        if let Some(key) = &self.factory_key {
            lines.push(format!("Factory key (WVLOCK): {key}"));
        }
        lines
    }
}

/// Lee la información del equipo por fastboot. Cada campo
/// es best-effort: si un comando falla, el campo queda en
/// None pero se sigue con los demás.
pub fn read_device_info(client: &mut HuaweiFastboot) -> HuaweiDeviceInfo {
    let mut info = HuaweiDeviceInfo {
        serial: client.serial().map(str::to_string),
        ..Default::default()
    };
    if let Ok(response) = client.command_text("oem read_bsn") {
        if response.is_okay() {
            info.board_id = Some(response.full_text().trim().to_string());
        }
    }
    if let Ok(response) = client.command_text("oem get-product-model") {
        if response.is_okay() {
            info.model = Some(response.full_text().trim().to_string());
        }
    }
    if let Ok(response) = client.command_text("oem get-build-number") {
        if response.is_okay() {
            info.build = Some(response.full_text().replace(':', "").trim().to_string());
        }
    }
    let lock_state = match client.command_text("oem lock-state info") {
        Ok(response) if response.is_okay() => response,
        _ => match client.command_text("oem backdoor info") {
            Ok(response) => response,
            Err(_) => return info,
        },
    };
    info.lock_state_text = lock_state.full_text();
    info.fblock_unlocked = fblock_unlocked_from_text(&info.lock_state_text);
    if let Ok(key) = read_factory_key(client) {
        info.factory_key = key;
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_unlock_code_accepts_16_alnum_upper() {
        assert!(validate_unlock_code("A1B2C3D4E5F6G7H8").is_ok());
        assert!(validate_unlock_code("0123456789ABCDEF").is_ok());
    }

    #[test]
    fn validate_unlock_code_rejects_bad() {
        assert!(validate_unlock_code("short").is_err());
        assert!(validate_unlock_code("A1B2C3D4E5F6G7H8X").is_err());
        assert!(validate_unlock_code("a1b2c3d4e5f6g7h8").is_err());
        assert!(validate_unlock_code("A1B2-C3D4E5F6G7H8").is_err());
    }

    #[test]
    fn find_factory_key_scans_runs() {
        assert_eq!(
            find_factory_key("WVLOCK: A1B2C3D4E5F6G7H8"),
            Some("A1B2C3D4E5F6G7H8".to_string())
        );
        assert_eq!(find_factory_key("nothing here"), None);
        assert_eq!(find_factory_key("short ABC123"), None);
    }

    #[test]
    fn fblock_unlocked_from_text_patterns() {
        assert!(fblock_unlocked_from_text("FB: UNLOCKED"));
        assert!(fblock_unlocked_from_text("FBLOCK UNLOCKED"));
        assert!(fblock_unlocked_from_text("state FB 1: UNLOCKED"));
        assert!(!fblock_unlocked_from_text("FB: LOCKED"));
        assert!(!fblock_unlocked_from_text("FBLOCKED"));
        assert!(!fblock_unlocked_from_text(""));
    }

    #[test]
    fn unlock_code_sha256_is_32_bytes() {
        let hash = unlock_code_sha256("A1B2C3D4E5F6G7H8");
        assert_eq!(hash.len(), 32);
        // Determinista y distinto para otro código.
        assert_eq!(hash, unlock_code_sha256("A1B2C3D4E5F6G7H8"));
        assert_ne!(hash, unlock_code_sha256("0123456789ABCDEF"));
    }
}
