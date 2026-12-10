#![allow(dead_code)]
// Fases 0-1: superficie pública sin cablear todavía a la
// GUI/consola (fase 4); los tests de cada módulo la ejercitan.
// xiaomi/miassistant/types.rs — Tipos del modo Mi Assistant.
//
// Protocolo, endpoint y claves: MiForge / MiAssistantTool
// (Apache 2.0, https://github.com/MiForge/MiAssistantTool).
// Implementación propia en Rust, escrita desde cero a partir
// del protocolo; no se copió código ni comentarios de Python.
//
// Solo lectura + servidor en las fases 0-1: DeviceInfo (los
// 11 campos de `get_info` + las propiedades del banner),
// RomCandidate (una ROM aprobada por el servidor) y
// FlashProgress (mínimo ahora; el sideload de la fase 2 lo
// alimenta con 1/2 Transferring y 2/2 Installing).
//
// Wipe EFS va en la última fase (confirmado por Lachi 2026-12-09):
// borra el IMEI y rompe la red de forma permanente (ver el plan §7);
// no se implementa antes de que el resto esté probado.

use std::collections::HashMap;
use std::fmt;

use crate::core::bulk_channel::ChannelError;

/// Error propio de Mi Assistant. Mensajes en inglés; el
/// detalle del error original se conserva como texto.
#[derive(Debug)]
pub enum MiAssistantError {
    /// Error del canal USB (apertura, transferencia, protocolo).
    Channel(ChannelError),
    /// Error HTTP al contactar update.miui.com.
    Http(String),
    /// La respuesta del servidor no es JSON válido.
    Json(serde_json::Error),
    /// Base64 inválido (cuerpo `q=`, respuesta, token Validate).
    Base64(base64::DecodeError),
    /// Error criptográfico: AES, RSA, padding PKCS#1 inválido.
    Crypto(String),
    /// El equipo no respondió como se esperaba (banner que no
    /// es `sideload::`, canal cerrado antes de la respuesta...).
    Protocol(String),
    /// El servidor de Xiaomi no aprobó el ROM o no devolvió
    /// lo esperado (no es un fallo USB: hay que decirlo así).
    Server(String),
    /// Error de E/S local (leer el ZIP, hashearlo...).
    Io(std::io::Error),
    /// La validación del ROM falló: el servidor no lo aprobó
    /// para este equipo o el SHA1 local no coincide con el
    /// aprobado. No es un fallo USB y no se flashea nada.
    Validation(String),
    /// El teléfono abortó la instalación (`Installation_aborted`
    /// o cualquier mensaje final que no sea de éxito). Es un
    /// aborto EN EL TELÉFONO, no un fallo de transporte: el
    /// motivo está en `/cache/recovery/log` (Pull File, fase 3).
    Aborted(String),
    /// El usuario canceló el flash. Cancelar en la pasada 2
    /// puede dejar el teléfono a medias: el mensaje lo dice.
    Cancelled(String),
}

impl fmt::Display for MiAssistantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MiAssistantError::Channel(error) => write!(f, "{error}"),
            MiAssistantError::Http(message) => write!(f, "HTTP error: {message}"),
            MiAssistantError::Json(error) => write!(f, "invalid JSON from server: {error}"),
            MiAssistantError::Base64(error) => write!(f, "invalid base64: {error}"),
            MiAssistantError::Crypto(message) => write!(f, "crypto error: {message}"),
            MiAssistantError::Protocol(message) => write!(f, "protocol error: {message}"),
            MiAssistantError::Server(message) => write!(f, "server error: {message}"),
            MiAssistantError::Io(error) => write!(f, "I/O error: {error}"),
            MiAssistantError::Validation(message) => write!(f, "validation error: {message}"),
            MiAssistantError::Aborted(message) => {
                write!(f, "installation aborted by the phone: {message}")
            }
            MiAssistantError::Cancelled(message) => write!(f, "cancelled: {message}"),
        }
    }
}

impl std::error::Error for MiAssistantError {}

impl From<ChannelError> for MiAssistantError {
    fn from(error: ChannelError) -> Self {
        MiAssistantError::Channel(error)
    }
}

impl From<serde_json::Error> for MiAssistantError {
    fn from(error: serde_json::Error) -> Self {
        MiAssistantError::Json(error)
    }
}

impl From<base64::DecodeError> for MiAssistantError {
    fn from(error: base64::DecodeError) -> Self {
        MiAssistantError::Base64(error)
    }
}

impl From<ureq::Error> for MiAssistantError {
    fn from(error: ureq::Error) -> Self {
        MiAssistantError::Http(error.to_string())
    }
}

impl From<std::io::Error> for MiAssistantError {
    fn from(error: std::io::Error) -> Self {
        MiAssistantError::Io(error)
    }
}

