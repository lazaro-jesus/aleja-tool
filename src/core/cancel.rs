// cancel.rs — token de cancelación compartido para los trabajos
// largos (GUI).
//
// Solo hay un trabajo a la vez (GuiApp::spawn_job lo garantiza),
// así que basta un único flag global: spawn_job lo limpia al
// lanzar, el botón Stop (barra superior) lo pone, y los bucles
// largos lo comprueban (rondas del modo rápido, esperas ADB,
// llamadas a adb.exe, transferencias sync). Parar aborta el
// trabajo limpio y registra "stopped by user": no mata hilos
// (eso dejaría USB/serie a medias), solo pide que el bucle
// salga en su próximo chequeo. En consola no hace falta:
// Ctrl-C mata el proceso.

use std::sync::atomic::{AtomicBool, Ordering};

static CANCEL: AtomicBool = AtomicBool::new(false);

/// Pide la cancelación del trabajo en curso (botón Stop).
pub fn request_cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Limpia el flag al lanzar un trabajo nuevo.
pub fn clear_cancel() {
    CANCEL.store(false, Ordering::SeqCst);
}

/// ¿Pidió el usuario parar el trabajo en curso?
pub fn cancel_requested() -> bool {
    CANCEL.load(Ordering::SeqCst)
}

/// Duerme hasta `duration`, en trozos de 100 ms, saliendo
/// antes si el usuario pulsa Stop. Devuelve true si se paró
/// por cancelación. Para las pausas largas de los flujos
/// (bypass FRP, esperas) sin bloquear el Stop 5 s enteros.
pub fn sleep_or_cancel(duration: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + duration;
    loop {
        if cancel_requested() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_flag_roundtrip() {
        clear_cancel();
        assert!(!cancel_requested());
        request_cancel();
        assert!(cancel_requested());
        clear_cancel();
        assert!(!cancel_requested());
    }
}
