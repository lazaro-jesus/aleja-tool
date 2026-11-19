// server.rs — cliente mínimo del servidor adb por TCP
// (127.0.0.1:5037, protocolo "smart" de AOSP, SERVICES.TXT).
//
// Habla con el SERVIDOR adb, no con el USB: el servidor es
// quien tiene el USB (vía AdbWinApi.dll). Por ahora solo lo usa
// el módulo de test, para comparar esta vía con el CLI por
// subprocess y con el USB propio. Como transporte de los
// consumidores queda para después: haría falta el servidor
// corriendo (lo levanta `adb start-server`, es decir, adb.exe),
// así que no elimina la dependencia de adb.exe, solo evita
// invocar `adb` por subprocess para cada comando.
//
// Protocolo (SERVICES.TXT): cada petición es 4 dígitos hex
// (longitud, minúsculas) + el texto del servicio; la respuesta
// es OKAY o FAIL (4 bytes). Tras FAIL vienen 4 hex + el
// mensaje; tras OKAY, según el servicio: `host:devices` trae
// 4 hex + la lista, `host:transport:<serial>` no trae nada, y
// `shell:<comando>` trae el flujo hasta que el servidor cierra
// la conexión.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::adb::cli::{CliDevice, parse_devices_output};
use crate::core::bulk_channel::ChannelError;

/// Dirección del servidor adb local (127.0.0.1:5037).
fn server_addr() -> SocketAddr {
    // La dirección es fija: se construye, no se parsea.
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 5037)
}

/// Codifica una petición: 4 hex en minúsculas + el texto.
fn encode_request(payload: &str) -> Vec<u8> {
    let mut out = format!("{:04x}", payload.len()).into_bytes();
    out.extend_from_slice(payload.as_bytes());
    out
}

/// Lee exactamente 4 bytes de estado: OKAY o FAIL.
fn read_status(stream: &mut TcpStream) -> Result<bool, ChannelError> {
    let mut buf = [0u8; 4];
    stream
        .read_exact(&mut buf)
        .map_err(|error| ChannelError::Usb(format!("leer estado del servidor adb: {error}")))?;
    match &buf {
        b"OKAY" => Ok(true),
        b"FAIL" => Ok(false),
        _ => Err(ChannelError::Protocol(format!(
            "respuesta inesperada del servidor adb: {:?}",
            String::from_utf8_lossy(&buf)
        ))),
    }
}

/// Tras un FAIL: 4 hex de longitud + el mensaje de error.
fn read_fail_message(stream: &mut TcpStream) -> Result<String, ChannelError> {
    let len = read_length(stream)?;
    let mut buf = vec![0u8; len];
    stream
        .read_exact(&mut buf)
        .map_err(|error| ChannelError::Usb(format!("leer error del servidor adb: {error}")))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Lee 4 hex de longitud (el prefijo de un payload).
fn read_length(stream: &mut TcpStream) -> Result<usize, ChannelError> {
    let mut buf = [0u8; 4];
    stream
        .read_exact(&mut buf)
        .map_err(|error| ChannelError::Usb(format!("leer longitud del servidor adb: {error}")))?;
    let text = String::from_utf8_lossy(&buf);
    usize::from_str_radix(text.trim(), 16).map_err(|_| {
        ChannelError::Protocol(format!("longitud no hexadecimal del servidor adb: {text}"))
    })
}

/// Conecta al servidor con timeout de conexión y de lectura.
fn connect(addr: SocketAddr) -> Result<TcpStream, ChannelError> {
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|error| {
        ChannelError::Usb(format!("conectar al servidor adb en {addr}: {error}"))
    })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|error| ChannelError::Usb(format!("timeout de lectura: {error}")))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| ChannelError::Usb(format!("timeout de escritura: {error}")))?;
    Ok(stream)
}

/// Envía una petición y comprueba el OKAY/FAIL. Devuelve el
/// stream listo para leer el payload o el flujo.
fn request(addr: SocketAddr, payload: &str) -> Result<TcpStream, ChannelError> {
    let mut stream = connect(addr)?;
    let encoded = encode_request(payload);
    stream
        .write_all(&encoded)
        .map_err(|error| ChannelError::Usb(format!("enviar al servidor adb: {error}")))?;
    if read_status(&mut stream)? {
        Ok(stream)
    } else {
        let message = read_fail_message(&mut stream)?;
        Err(ChannelError::Usb(format!("el servidor adb rechazó {payload}: {message}")))
    }
}

/// `host:devices`: la lista del servidor (misma forma que
/// `adb devices`, sin cabecera).
pub fn devices() -> Result<Vec<CliDevice>, ChannelError> {
    devices_on(server_addr())
}

