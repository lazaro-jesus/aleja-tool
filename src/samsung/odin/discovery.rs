// Descubrimiento de equipos Samsung en Download Mode.
//
// Antes, estas 3 funciones vivían en `OdinSession`
// (odin/mod.rs): no usan la sesión para nada (trabajan sobre
// el listado USB en vivo), así que ahora son funciones libres.
// Cero cambio de comportamiento: mismo sondeo, mismos
// intervalos, mismos criterios de selección.

use std::thread;
use std::time::{Duration, Instant};

use crate::core::usb_monitor::{list_devices, DeviceMode, UsbDevice};

/// Intervalo de sondeo de la reaparición en Download Mode.
const ODIN_REAPPEAR_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// El primer equipo en Download Mode de la lista dada, o
/// None si no hay ninguno. Función pura para poder probar
/// la selección sin USB; la espera la usa con listas
/// frescas en cada sondeo.
pub fn find_download_device(devices: &[UsbDevice]) -> Option<UsbDevice> {
    devices
        .iter()
        .find(|device| device.mode == DeviceMode::DownloadMode)
        .cloned()
}

/// Espera a que un equipo en Download Mode aparezca (o
/// reaparezca tras un reinicio a Download), sondeando cada
/// 500 ms hasta `timeout`. El equipo re-enumera con otro
/// DeviceId, así que se devuelve el UsbDevice fresco y el
/// que llama reabre la sesión con su id. Devuelve None si
/// se agota el timeout o el usuario pulsa Stop (el botón
/// Stop de la GUI pone el token de cancelación): en ese
/// caso el que llama no borra nada y lo dice claro.
pub fn wait_for_download_device(timeout: Duration) -> Option<UsbDevice> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(device) = find_download_device(&list_devices()) {
            return Some(device);
        }
        if Instant::now() >= deadline || crate::core::cancel::cancel_requested() {
            return None;
        }
        thread::sleep(ODIN_REAPPEAR_POLL_INTERVAL);
    }
}

/// Espera a que NO quede ningún equipo en Download Mode (p. ej.
/// tras pedir el reinicio al sistema: el teléfono abandona el
/// modo Download y desaparece de la lista USB). Sondea cada
/// 500 ms hasta `timeout`. Devuelve true si la lista quedó sin
/// equipos en Download Mode, false si se agotó el plazo o el
/// usuario pulsó Stop. OJO: mira la lista completa, no un equipo
/// concreto: si hay OTRO teléfono en Download Mode conectado,
/// nunca se cumple y se agota el plazo (falso negativo inofensivo:
/// el llamador solo avisa, no falla el flasheo).
pub fn wait_for_download_device_gone(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if find_download_device(&list_devices()).is_none() {
            return true;
        }
        if Instant::now() >= deadline || crate::core::cancel::cancel_requested() {
            return false;
        }
        thread::sleep(ODIN_REAPPEAR_POLL_INTERVAL);
    }
}

/// Equipos en Download Mode conectados ahora mismo. Sin
/// llamadores hoy (la consola y la GUI seleccionan por id):
/// se conserva como listado directo del protocolo.
#[allow(dead_code)]
pub fn find_devices() -> Vec<UsbDevice> {
    list_devices()
        .into_iter()
        .filter(|d| d.mode == DeviceMode::DownloadMode)
        .collect()
}
