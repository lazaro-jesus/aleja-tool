// failure_report.rs — Informe estructurado de un trabajo
// fallido (punto #3 de la revisión externa): cuando la
// cadena MTK falla, queda guardado en qué paso exacto
// falló, con VID/PID, SoC y hora, sin que nadie tenga que
// adivinarlo por las líneas sueltas del log.
//
// Un solo bloque por fallo, en el log de sesión (el logger
// global de file_log, sin archivos nuevos ni dependencias
// nuevas): una línea con prefijo FALLO, hora UTC, paso y
// los datos que se conocen en ese punto. Lo que no se sabe
// se omite, no se inventa: por serie (COM) no hay VID/PID
// y antes del chip_info no hay SoC.
//
//   FALLO [2026-12-07 03:24:00 UTC] paso=send_da vid=0x0e8d pid=0x0003 soc=MT6765 error=status 0x1d0d
//
// El error se aplana a una línea (un error con saltos de
// línea no rompería el fichero, pero el bloque dejaría de
// ser una sola línea que se pueda buscar con grep). Los
// identificadores sensibles no van aquí: el paso y el
// error son de protocolo (códigos y estados), y la
// redacción del log persistente
// (file_log::redact_sensitive_log) se aplica igual al
// escribir la línea.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::file_log::{format_display_timestamp, write_global_line};

/// Un fallo de un trabajo, con los datos que se conocen en
/// el punto del fallo. `step` es el paso exacto de la
/// cadena ("handshake", "send_da", "jump_da", "boot_to_da2",
/// "DaSession::start"); `vid`/`pid` son el USB del equipo
/// (None por serie, donde no hay VID/PID); `soc` es el
/// nombre del chip de la tabla (p. ej. "MT6765") o
/// "hw_code 0x...." si el chip no está en ella (None antes
/// de leer el hw_code).
pub struct FailureReport {
    pub step: &'static str,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub soc: Option<String>,
    pub error: String,
}

/// Formatea el bloque de un fallo para una hora dada
/// (epoch UTC): la hora va como parámetro para que los
/// tests sean deterministas; record_failure pasa la hora
/// actual.
pub fn format_failure_report(report: &FailureReport, epoch_secs: u64) -> String {
    let mut block = format!(
        "FALLO [{} UTC] paso={}",
        format_display_timestamp(epoch_secs),
        report.step
    );
    if let Some(vid) = report.vid {
        block.push_str(&format!(" vid=0x{vid:04x}"));
    }
    if let Some(pid) = report.pid {
        block.push_str(&format!(" pid=0x{pid:04x}"));
    }
    if let Some(soc) = &report.soc {
        block.push_str(&format!(" soc={soc}"));
    }
    // Una sola línea: los saltos de línea del error se
    // aplanan a espacios.
    let error = report.error.replace(['\n', '\r'], " ");
    block.push_str(&format!(" error={error}"));
    block
}

/// Registra el fallo en el log de sesión (logger global):
/// no-op si el log no se inicializó o está desactivado.
/// Nunca panics: que el fallo no se pueda escribir no debe
/// tumbar el trabajo que ya falló.
pub fn record_failure(report: &FailureReport) {
    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    write_global_line(&format_failure_report(report, epoch_secs));
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2023-11-14 22:13:20 UTC (verificado en file_log).
    const EPOCH: u64 = 1_700_000_000;

    fn full_report() -> FailureReport {
        FailureReport {
            step: "send_da",
            vid: Some(0x0e8d),
            pid: Some(0x0003),
            soc: Some("MT6765".to_string()),
            error: "status 0x1d0d".to_string(),
        }
    }

    #[test]
    fn full_report_contains_step_time_ids_soc_and_error() {
        let block = format_failure_report(&full_report(), EPOCH);
        assert_eq!(
            block,
            "FALLO [2023-11-14 22:13:20 UTC] paso=send_da vid=0x0e8d pid=0x0003 soc=MT6765 error=status 0x1d0d"
        );
    }

    #[test]
    fn missing_data_is_omitted_not_invented() {
        let block = format_failure_report(
            &FailureReport {
                step: "handshake",
                vid: None,
                pid: None,
                soc: None,
                error: "timeout".to_string(),
            },
            EPOCH,
        );
        assert_eq!(
            block,
            "FALLO [2023-11-14 22:13:20 UTC] paso=handshake error=timeout"
        );
        assert!(!block.contains("vid="));
        assert!(!block.contains("pid="));
        assert!(!block.contains("soc="));
    }

    #[test]
    fn partial_data_keeps_only_what_is_known() {
        // Solo el VID (por serie no hay PID que poner, y el
        // SoC aún no se leyó): el bloque lleva vid y error,
        // sin pid ni soc.
        let block = format_failure_report(
            &FailureReport {
                step: "jump_da",
                vid: Some(0x0e8d),
                pid: None,
                soc: None,
                error: "no answer".to_string(),
            },
            EPOCH,
        );
        assert_eq!(
            block,
            "FALLO [2023-11-14 22:13:20 UTC] paso=jump_da vid=0x0e8d error=no answer"
        );
    }

    #[test]
    fn error_newlines_are_flattened_to_one_line() {
        let block = format_failure_report(
            &FailureReport {
                step: "boot_to_da2",
                vid: None,
                pid: None,
                soc: Some("MT6765".to_string()),
                error: "first line\nsecond line\rthird".to_string(),
            },
            EPOCH,
        );
        assert!(!block.contains('\n'));
        assert!(!block.contains('\r'));
        assert!(block.contains("error=first line second line third"));
    }

    #[test]
    fn record_failure_never_panics_without_a_log() {
        // El log global no se inicializa en los tests: el
        // registro es no-op en el fichero y no debe tumbar
        // nada (solo cae en la cola en memoria).
        record_failure(&full_report());
    }
}