/// `host:devices` contra un servidor en otra dirección (tests:
/// servidor falso en un puerto efímero).
pub fn devices_on(addr: SocketAddr) -> Result<Vec<CliDevice>, ChannelError> {
    let mut stream = request(addr, "host:devices")?;
    let len = read_length(&mut stream)?;
    let mut buf = vec![0u8; len];
    stream
        .read_exact(&mut buf)
        .map_err(|error| ChannelError::Usb(format!("leer lista del servidor adb: {error}")))?;
    Ok(parse_devices_output(&String::from_utf8_lossy(&buf)))
}

/// `shell:<comando>` en el equipo: elige el transporte y lee
/// el flujo hasta que el servidor cierra la conexión.
pub fn shell(serial: &str, command: &str) -> Result<String, ChannelError> {
    shell_on(server_addr(), serial, command)
}

/// `shell` contra un servidor en otra dirección (tests).
pub fn shell_on(addr: SocketAddr, serial: &str, command: &str) -> Result<String, ChannelError> {
    let mut stream = request(addr, &format!("host:transport:{serial}"))?;
    let encoded = encode_request(&format!("shell:{command}"));
    stream
        .write_all(&encoded)
        .map_err(|error| ChannelError::Usb(format!("enviar shell al servidor adb: {error}")))?;
    if !read_status(&mut stream)? {
        let message = read_fail_message(&mut stream)?;
        return Err(ChannelError::Usb(format!(
            "el servidor adb rechazó shell:{command}: {message}"
        )));
    }
    let mut buf = Vec::new();
    stream
        .read_to_end(&mut buf)
        .map_err(|error| ChannelError::Usb(format!("leer shell del servidor adb: {error}")))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn encode_request_vector() {
        assert_eq!(encode_request("host:devices"), b"000chost:devices");
        assert_eq!(encode_request("host:version"), b"000chost:version");
    }

    /// Servidor falso que habla el protocolo: responde OKAY +
    /// payload a host:devices, y OKAY + flujo a shell. Acepta
    /// dos conexiones (devices + shell) y termina.
    fn fake_server() -> (SocketAddr, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let Ok(mut stream) = stream else { continue };
                // Lee la petición (4 hex + texto) y responde
                // según el servicio pedido.
                let mut len_buf = [0u8; 4];
                if stream.read_exact(&mut len_buf).is_err() {
                    continue;
                }
                let len = usize::from_str_radix(
                    &String::from_utf8_lossy(&len_buf),
                    16,
                )
                .unwrap_or(0);
                let mut payload = vec![0u8; len];
                if stream.read_exact(&mut payload).is_err() {
                    continue;
                }
                let payload = String::from_utf8_lossy(&payload).into_owned();
                if payload == "host:devices" {
                    let list = b"R28M326Z4AB\tdevice\n";
                    let _ = stream.write_all(b"OKAY");
                    let _ = stream.write_all(format!("{:04x}", list.len()).as_bytes());
                    let _ = stream.write_all(list);
                } else if payload.starts_with("host:transport:") {
                    let _ = stream.write_all(b"OKAY");
                    // Segunda petición en la misma conexión: shell.
                    if stream.read_exact(&mut len_buf).is_err() {
                        continue;
                    }
                    let len = usize::from_str_radix(
                        &String::from_utf8_lossy(&len_buf),
                        16,
                    )
                    .unwrap_or(0);
                    let mut shell_payload = vec![0u8; len];
                    if stream.read_exact(&mut shell_payload).is_err() {
                        continue;
                    }
                    let _ = stream.write_all(b"OKAY");
                    let _ = stream.write_all(b"SM-A505G\n");
                    // Cerrar: el cliente lee hasta EOF.
                } else {
                    let _ = stream.write_all(b"FAIL");
                    let _ = stream.write_all(b"000cunknown cmd");
                }
            }
        });
        (addr, handle)
    }

    #[test]
    fn devices_and_shell_against_fake_server() {
        let (addr, handle) = fake_server();
        let devices = devices_on(addr).unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].serial, "R28M326Z4AB");
        assert!(devices[0].state.is_connected());
        let output = shell_on(addr, "R28M326Z4AB", "getprop ro.product.model").unwrap();
        assert_eq!(output, "SM-A505G\n");
        handle.join().unwrap();
    }

    #[test]
    fn devices_fails_without_server() {
        // Puerto efímero sin nadie escuchando: conectar falla.
        let addr: SocketAddr = "127.0.0.1:9".parse().unwrap();
        assert!(devices_on(addr).is_err());
    }
}
