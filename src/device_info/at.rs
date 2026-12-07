use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::DeviceMode;
use crate::samsung::frp::{AtStatus, FrpAtSession};
use crate::core::device::{finish, note_error};
use super::DeviceInfo;

/// Valor de una respuesta AT: quita el eco, los terminadores,
/// errores y avisos asíncronos. Si la línea trae prefijo "+CMD: ",
/// quita el prefijo. Devuelve la primera línea de datos.
pub(crate) fn at_value(reply: &str, command: &str) -> Option<String> {
    for line in reply.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.eq_ignore_ascii_case("OK")
            || line.eq_ignore_ascii_case("ERROR")
            || line.eq_ignore_ascii_case(command)
            || is_at_error_or_notification(line)
        {
            continue;
        }
        if line.starts_with('+') {
            // El módem puede contestar sin espacio tras los dos
            // puntos (+CGSN:3544...): partir por ':' y recortar.
            if let Some((_, value)) = line.split_once(':') {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
                continue;
            }
        }
        return Some(line.to_string());
    }
    None
}

fn is_at_error_or_notification(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    [
        "+CME ERROR",
        "CME ERROR",
        "+CMS ERROR",
        "CMS ERROR",
        "NO CARRIER",
        "NO ANSWER",
        "BUSY",
        "[DR]:",
        "[ATD]:",
        "BOOTING COMPLETED",
        "SETTING TYPE",
        "RIL_SW_VER PROP",
        "+USB READY",
    ]
    .iter()
    .any(|prefix| upper.starts_with(prefix))
}

pub(crate) fn is_valid_imei(value: &str) -> bool {
    // 14-16 dígitos, igual que el Parcel de ADB: algunos
    // módems devuelven el IMEI sin el dígito de control (14).
    (14..=16).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Última línea con contenido de una respuesta AT, sin el eco
/// del comando: es lo que dice el módem (p. ej. "+CME ERROR:
/// 614") y es lo que cabe en un aviso de una línea. None si la
/// respuesta solo trae el eco o está vacía.
pub(crate) fn last_reply_line(reply: &str, command: &str) -> Option<String> {
    reply
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.eq_ignore_ascii_case(command))
        .last()
        .map(str::to_string)
}

/// Manda un comando AT de información: el valor si el módem
/// contestó bien, None con aviso si el comando falló o no trajo
/// valor.
fn at_query(
    session: &mut FrpAtSession,
    first_error: &mut Option<ChannelError>,
    warnings: &mut Vec<String>,
    command: &str,
) -> Option<String> {
    match session.send(command) {
        Ok(result) => {
            if result.status != AtStatus::Success {
                if result.status == AtStatus::Indeterminate && result.reply.trim().is_empty() {
                    // El módem no contestó nada (ni OK ni ERROR):
                    // pasa con AT+CGSN en algunos módems Samsung.
                    warnings.push(format!("{command} failed: no reply from modem"));
                } else if result.status == AtStatus::Indeterminate {
                    let detail = last_reply_line(&result.reply, command)
                        .unwrap_or_else(|| result.reply.trim().to_string());
                    warnings.push(format!(
                        "{command} response was not confirmed: {detail}"
                    ));
                } else {
                    let detail = last_reply_line(&result.reply, command)
                        .unwrap_or_else(|| result.reply.trim().to_string());
                    warnings.push(format!("{command} failed: {detail}"));
                }
                return None;
            }
            match at_value(&result.reply, command) {
                Some(value)
                    if (command == "AT+CGSN" || command == "AT+IMEINUM")
                        && !is_valid_imei(&value) =>
                {
                    warnings.push(format!(
                        "{command} returned an invalid IMEI/IMEISV value; discarded"
                    ));
                    None
                }
                Some(value) => Some(value),
                None => {
                    warnings.push(format!("{command} returned no value"));
                    None
                }
            }
        }
        Err(error) => {
            note_error(first_error, warnings, command, error);
            None
        }
    }
}

/// Información por AT (puerto módem serie): comandos estándar 3GPP
/// AT+CGMI (fabricante), AT+CGMM (modelo), AT+CGMR (revisión del
/// firmware), AT+SWVER (versión de software, documentado en el
/// repo Mobile-Diagnostics-Research de fsinnes) y AT+CGSN (IMEI),
/// más cinco sondas Samsung de solo lectura (todas de fsinnes,
/// verificadas en hardware en un SM-A125U1, 2026-11-23):
/// AT+IMEINUM (IMEI alternativo; solo se usa si AT+CGSN no dio
/// IMEI), AT+DEVCONINFO (se parsea: modelo, serie, IMEI, versiones
/// de software, carrier, bloqueo y HVID; rellena solo los campos
/// que los comandos estándar no dieron), AT+VERSNAME=3,2,3
/// (versión de Android), AT+SVCIFPGM=1,4 (bloqueo de red) y
/// AT+SYSSCOPE=1,0 (estado de root). Cada comando es independiente:
/// si uno falla queda en aviso y se sigue con el siguiente. Solo
/// si los diez fallan por transporte devuelve Err. El AT+CGSN
/// devuelve el IMEI en la mayoría de módems; algunos devuelven el
/// IMEISV (16 dígitos) y se guarda tal cual. AT+SWVER es un intento
/// de solo lectura: si el módem no lo implementa, queda el aviso
/// y se sigue.
/// Versión de Android de `+VERSNAME:3,12`: el último segmento
/// (12) es la versión mayor. Formato verificado en un SM-A125U1.
pub(crate) fn parse_versname(value: &str) -> Option<String> {
    let version = value.rsplit(',').next()?.trim();
    if !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit()) {
        Some(version.to_string())
    } else {
        None
    }
}