/// Información del equipo en modo Mi Assistant: los 11 campos
/// que devuelve `get_info()` (`get<campo>:`) más las tres
/// propiedades del banner `sideload::` que muestra Read Info.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Serie del equipo (`getsn:`).
    pub sn: String,
    /// Región (`getregion:`).
    pub region: String,
    /// Nombre del dispositivo, p. ej. `tanzanite` (`getdevice:`).
    pub device: String,
    /// Rama de la ROM (`getbranch:`).
    pub branch: String,
    /// Versión instalada, p. ej. `OS2.0.210.0.VOGMIXM`.
    pub version: String,
    /// Zona de ROM, entero como texto (`getromzone:`).
    pub romzone: String,
    /// Idioma (`getlanguage:`).
    pub language: String,
    /// Base Android (`getcodebase:`).
    pub codebase: String,
    /// Operadora (`getcarrier:`).
    pub carrier: String,
    /// Mi Token del equipo (`getmitoken:`).
    pub mitoken: String,
    /// Versión del recovery (`getrecoveryversion:`).
    pub recoveryversion: String,
    /// `ro.product.model` del banner.
    pub model: String,
    /// `ro.product.device` del banner.
    pub product_device: String,
    /// `ro.product.name` del banner.
    pub product_name: String,
}

impl DeviceInfo {
    /// Los 11 campos de `get_info()`, en el orden en que se
    /// piden al equipo.
    pub const FIELDS: [&'static str; 11] = [
        "sn",
        "region",
        "device",
        "branch",
        "version",
        "romzone",
        "language",
        "codebase",
        "carrier",
        "mitoken",
        "recoveryversion",
    ];

    /// Construye el DeviceInfo desde el mapa campo → valor y
    /// las propiedades del banner. Los campos que falten
    /// quedan vacíos (nunca se inventa un valor).
    pub fn from_fields(fields: &HashMap<String, String>, banner: &HashMap<String, String>) -> Self {
        let get = |key: &str| fields.get(key).cloned().unwrap_or_default();
        let prop = |key: &str| banner.get(key).cloned().unwrap_or_default();
        Self {
            sn: get("sn"),
            region: get("region"),
            device: get("device"),
            branch: get("branch"),
            version: get("version"),
            romzone: get("romzone"),
            language: get("language"),
            codebase: get("codebase"),
            carrier: get("carrier"),
            mitoken: get("mitoken"),
            recoveryversion: get("recoveryversion"),
            model: prop("ro.product.model"),
            product_device: prop("ro.product.device"),
            product_name: prop("ro.product.name"),
        }
    }

    /// Líneas de Read Info, en el mismo orden que las muestra
    /// miasst (banner primero, luego los 11 campos).
    pub fn summary_lines(&self) -> Vec<String> {
        vec![
            format!("ro.product.model: {}", or_unknown(&self.model)),
            format!("ro.product.device: {}", or_unknown(&self.product_device)),
            format!("ro.product.name: {}", or_unknown(&self.product_name)),
            String::new(),
            format!("Device: {}", self.device),
            format!("Version: {}", self.version),
            format!("Serial Number: {}", self.sn),
            format!("Codebase: {}", self.codebase),
            format!("Branch: {}", self.branch),
            format!("Language: {}", self.language),
            format!("Region: {}", self.region),
            format!("ROM Zone: {}", self.romzone),
            String::new(),
            format!("Mi Token: {}", self.mitoken),
            format!("Carrier: {}", self.carrier),
            format!("Recovery Version: {}", self.recoveryversion),
        ]
    }
}

fn or_unknown(value: &str) -> &str {
    if value.is_empty() {
        "unknown"
    } else {
        value
    }
}

/// Una ROM aprobada por el servidor de Xiaomi para este
/// equipo: la que muestra "ROMs That Can Be Flashed".
/// ALEJA no descarga ROMs: el enlace es para bajarla a mano.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomCandidate {
    /// MD5 del ZIP aprobado.
    pub md5: String,
    /// Versión de la ROM, p. ej. `OS2.0.210.0.VOGMIXM`.
    pub version: String,
    /// Nombre del fichero ZIP.
    pub filename: String,
    /// Enlace de descarga (`https://bigota.d.miui.com/...`).
    pub download_url: String,
    /// Si el `Erase` de este candidato está verificado
    /// contra el token RSA descifrado. El `Erase` de la
    /// respuesta del servidor viene SIN autenticar, así que
    /// `check_roms` lo deja en `false`: el listado lo muestra
    /// como indicación sin verificar, y solo el código que
    /// descifra el token Validate puede ponerlo en `true`.
    pub erase_verified: bool,
}

impl RomCandidate {
    /// Enlace bigota para una versión y un nombre de fichero.
    pub fn download_url(version: &str, filename: &str) -> String {
        format!("https://bigota.d.miui.com/{version}/{filename}")
    }
}

