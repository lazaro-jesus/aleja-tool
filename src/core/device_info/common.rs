use super::DeviceInfo;
use crate::core::bulk_channel::ChannelError;

/// Registra un fallo de lectura: aviso con el error, y guarda el
/// primer error de transporte por si al final no se leyó nada.
pub(crate) fn note_error(
    first_error: &mut Option<ChannelError>,
    warnings: &mut Vec<String>,
    label: &str,
    error: ChannelError,
) {
    warnings.push(format!("{label}: {error}"));
    if first_error.is_none() {
        *first_error = Some(error);
    }
}

/// Añade el fallo de cierre de la sesión Odin como aviso a la
/// info leída (si la hubo): un cierre que falla no debe dejar
/// un resultado aparentemente limpio.
pub(crate) fn warn_on_close_error(mut info: DeviceInfo, close: Result<(), ChannelError>) -> DeviceInfo {
    if let Err(error) = close {
        info.warnings
            .push(format!("Odin end_session: {error}"));
    }
    info
}

/// Cierre común de los lectores: si no se leyó nada y hay un error
/// de transporte guardado, la lectura entera falla con ese error;
/// en cualquier otro caso se devuelve lo leído, con sus avisos.
pub(crate) fn finish(info: DeviceInfo, first_error: Option<ChannelError>) -> Result<DeviceInfo, ChannelError> {
    if info.is_empty() {
        if let Some(error) = first_error {
            return Err(error);
        }
    }
    Ok(info)
}

/// Guarda el valor en el campo si no viene vacío; si no, aviso.
/// Para los campos obligatorios de la estructura.
pub(crate) fn take_field(
    field: &mut Option<String>,
    warnings: &mut Vec<String>,
    label: &str,
    value: Option<&str>,
) {
    match value {
        Some(value) if !value.trim().is_empty() => {
            *field = Some(value.trim().to_string());
        }
        _ => warnings.push(format!("{label} not available")),
    }
}

/// Guarda el valor en `extra` si no viene vacío; si no, nada.
/// Los extras son detalles opcionales, no campos obligatorios.
pub(crate) fn take_extra(extra: &mut Vec<(String, String)>, label: &str, value: Option<&str>) {
    if let Some(value) = value {
        let value = value.trim();
        if !value.is_empty() {
            extra.push((label.to_string(), value.to_string()));
        }
    }
}

/// Guarda el valor en `extra` si no viene vacío; si no, aviso.
/// Para los detalles pedidos (build id, marca, SIM, operadora,
/// flavor, parche, bloqueo, arranque verificado): si faltan se
/// avisa, igual que los campos obligatorios.
pub(crate) fn take_extra_or_warn(
    extra: &mut Vec<(String, String)>,
    warnings: &mut Vec<String>,
    label: &str,
    value: Option<&str>,
) {
    match value {
        Some(value) if !value.trim().is_empty() => {
            extra.push((label.to_string(), value.trim().to_string()));
        }
        _ => warnings.push(format!("{label} not available")),
    }
}