/// Bloqueo de red de `+SVCIFPGM:1,4,UNLOCK,OK`: el tercer
/// segmento (UNLOCK / LOCK). Formato verificado en un SM-A125U1.
pub(crate) fn parse_svcifpgm(value: &str) -> Option<String> {
    let status = value.split(',').nth(2)?.trim();
    if status.is_empty() {
        None
    } else {
        Some(status.to_string())
    }
}

/// Estado de root de `+SYSSCOPE:1,NORMAL`: el segundo segmento.
/// Formato verificado en un SM-A125U1.
pub(crate) fn parse_sysscope(value: &str) -> Option<String> {
    let status = value.split(',').nth(1)?.trim();
    if status.is_empty() {
        None
    } else {
        Some(status.to_string())
    }
}

/// True si el extra ya trae "software version" (AT+SWVER) con
/// el mismo valor: el VER de DEVCONINFO no añade nada y no se
/// repite la línea en el informe.
pub(crate) fn has_same_software_version(extra: &[(String, String)], value: &str) -> bool {
    extra
        .iter()
        .any(|(key, existing)| key == "software version" && existing == value)
}

/// Campos de `+DEVCONINFO: MN(...);BASE(...);VER(...);...`:
/// devuelve (etiqueta, valor) en orden de aparición, con las
/// etiquetas que usa `read_at_info` ("model", "serial", "imei"
/// rellenan campos; el resto va a `extra`). Se descartan los
/// valores vacíos, UNKNOWN y null (p. ej. BASE y PN cuando el
/// módem no los da). Formato verificado en un SM-A125U1.
pub(crate) fn parse_devconinfo(value: &str) -> Vec<(&'static str, String)> {
    let mut fields = Vec::new();
    for segment in value.split(';') {
        let Some((key, rest)) = segment.split_once('(') else {
            continue;
        };
        let Some(raw) = rest.strip_suffix(')') else {
            continue;
        };
        let raw = raw.trim();
        if raw.is_empty()
            || raw.eq_ignore_ascii_case("unknown")
            || raw.eq_ignore_ascii_case("null")
        {
            continue;
        }
        let label = match key.trim() {
            "MN" => "model",
            "SN" => "serial",
            "IMEI" => "imei",
            "VER" => "software versions",
            "PRD" => "carrier code",
            "CC" => "country code",
            "LOCK" => "device lock",
            "SDP" => "SDP state",
            "HVID" => "hardware version ids",
            _ => continue,
        };
        fields.push((label, raw.to_string()));
    }
    fields
}

pub fn read_at_info(session: &mut FrpAtSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Serial);
    let mut first_error: Option<ChannelError> = None;
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+CGMI") {
        info.manufacturer = Some(value);
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+CGMM") {
        info.model = Some(value);
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+CGMR") {
        info.extra.push(("firmware revision".to_string(), value));
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+SWVER") {
        info.extra.push(("software version".to_string(), value));
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+CGSN") {
        info.imei = Some(value);
    }
    // IMEI alternativo: solo se pregunta si AT+CGSN no dio
    // IMEI; si no, cada lectura sumaría un aviso falso en los
    // módems que no implementan AT+IMEINUM.
    if info.imei.is_none() {
        if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+IMEINUM")
        {
            info.imei = Some(value);
        }
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+DEVCONINFO",
    ) {
        let fields = parse_devconinfo(&value);
        if fields.is_empty() {
            // Formato inesperado: se guarda tal cual, como antes.
            info.extra.push(("device config info".to_string(), value));
        } else {
            for (label, field) in fields {
                match label {
                    "model" if info.model.is_none() => info.model = Some(field),
                    "serial" if info.serial.is_none() => info.serial = Some(field),
                    "imei" if info.imei.is_none() && is_valid_imei(&field) => {
                        info.imei = Some(field)
                    }
                    "model" | "serial" | "imei" => {}
                    "software versions"
                        if has_same_software_version(&info.extra, &field) => {}
                    _ => info.extra.push((label.to_string(), field)),
                }
            }
        }
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+VERSNAME=3,2,3",
    ) {
        if let Some(version) = parse_versname(&value) {
            info.android_version = Some(version);
        } else {
            info.warnings.push(format!(
                "AT+VERSNAME=3,2,3 returned an unexpected value: {value}"
            ));
        }
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+SVCIFPGM=1,4",
    ) {
        if let Some(status) = parse_svcifpgm(&value) {
            info.extra.push(("network lock".to_string(), status));
        } else {
            info.warnings.push(format!(
                "AT+SVCIFPGM=1,4 returned an unexpected value: {value}"
            ));
        }
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+SYSSCOPE=1,0",
    ) {
        if let Some(status) = parse_sysscope(&value) {
            info.extra.push(("root status".to_string(), status));
        } else {
            info.warnings.push(format!(
                "AT+SYSSCOPE=1,0 returned an unexpected value: {value}"
            ));
        }
    }
    finish(info, first_error)
}
