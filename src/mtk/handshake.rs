// mtk/handshake.rs — Plazo máximo y Stop para el handshake BROM.
//
// Por qué existe: el handshake se colgaba sin fallar nunca en el
// Redmi 12C (log 2026-11-30, COM283) y el Stop no lo paraba: el
// bucle de BromProto no miraba el flag de cancelación ni tenía
// plazo total, y una sola operación de I/O serie podía bloquearse
// mucho más que un intento (ver SerialChannel::write_timeout).
// Este módulo guarda lo que el handshake comparte por USB y por
// serie: el plazo total, los chequeos de cancelación/plazo y los
// errores con puerto y pista de qué revisar. La lógica del
// handshake sigue en BromProto (mtk/mod.rs); aquí solo van las
// piezas que los dos transportes comparten, para no duplicarlas
// en BromSession y BromSerialSession.

use std::time::{Duration, Instant};

use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;

/// Plazo máximo total del handshake BROM por USB, desde el primer
/// byte hasta el último intento. Un equipo en silencio agota los
/// 30 intentos en ~60 s (4 bytes x 500 ms por intento, sin pausa
/// entre intentos); 90 s deja margen y corta cualquier I/O
/// patológica que alargue los intentos más allá de lo natural.
/// El serie tiene su propio plazo (SERIAL_HANDSHAKE_TOTAL_TIMEOUT
/// en brom_serial.rs): sus números son distintos (20 ms por byte,
/// 100 intentos, 100 ms entre intentos).
pub const HANDSHAKE_TOTAL_TIMEOUT: Duration = Duration::from_secs(90);

/// Qué revisar cuando el teléfono no contesta al handshake BROM.
/// Va en todos los errores de no-respuesta, para que el log diga
/// qué hacer en vez de solo que falló.
pub const HANDSHAKE_NO_ANSWER_HINT: &str =
    "check the phone is in BROM/Preloader mode (not META mode), the VCOM driver and the cable";

/// El usuario pulsó Stop: el handshake se aborta con el error de
/// cancelación de siempre ("cancelled by user"), no con un error
/// de protocolo. Quien llama cierra el puerto al soltar la
/// sesión (RAII de serialport / nusb).
pub(crate) fn check_handshake_not_cancelled() -> Result<(), ChannelError> {
    if cancel_requested() {
        return Err(ChannelError::Cancelled);
    }
    Ok(())
}

/// El plazo total se agotó: el handshake se aborta con un error
/// que dice el puerto, el plazo y qué revisar. Se mira entre
/// intentos y entre bytes (ver BromProto::handshake_with_attempts
/// y handshake_once): entre dos chequeos solo cabe una operación
/// de I/O, y cada una lleva su propio timeout (byte_timeout), así
/// que el plazo se cumple salvo que una sola llamada al sistema
/// se bloquee más allá de su timeout (fallo del driver; ver el
/// informe del lote 2026-11-30).
pub(crate) fn check_handshake_deadline(
    started: Instant,
    overall_timeout: Duration,
    port_label: &str,
) -> Result<(), ChannelError> {
    if started.elapsed() >= overall_timeout {
        return Err(handshake_timeout_error(port_label, overall_timeout));
    }
    Ok(())
}

/// Error de intentos agotados: qué puerto, que el teléfono no
/// contestó al handshake BROM, y qué revisar. Conserva la pista
/// vieja ("no inverted echo: wrong mode, or the device is already
/// in DA mode").
pub(crate) fn handshake_no_answer_error(port_label: &str, attempts: u32) -> ChannelError {
    ChannelError::Auth(format!(
        "BROM handshake failed after {attempts} attempts on {port_label}: the phone did not answer the BROM handshake (no inverted echo: wrong mode, or the device is already in DA mode); {HANDSHAKE_NO_ANSWER_HINT}"
    ))
}

/// Error de plazo total agotado: qué puerto, cuánto se esperó, y
/// qué revisar. Distinto del de intentos agotados: aquí el
/// handshake no llegó a agotar sus intentos porque una o varias
/// operaciones de I/O tardaron más de lo natural.
pub(crate) fn handshake_timeout_error(port_label: &str, overall_timeout: Duration) -> ChannelError {
    ChannelError::Auth(format!(
        "BROM handshake timed out after {overall_timeout:?} on {port_label}: the phone did not answer the BROM handshake; {HANDSHAKE_NO_ANSWER_HINT}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_error_names_port_deadline_and_hint() {
        let error =
            handshake_timeout_error("COM283 (serial, 115200 baud 8N1)", Duration::from_secs(30));
        let text = error.to_string();
        assert!(text.contains("timed out"), "{text}");
        assert!(text.contains("30s"), "{text}");
        assert!(text.contains("COM283"), "{text}");
        assert!(text.contains("did not answer"), "{text}");
        assert!(text.contains("BROM/Preloader mode"), "{text}");
        assert!(text.contains("META mode"), "{text}");
    }

    #[test]
    fn no_answer_error_names_port_attempts_and_hint() {
        let error = handshake_no_answer_error("MediaTek Brom [0e8d:0003]", 100);
        let text = error.to_string();
        assert!(text.contains("100 attempts"), "{text}");
        assert!(text.contains("0e8d:0003"), "{text}");
        assert!(text.contains("did not answer"), "{text}");
        assert!(text.contains("no inverted echo"), "{text}");
        assert!(text.contains("BROM/Preloader mode"), "{text}");
        assert!(text.contains("cable"), "{text}");
    }

    #[test]
    fn deadline_check_fails_only_after_the_timeout() {
        // Recién empezado, con plazo largo: pasa. Con plazo 0:
        // ya está agotado, sin esperar.
        let started = Instant::now();
        assert!(check_handshake_deadline(started, Duration::from_secs(90), "COM283").is_ok());
        assert!(check_handshake_deadline(started, Duration::from_secs(0), "COM283").is_err());
    }
}
