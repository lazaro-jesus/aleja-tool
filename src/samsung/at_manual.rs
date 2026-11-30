//! Formulario manual de comandos AT (panel MTP de la GUI y
//! consola): mandar cualquier comando AT por el puerto módem
//! Samsung y ver la respuesta cruda del módem.
//!
//! Reutiliza el transporte AT existente (`FrpAtSession`): la
//! misma apertura que la lectura de información por módem
//! (`FrpAtSession::open` si no hay puerto elegido,
//! `open_named` si lo hay) y el mismo envío (`send`, con el
//! timeout de puerto de 12 s de `FRP_PORT_TIMEOUT`). No hay
//! transporte nuevo: el formulario solo pone un comando
//! arbitrario donde antes iban comandos fijos (info,
//! `AT+SUDDLMOD=0,0`, flujo FRP).
//!
//! El comando se manda tal como lo escribe el técnico, con
//! una sola normalización: `FrpAtSession::send` escribe el
//! comando tal cual + CRLF y el módem exige el prefijo `AT`,
//! así que si falta se añade (ver `normalize_command`). La
//! respuesta se muestra en crudo, sin interpretar: un OK no
//! confirma nada más allá de lo que el propio módem contestó.

use crate::core::bulk_channel::ChannelError;
use crate::samsung::frp::{AtResult, AtStatus, FrpAtSession};

/// Un intercambio del formulario manual: el comando tal como
/// se envió por el cable y la respuesta cruda del módem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtManualEntry {
    pub command: String,
    pub reply: String,
}

/// Normaliza el texto del formulario al comando que se envía:
///
/// - Recorta espacios en blanco; vacío (o solo espacios) =
///   `None` (nada que mandar).
/// - Si ya empieza por `AT` (sin distinguir mayúsculas), se
///   manda tal cual, sin tocar el resto: el técnico manda lo
///   que escribe.
/// - Si no, se le antepone `AT`: `send` escribe el comando
///   tal cual + CRLF y el módem no acepta un comando sin el
///   prefijo (`CGMM` solo no es un comando AT válido).
pub fn normalize_command(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    // `get(..2)`: None si el texto es más corto o si el
    // corte cae dentro de un carácter multibyte (nunca se
    // indexa a ciegas: un `trimmed[..2]` entraría en pánico
    // con una entrada como "€...").
    if trimmed
        .get(..2)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("AT"))
    {
        Some(trimmed.to_string())
    } else {
        Some(format!("AT{trimmed}"))
    }
}

/// Manda un comando manual por el puerto módem y devuelve el
/// puerto abierto más el resultado. `port`: `Some(nombre)`
/// abre ese puerto por nombre, `None` toma el único módem
/// Samsung (misma regla que la lectura de info por módem:
/// varios candidatos es un error, nunca se toma el primero a
/// ciegas). El `raw_command` es el texto del formulario: se
/// normaliza aquí (ver `normalize_command`); vacío es un
/// error antes de tocar ningún puerto. La respuesta cruda va
/// en el `AtResult` sin interpretar; el llamador la muestra
/// tal cual. El envío bloquea hasta la respuesta o el timeout
/// de puerto (12 s): el Stop de la GUI no puede interrumpir
/// un envío en curso, solo evita que empiece otro.
pub fn send_manual_at(
    port: Option<&str>,
    raw_command: &str,
) -> Result<(String, AtResult), ChannelError> {
    let Some(command) = normalize_command(raw_command) else {
        return Err(ChannelError::Protocol(
            "no AT command given: write a command first".to_string(),
        ));
    };
    let mut session = match port {
        Some(name) => FrpAtSession::open_named(name),
        None => FrpAtSession::open(),
    }?;
    let port_name = session.port_name().to_string();
    let result = session.send(&command)?;
    Ok((port_name, result))
}

/// Muestra el resultado para el registro: una línea con el
/// comando y su estado reconocido (OK / FAIL / UNCONFIRMED),
/// y debajo la respuesta cruda tal cual, sin recortar. Una
/// respuesta vacía se marca explícita: el módem no contestó
/// nada (ni OK ni ERROR) en el plazo del puerto.
pub fn format_manual_outcome(result: &AtResult) -> String {
    let status = match result.status {
        AtStatus::Success => "OK",
        AtStatus::Failure => "FAIL",
        AtStatus::Indeterminate => "UNCONFIRMED",
    };
    let raw = if result.reply.trim().is_empty() {
        "(no reply bytes)".to_string()
    } else {
        result.reply.trim_end().to_string()
    };
    format!("{} -> {status}\nraw reply:\n{raw}", result.command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(command: &str, reply: &str, status: AtStatus) -> AtResult {
        AtResult {
            command: command.to_string(),
            reply: reply.to_string(),
            status,
        }
    }

    #[test]
    fn normalize_keeps_command_with_at_prefix() {
        assert_eq!(
            normalize_command("AT+CGMM"),
            Some("AT+CGMM".to_string())
        );
        // Minúsculas también valen: el prefijo está, no se toca.
        assert_eq!(
            normalize_command("at+cgmm"),
            Some("at+cgmm".to_string())
        );
        // Espacios alrededor se recortan, el resto intacto.
        assert_eq!(
            normalize_command("  AT+CGMM  "),
            Some("AT+CGMM".to_string())
        );
    }

    #[test]
    fn normalize_adds_at_prefix_when_missing() {
        assert_eq!(normalize_command("CGMM"), Some("ATCGMM".to_string()));
        assert_eq!(normalize_command("+CGMM"), Some("AT+CGMM".to_string()));
        assert_eq!(
            normalize_command("  +CGSN  "),
            Some("AT+CGSN".to_string())
        );
    }

    #[test]
    fn normalize_rejects_empty_input() {
        assert_eq!(normalize_command(""), None);
        assert_eq!(normalize_command("   "), None);
        assert_eq!(normalize_command("\t\n"), None);
    }

    #[test]
    fn normalize_does_not_panic_on_multibyte_input() {
        // "€" son 3 bytes: un [..2] a ciegas entraría en pánico.
        assert_eq!(normalize_command("€"), Some("AT€".to_string()));
        assert_eq!(normalize_command("éCGMM"), Some("ATéCGMM".to_string()));
    }

    #[test]
    fn normalize_accepts_bare_at() {
        assert_eq!(normalize_command("AT"), Some("AT".to_string()));
    }

    #[test]
    fn format_ok_reply_shows_status_and_raw_reply() {
        let text = format_manual_outcome(&result(
            "AT+CGMM",
            "AT+CGMM\r\nSM-A156U\r\n\r\nOK\r\n",
            AtStatus::Success,
        ));
        assert!(text.contains("AT+CGMM -> OK"));
        assert!(text.contains("SM-A156U"));
        assert!(text.contains("raw reply:"));
    }

    #[test]
    fn format_error_reply_shows_fail_and_raw_reply() {
        let text = format_manual_outcome(&result(
            "AT+CGMM",
            "AT+CGMM\r\nERROR\r\n",
            AtStatus::Failure,
        ));
        assert!(text.contains("AT+CGMM -> FAIL"));
        assert!(text.contains("ERROR"));
    }

    #[test]
    fn format_empty_reply_marks_no_bytes() {
        let text = format_manual_outcome(&result("AT+CGMM", "", AtStatus::Indeterminate));
        assert!(text.contains("AT+CGMM -> UNCONFIRMED"));
        assert!(text.contains("(no reply bytes)"));
    }
}
