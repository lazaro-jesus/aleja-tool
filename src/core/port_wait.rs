// core/port_wait.rs — Espera a que aparezca un puerto (USB o serie).
//
// Patrón reutilizable para los procedimientos COM (MTK ahora;
// SPD y Qualcomm después): el procedimiento arranca y espera a
// que el puerto aparezca/enumere, en vez de fallar de inmediato
// con "No device selected". El usuario conecta o enciende el
// teléfono en ese modo mientras la herramienta espera.
//
// La espera sondea cada 500 ms hasta el timeout y se cancela con
// el token global (botón Stop en GUI; en consola Ctrl+C mata el
// proceso, así que ahí no hace falta más). No imprime nada:
// quien llama pone sus propios mensajes (en el idioma de su UI)
// antes y después de la espera; el transporte queda desacoplado
// de la UI (el rediseño MTK por procedimientos usará estas mismas
// funciones).

use std::time::{Duration, Instant};

use serialport::SerialPortInfo;

use crate::core::cancel::cancel_requested;
use crate::core::usb_monitor::{list_devices, UsbDevice};

/// Tiempo de espera por defecto para que aparezca un puerto COM:
/// 120 s (conectar o encender el teléfono en ese modo lleva
/// segundos; el Stop de la GUI y Ctrl+C en consola cancelan antes).
pub const DEFAULT_PORT_WAIT_TIMEOUT: Duration = Duration::from_secs(120);

/// Intervalo de sondeo mientras se espera.
pub const PORT_WAIT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Un puerto que apareció mientras se esperaba: un dispositivo
/// USB o un puerto serie (nombre COM, p. ej. "COM23").
pub enum PortAppearance {
    Usb(UsbDevice),
    Serial(String),
}

/// Espera a que aparezca un puerto, sea USB o serie: devuelve lo
/// primero que aparezca (si aparecen los dos en el mismo sondeo,
/// gana el USB). None si se agota el timeout o si se cancela.
/// Con timeout 0 solo mira una vez (sin dormir). Es la única
/// espera pública: los procedimientos COM (MTK ahora, SPD y
/// Qualcomm después) esperan USB o serie a la vez; quien necesite
/// solo un lado usa wait_for con su propio sondeo.
pub fn wait_for_usb_or_serial_port<Fu, Fs>(
    usb_predicate: Fu,
    serial_predicate: Fs,
    timeout: Duration,
) -> Option<PortAppearance>
where
    Fu: Fn(&UsbDevice) -> bool,
    Fs: Fn(&SerialPortInfo) -> bool,
{
    wait_for(
        |_| true,
        timeout,
        PORT_WAIT_POLL_INTERVAL,
        || {
            let mut found = Vec::new();
            if let Some(device) = list_devices()
                .into_iter()
                .find(|device| usb_predicate(device))
            {
                found.push(PortAppearance::Usb(device));
            } else if let Some(port) = serialport::available_ports()
                .unwrap_or_default()
                .into_iter()
                .find(|port| serial_predicate(port))
            {
                found.push(PortAppearance::Serial(port.port_name));
            }
            found
        },
        cancel_requested,
    )
}

/// Bucle genérico de espera: sondea con `scan` hasta que un
/// elemento cumpla `predicate`, o hasta el timeout/cancelación.
/// El primer sondeo es inmediato (sin dormir antes): si el
/// puerto ya está, no se espera nada. El chequeo de cancelación
/// se inyecta (`cancelled`): en producción es el token global
/// (cancel::cancel_requested, botón Stop en GUI); en los tests,
/// un flag local — así ningún test toca el flag global ni
/// depende de que otro test no lo toque (los tests corren en
/// paralelo en un mismo proceso).
fn wait_for<T, F, S, C>(
    predicate: F,
    timeout: Duration,
    poll_interval: Duration,
    mut scan: S,
    cancelled: C,
) -> Option<T>
where
    F: Fn(&T) -> bool,
    S: FnMut() -> Vec<T>,
    C: Fn() -> bool,
{
    let start = Instant::now();
    loop {
        if let Some(found) = scan().into_iter().find(|item| predicate(item)) {
            return Some(found);
        }
        if cancelled() || start.elapsed() >= timeout {
            return None;
        }
        // Pausa en trozos cortos para no bloquear la cancelación
        // el intervalo entero (como cancel::sleep_or_cancel).
        let deadline = Instant::now() + poll_interval;
        loop {
            if cancelled() {
                return None;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn com_port(name: &str) -> SerialPortInfo {
        SerialPortInfo {
            port_name: name.to_string(),
            port_type: serialport::SerialPortType::Unknown,
        }
    }

    #[test]
    fn wait_for_finds_item_on_later_scan() {
        // El sondeo devuelve vacío dos veces y el puerto a la
        // tercera: la espera lo encuentra sin agotar el timeout.
        // Intervalo de 1 ms: el test no duerme 500 ms por sondeo.
        let mut scans = 0;
        let found = wait_for(
            |port: &SerialPortInfo| port.port_name == "COM23",
            Duration::from_secs(5),
            Duration::from_millis(1),
            || {
                scans += 1;
                if scans >= 3 {
                    vec![com_port("COM9"), com_port("COM23")]
                } else {
                    vec![]
                }
            },
            || false,
        );
        assert_eq!(found.map(|port| port.port_name).as_deref(), Some("COM23"));
        assert_eq!(scans, 3);
    }

    #[test]
    fn wait_for_timeout_returns_none() {
        // Nada cumple el predicado: con timeout 0 mira una sola
        // vez y devuelve None sin dormir.
        let found = wait_for(
            |port: &SerialPortInfo| port.port_name == "COM23",
            Duration::from_millis(0),
            Duration::from_millis(1),
            Vec::new,
            || false,
        );
        assert!(found.is_none());
    }

    #[test]
    fn wait_for_cancel_returns_none() {
        // Cancelación pedida antes de empezar, con un flag local
        // (no el global: los tests corren en paralelo en un mismo
        // proceso): la espera sale en el primer sondeo, sin
        // agotar el timeout de 30 s.
        let cancelled = AtomicBool::new(true);
        let found = wait_for(
            |_: &UsbDevice| false,
            Duration::from_secs(30),
            Duration::from_millis(1),
            list_devices,
            || cancelled.load(Ordering::SeqCst),
        );
        assert!(found.is_none());
    }

    #[test]
    fn wait_for_usb_or_serial_timeout_returns_none() {
        // Sin ningún puerto que cumpla nada: timeout 0, None.
        let found = wait_for_usb_or_serial_port(
            |_: &UsbDevice| false,
            |_: &SerialPortInfo| false,
            Duration::from_millis(0),
        );
        assert!(found.is_none());
    }

    #[test]
    fn wait_for_serial_timeout_returns_none() {
        let found = wait_for(
            |_: &SerialPortInfo| false,
            Duration::from_millis(0),
            Duration::from_millis(1),
            || serialport::available_ports().unwrap_or_default(),
            || false,
        );
        assert!(found.is_none());
    }
}