/// Progreso del flash (fase 2, sideload en dos pasadas).
/// La GUI lo cablea a JobOutput (fase 4); en consola se
/// imprime. La fase 2 se capa en 99% hasta el mensaje final.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlashProgress {
    /// 1 = Transferring, 2 = Installing.
    pub phase: u8,
    /// Porcentaje 0-100 (la fase 2 se capa en 99 hasta el final).
    pub percent: u8,
    /// Bytes únicos ya transferidos (pasada 1) o el tamaño
    /// total una vez transferido todo (pasada 2).
    pub bytes_transferred: u64,
    /// Tamaño total del ZIP en bytes.
    pub total_bytes: u64,
    /// Texto de estado corto, p. ej. `Transferring in
    /// progress ... 45/100%`.
    pub message: String,
    /// Mensaje final del teléfono (p. ej. `Installation_aborted`).
    pub final_message: String,
}

impl Default for FlashProgress {
    fn default() -> Self {
        Self {
            phase: 1,
            percent: 0,
            bytes_transferred: 0,
            total_bytes: 0,
            message: String::new(),
            final_message: String::new(),
        }
    }
}

impl FlashProgress {
    /// Etiqueta de la fase, como la imprime miasst.
    pub fn phase_label(&self) -> &'static str {
        if self.phase == 2 {
            "Installing"
        } else {
            "Transferring"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_info_from_fields_fills_banner_props() {
        let mut fields = HashMap::new();
        fields.insert("device".to_string(), "tanzanite".to_string());
        fields.insert("version".to_string(), "OS2.0.210.0.VOGMIXM".to_string());
        fields.insert("sn".to_string(), "ABC123".to_string());
        let mut banner = HashMap::new();
        banner.insert("ro.product.model".to_string(), "Redmi Note 14".to_string());
        banner.insert("ro.product.device".to_string(), "tanzanite".to_string());
        banner.insert(
            "ro.product.name".to_string(),
            "tanzanite_global".to_string(),
        );
        let info = DeviceInfo::from_fields(&fields, &banner);
        assert_eq!(info.device, "tanzanite");
        assert_eq!(info.version, "OS2.0.210.0.VOGMIXM");
        assert_eq!(info.sn, "ABC123");
        assert_eq!(info.model, "Redmi Note 14");
        assert_eq!(info.product_device, "tanzanite");
        assert_eq!(info.product_name, "tanzanite_global");
        // Los campos que no vinieron quedan vacíos, no inventados.
        assert_eq!(info.branch, "");
        assert_eq!(info.mitoken, "");
    }

    #[test]
    fn summary_lines_match_miasst_order() {
        let info = DeviceInfo {
            device: "tanzanite".to_string(),
            version: "OS2.0.210.0.VOGMIXM".to_string(),
            sn: "ABC123".to_string(),
            ..Default::default()
        };
        let lines = info.summary_lines();
        assert_eq!(lines[0], "ro.product.model: unknown");
        assert_eq!(lines[4], "Device: tanzanite");
        assert_eq!(lines[5], "Version: OS2.0.210.0.VOGMIXM");
        assert_eq!(lines[6], "Serial Number: ABC123");
    }

    #[test]
    fn rom_candidate_download_url_is_bigota() {
        assert_eq!(
            RomCandidate::download_url("OS2.0.210.0.VOGMIXM", "miui_TANZANITEGlobal_OS2.0.210.0.VOGMIXM_abc.zip"),
            "https://bigota.d.miui.com/OS2.0.210.0.VOGMIXM/miui_TANZANITEGlobal_OS2.0.210.0.VOGMIXM_abc.zip"
        );
    }

    #[test]
    fn flash_progress_defaults_to_phase_one() {
        let progress = FlashProgress::default();
        assert_eq!(progress.phase, 1);
        assert_eq!(progress.percent, 0);
        assert_eq!(progress.bytes_transferred, 0);
        assert_eq!(progress.total_bytes, 0);
        assert_eq!(progress.phase_label(), "Transferring");
        assert_eq!(
            FlashProgress {
                phase: 2,
                ..Default::default()
            }
            .phase_label(),
            "Installing"
        );
    }

    #[test]
    fn new_error_variants_carry_clear_messages() {
        let error = MiAssistantError::Validation(
            "the server did not approve this ROM for this device".to_string(),
        );
        assert!(error.to_string().contains("did not approve"));
        let error = MiAssistantError::Aborted(
            "Installation_aborted. Check /cache/recovery/log with Pull File (phase 3).".to_string(),
        );
        assert!(error.to_string().contains("Installation_aborted"));
        assert!(error.to_string().contains("/cache/recovery/log"));
        let error =
            MiAssistantError::Cancelled("flash cancelled by user during transfer".to_string());
        assert!(error.to_string().contains("cancelled"));
        let error = MiAssistantError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no such file",
        ));
        assert!(error.to_string().contains("I/O error"));
    }

    #[test]
    fn error_display_is_english() {
        let error = MiAssistantError::Server("the server did not approve this ROM".to_string());
        assert_eq!(
            error.to_string(),
            "server error: the server did not approve this ROM"
        );
        let error =
            MiAssistantError::Protocol("device did not send a valid sideload banner".to_string());
        assert!(error.to_string().contains("protocol error"));
    }
}
