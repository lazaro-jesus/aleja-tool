// adb/mod.rs — Módulo ADB en Windows, con Rust y nusb 0.2.9
//
// Solo ADB. Fastboot vive en fastboot/; el transporte bulk compartido
// vive en core/bulk_channel.rs; la clave RSA del host vive en adb/auth.rs.
// Este archivo no menciona Fastboot salvo en esta cabecera.
//
// Qué hace:
// - Detectar dispositivos ADB (modo DeviceMode::Adb: interfaz 0xFF,
//   subclase 0x42, protocolo 0x01, o VID/PID conocido).
// - Vigilar solo ADB con spawn_adb_watcher().
// - Abrir el canal bulk ADB y hacer el handshake CNXN con
//   AdbConnection::connect().
// - Autenticar el host con RSA: AdbConnection::connect_with_auth()
//   firma el token AUTH con la clave de adb/auth.rs, envía la clave
//   pública cuando el teléfono no la conoce, espera a que el usuario
//   pulse "Allow" y reintenta el handshake si sigue sin autorizar.
// - Abrir servicios con AdbConnection::open_service(): un stream
//   OPEN / OKAY / WRTE / CLSE sobre la misma conexión, con control
//   de flujo (OKAY tras cada WRTE). Encima van shell() para ejecutar
//   comandos y exec_out() para salida sin pty.
//
// Qué NO hace (a propósito, es el siguiente paso):
// - No implementa el protocolo sync: (push/pull). Se puede abrir con
//   open_service("sync:") y hablar su protocolo binario encima, pero
//   eso es otro módulo: sync.rs (v1) y sync2.rs (v2, opt-in).
// - shell() usa shell v1, que mezcla stdout y stderr y no devuelve
//   el exit code. Para el exit code, añade "; echo EXIT:$?" al
//   comando, o usa shell_v2() (servicio "shell,v2,raw:", con
//   stdout/stderr separados y exit code real, opt-in).
//
// Protocolo (protocol.txt de AOSP, verificado):
// - Todo mensaje ADB es una cabecera de 24 bytes seguida del payload.
//   La cabecera son 6 u32 little-endian: command, arg0, arg1,
//   data_length, data_check y magic, donde magic = command ^ 0xffffffff.
// - CNXN = 0x4e584e43 ("CNXN" en little-endian). El host anuncia
//   version 0x01000000 y maxdata 256*1024, con payload "host::".
// - data_check es la suma de los bytes del payload (no un CRC32,
//   pese al nombre que usa el .txt de AOSP).
// - La respuesta del dispositivo es otro CNXN (conectado, con su
//   identity string, por ejemplo "device::ro.product.model=...") o
//   AUTH (0x48545541) cuando pide autorización:
//     arg0 = 1 TOKEN: el teléfono envía 20 bytes aleatorios; el host
//       responde AUTH SIGNATURE con la firma RSA del token.
//     arg0 = 2 SIGNATURE: firma del token, RSASSA-PKCS1-v1_5 con SHA-1.
//     arg0 = 3 RSAPUBLICKEY: el teléfono pide la clave pública del
//       host; el host la envía y el teléfono muestra el diálogo
//       "Allow USB debugging" al usuario. Al aceptar, el teléfono
//       envía CNXN.
//
// Servicios (streams) sobre la conexión, una vez Connected:
// - OPEN = 0x4e45504f, arg0 = local-id del host (no cero), arg1 = 0,
//   payload = nombre del servicio con NUL final ("shell:cmd").
// - OKAY = 0x59414b4f, arg0 = local-id del remitente, arg1 = id del
//   otro extremo. Al abrir, el teléfono responde OKAY con su
//   local-id (nuestro remote-id).
// - WRTE = 0x45545257, arg0 = local-id del remitente, arg1 = id del
//   otro extremo, payload <= maxdata del otro extremo. Cada WRTE se
//   confirma con un OKAY (control de flujo): sin ese acuse, el
//   teléfono deja de enviar datos.
// - CLSE = 0x45534c43, arg0 = local-id del remitente, arg1 = id del
//   otro extremo. Al recibir un CLSE se responde con otro CLSE.
//   Los ids son relativos al remitente: en un mensaje recibido, arg0
//   es el id del otro extremo y arg1 el nuestro.
//
// Notas de Windows:
// - Para reclamar la interfaz, el dispositivo debe usar el driver WinUSB.
//   Si adb.exe ya lo tiene abierto, claim_interface falla con Busy:
//   cierra el otro cliente primero (por ejemplo, adb kill-server).
//
// Cargo.toml:
//   [dependencies]
//   nusb = "0.2.9"
//   futures-lite = "2.6.1"
//   rsa = { version = "0.10.0", features = ["pkcs1v15", "sha1"] }
//   sha1 = "0.11.0"
//   base64 = "0.23.1"
//   rand = "0.10"
//   num-bigint = "0.5.1"
//
// Uso mínimo en main.rs:
//   mod adb;
//   mod core;
//   let key = adb::auth::AdbKey::load_or_generate(
//   &adb::auth::AdbKey::default_path().unwrap()).unwrap();
//   let (tx, rx) = std::sync::mpsc::channel();
//   let _handle = adb::spawn_adb_watcher(tx);
//   for event in rx {
//       match event {
//           adb::AdbEvent::Connected(d) => {
//               println!("[+] {}", d.display());
//               match adb::probe_adb_device_with_auth(
//                   &d, &key, adb::AdbAuthOptions::default()) {
//                   Ok(report) => println!("    {}", report),
//                   Err(e) => println!("    probe failed: {e}"),
//               }
//           }
//           adb::AdbEvent::Disconnected(id) => {
//               println!("[-] {:?}", id);
//           }
//       }
//   }

pub mod auth;
pub mod cli;
pub mod embedded;
pub mod server;
pub mod sync;
pub mod sync2;
pub mod test;
pub mod transport;

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nusb::{DeviceId, DeviceInfo};

use crate::adb::auth::AdbKey;
use crate::core::bulk_channel::{BulkChannel, ChannelError, find_first_device_info};
use crate::core::usb_monitor::{DeviceMode, UsbDevice, UsbEvent, find_device_info, list_devices, spawn_usb_watcher};

/// Versión del protocolo ADB anunciada en CNXN (protocol.txt de AOSP).
pub const ADB_PROTOCOL_VERSION: u32 = 0x0100_0000;
/// Tamaño máximo de payload anunciado en CNXN (256 KiB, protocol.txt).
pub const ADB_MAX_DATA: u32 = 256 * 1024;

const ADB_COMMAND_CNXN: u32 = 0x4e58_4e43;
const ADB_COMMAND_AUTH: u32 = 0x4854_5541;
const ADB_COMMAND_OPEN: u32 = 0x4e45_504f;
const ADB_COMMAND_OKAY: u32 = 0x5941_4b4f;
const ADB_COMMAND_CLSE: u32 = 0x4553_4c43;
const ADB_COMMAND_WRTE: u32 = 0x4554_5257;

/// Tiempo máximo de espera por defecto de shell() (30 s).
pub const DEFAULT_SHELL_TIMEOUT: Duration = Duration::from_secs(30);

/// Tipos de mensaje AUTH (arg0).
const ADB_AUTH_TOKEN: u32 = 1;
const ADB_AUTH_SIGNATURE: u32 = 2;
const ADB_AUTH_RSAPUBLICKEY: u32 = 3;

/// Opciones del handshake con autenticación y reintento.
#[derive(Debug, Clone, Copy)]
pub struct AdbAuthOptions {
    /// Intentos de handshake completos antes de rendirse.
    pub attempts: usize,
    /// Tiempo máximo esperando a que el usuario pulse "Allow" en el
    /// teléfono, por intento.
    pub auth_timeout: Duration,
    /// Espera entre intentos.
    pub retry_delay: Duration,
}

impl Default for AdbAuthOptions {
    fn default() -> Self {
        Self {
            attempts: 3,
            auth_timeout: Duration::from_secs(30),
            retry_delay: Duration::from_secs(2),
        }
    }
}

/// Suma de los bytes del payload, como data_check en el protocolo ADB.
fn checksum(data: &[u8]) -> u32 {
    data.iter()
        .fold(0u32, |acc, &byte| acc.wrapping_add(u32::from(byte)))
}

/// Un mensaje ADB: cabecera de 24 bytes + payload.
#[derive(Debug, Clone)]
struct AdbMessage {
    command: u32,
    arg0: u32,
    arg1: u32,
    data: Vec<u8>,
}

impl AdbMessage {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24 + self.data.len());
        out.extend_from_slice(&self.command.to_le_bytes());
        out.extend_from_slice(&self.arg0.to_le_bytes());
        out.extend_from_slice(&self.arg1.to_le_bytes());
        out.extend_from_slice(&(self.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&checksum(&self.data).to_le_bytes());
        out.extend_from_slice(&(self.command ^ 0xffff_ffff).to_le_bytes());
        out.extend_from_slice(&self.data);
        out
    }
}

/// Estado del handshake ADB tras el primer mensaje del dispositivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdbState {
    Connected,
    Unauthorized,
}

/// Conexión ADB tras un handshake CNXN correcto (o AUTH pendiente).
pub struct AdbConnection {
    pub device: UsbDevice,
    pub version: u32,
    pub max_data: u32,
    pub identity: String,
    pub state: AdbState,
    // Próximo local-id para open_service(); 0 significa que aún no
    // se abrió ningún stream en esta conexión.
    next_local_id: u32,
    // Se guarda para mantener la interfaz reclamada mientras dure la
    // conexión: al soltar el canal se liberan los endpoints.
    #[allow(dead_code)]
    channel: BulkChannel,
}

impl AdbConnection {
    /// Envía CNXN y lee la respuesta, sin autenticar. Devuelve Ok
    /// aunque el dispositivo responda AUTH: en ese caso el estado es
    /// Unauthorized. Para autenticar, usa connect_with_auth().
    pub fn connect(info: &DeviceInfo) -> Result<Self, ChannelError> {
        let device = UsbDevice::from_info(info);
        if device.mode != DeviceMode::Adb {
            return Err(ChannelError::WrongMode(format!(
                "expected ADB, got {}",
                device.mode
            )));
        }
        let mut channel = BulkChannel::open(info, DeviceMode::Adb)?;
        let connect = AdbMessage {
            command: ADB_COMMAND_CNXN,
            arg0: ADB_PROTOCOL_VERSION,
            arg1: ADB_MAX_DATA,
            data: b"host::".to_vec(),
        };
        channel.write(&connect.encode())?;
        let reply = Self::read_message(&mut channel)?;
        match reply.command {
            ADB_COMMAND_CNXN => Ok(Self {
                device,
                version: reply.arg0,
                max_data: reply.arg1,
                identity: String::from_utf8_lossy(&reply.data).into_owned(),
                state: AdbState::Connected,
                next_local_id: 0,
                channel,
            }),
            ADB_COMMAND_AUTH => Ok(Self {
                device,
                version: reply.arg0,
                max_data: reply.arg1,
                identity: String::new(),
                state: AdbState::Unauthorized,
                next_local_id: 0,
                channel,
            }),
            _ => Err(ChannelError::Protocol(format!(
                "unexpected ADB reply command 0x{:08x}",
                reply.command
            ))),
        }
    }

    /// Conecta con el primer dispositivo ADB de la lista actual.
    pub fn connect_first() -> Result<Self, ChannelError> {
        let info = find_first_device_info(DeviceMode::Adb)
            .ok_or_else(|| ChannelError::NotFound("no ADB device connected".to_string()))?;
        Self::connect(&info)
    }

    /// Conecta con un dispositivo ADB por su DeviceId (el del evento).
    pub fn connect_by_id(id: DeviceId) -> Result<Self, ChannelError> {
        let info = find_device_info(id)
            .ok_or_else(|| ChannelError::NotFound(format!("device {:?} not found", id)))?;
        Self::connect(&info)
    }

    /// Conecta autenticando el host con RSA y reintentando si el
    /// teléfono sigue sin autorizar. Flujo por intento:
    /// CNXN -> AUTH TOKEN -> firma -> AUTH SIGNATURE -> (si la clave
    /// es nueva) AUTH RSAPUBLICKEY -> envía la clave pública -> espera
    /// hasta auth_timeout a que el usuario pulse "Allow" (el teléfono
    /// responde CNXN). Si se agota el tiempo, reintenta el handshake
    /// completo hasta `attempts` veces. Solo los fallos de autorización
    /// (ChannelError::Auth) reintentan; un error de USB, de modo o de
    /// protocolo devuelve Err de inmediato.
    pub fn connect_with_auth(
        info: &DeviceInfo,
        key: &AdbKey,
        options: AdbAuthOptions,
    ) -> Result<Self, ChannelError> {
        let attempts = options.attempts.max(1);
        let mut last_error: Option<ChannelError> = None;
        for attempt in 1..=attempts {
            match Self::handshake_once(info, key, options.auth_timeout) {
                Ok(connection) => return Ok(connection),
                Err(ChannelError::Auth(message)) if attempt < attempts => {
                    last_error = Some(ChannelError::Auth(message));
                    thread::sleep(options.retry_delay);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ChannelError::Auth("device unauthorized".to_string())
        }))
    }

    /// Autentica con el primer dispositivo ADB de la lista actual.
    pub fn connect_with_auth_first(
        key: &AdbKey,
        options: AdbAuthOptions,
    ) -> Result<Self, ChannelError> {
        let info = find_first_device_info(DeviceMode::Adb)
            .ok_or_else(|| ChannelError::NotFound("no ADB device connected".to_string()))?;
        Self::connect_with_auth(&info, key, options)
    }

    /// Autentica con un dispositivo ADB por su DeviceId (el del evento).
    pub fn connect_with_auth_by_id(
        id: DeviceId,
        key: &AdbKey,
        options: AdbAuthOptions,
    ) -> Result<Self, ChannelError> {
        let info = find_device_info(id)
            .ok_or_else(|| ChannelError::NotFound(format!("device {:?} not found", id)))?;
        Self::connect_with_auth(&info, key, options)
    }

    /// Un intento de handshake completo con autenticación.
    fn handshake_once(
        info: &DeviceInfo,
        key: &AdbKey,
        auth_timeout: Duration,
    ) -> Result<Self, ChannelError> {
        let device = UsbDevice::from_info(info);
        if device.mode != DeviceMode::Adb {
            return Err(ChannelError::WrongMode(format!(
                "expected ADB, got {}",
                device.mode
            )));
        }
        let mut channel = BulkChannel::open(info, DeviceMode::Adb)?;
        let connect = AdbMessage {
            command: ADB_COMMAND_CNXN,
            arg0: ADB_PROTOCOL_VERSION,
            arg1: ADB_MAX_DATA,
            data: b"host::".to_vec(),
        };
        channel.write(&connect.encode())?;
        let deadline = Instant::now() + auth_timeout;
        let mut messages_seen = 0;
        loop {
            if messages_seen >= 10 {
                return Err(ChannelError::Auth(
                    "too many AUTH messages".to_string(),
                ));
            }
            messages_seen += 1;
            let reply = Self::read_message_until(&mut channel, deadline)?;
            match reply.command {
                ADB_COMMAND_CNXN => {
                    return Ok(Self {
                        device,
                        version: reply.arg0,
                        max_data: reply.arg1,
                        identity: String::from_utf8_lossy(&reply.data).into_owned(),
                        state: AdbState::Connected,
                        next_local_id: 0,
                        channel,
                    });
                }
                ADB_COMMAND_AUTH => match reply.arg0 {
                    ADB_AUTH_TOKEN => {
                        let signature = key.sign(&reply.data)?;
                        let signed = AdbMessage {
                            command: ADB_COMMAND_AUTH,
                            arg0: ADB_AUTH_SIGNATURE,
                            arg1: 0,
                            data: signature,
                        };
                        channel.write(&signed.encode())?;
                    }
                    ADB_AUTH_RSAPUBLICKEY => {
                        let public_key = AdbMessage {
                            command: ADB_COMMAND_AUTH,
                            arg0: ADB_AUTH_RSAPUBLICKEY,
                            arg1: 0,
                            data: key.public_key_string().as_bytes().to_vec(),
                        };
                        channel.write(&public_key.encode())?;
                    }
                    _ => {
                        return Err(ChannelError::Protocol(format!(
                            "unknown AUTH type {}",
                            reply.arg0
                        )));
                    }
                },
                _ => {
                    return Err(ChannelError::Protocol(format!(
                        "unexpected ADB reply command 0x{:08x}",
                        reply.command
                    )));
                }
            }
        }
    }

    fn read_message(channel: &mut BulkChannel) -> Result<AdbMessage, ChannelError> {
        let header = channel.read_exact(24)?;
        let command = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let arg0 = u32::from_le_bytes(header[4..8].try_into().unwrap());
        let arg1 = u32::from_le_bytes(header[8..12].try_into().unwrap());
        let data_length = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        let magic = u32::from_le_bytes(header[20..24].try_into().unwrap());
        if magic != command ^ 0xffff_ffff {
            return Err(ChannelError::Protocol(
                "invalid ADB message magic".to_string(),
            ));
        }
        if data_length > 1024 * 1024 {
            return Err(ChannelError::Protocol(format!(
                "ADB payload too large: {data_length} bytes"
            )));
        }
        let data = if data_length > 0 {
            channel.read_exact(data_length)?
        } else {
            Vec::new()
        };
        Ok(AdbMessage {
            command,
            arg0,
            arg1,
            data,
        })
    }

    /// Lee un mensaje, esperando hasta `deadline` si el teléfono aún
    /// no responde (por ejemplo, mientras el usuario decide en el
    /// diálogo "Allow USB debugging"). Cada transferencia bulk espera
    /// 5 segundos; un timeout solo sigue esperando hasta el deadline.
    /// Ojo: si el timeout llega con la cabecera a medias, esos bytes
    /// se pierden; en la práctica, durante la espera de autorización
    /// el teléfono no envía nada hasta que el usuario acepta, así que
    /// el timeout llega siempre con cero bytes.
    fn read_message_until(
        channel: &mut BulkChannel,
        deadline: Instant,
    ) -> Result<AdbMessage, ChannelError> {
        loop {
            match Self::read_message(channel) {
                Ok(message) => return Ok(message),
                Err(error) if error.is_timeout() => {
                    if Instant::now() >= deadline {
                        return Err(ChannelError::Auth(
                            "authorization timed out: allow USB debugging on the device"
                                .to_string(),
                        ));
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// True si la identity del CNXN anuncia la feature dada
    /// (por ejemplo "shell_v2", "stat_v2", "ls_v2" o
    /// "sendrecv_v2"). La lista viene como
    /// "features=shell_v2,cmd,..." dentro de la identity string
    /// del dispositivo; si no hay lista (equipo viejo, o aún sin
    /// autorizar), todo es false. Es el mismo mecanismo que el
    /// cliente de AOSP (CanUseFeature): la puerta de entrada
    /// opt-in de shell v2 y sync v2.
    pub fn has_feature(&self, feature: &str) -> bool {
        for part in self.identity.split(';') {
            if let Some(list) = part.strip_prefix("features=") {
                return list.split(',').any(|name| name == feature);
            }
        }
        false
    }

    pub fn display(&self) -> String {
        match self.state {
            AdbState::Connected => format!(
                "ADB connected: {} version=0x{:08x} max_data={} identity={}",
                self.device.display(),
                self.version,
                self.max_data,
                self.identity
            ),
            AdbState::Unauthorized => format!(
                "ADB unauthorized: {} (allow USB debugging on the device and reconnect)",
                self.device.display()
            ),
        }
    }
}

impl AdbConnection {
    /// Abre un servicio en esta conexión (ya autenticada) y devuelve
    /// un stream para leer y escribir en él. El nombre del servicio
    /// va con NUL final ("shell:cmd", "sync:", "exec:cmd"...). Espera
    /// el OKAY del teléfono; si responde CLSE, el servicio fue
    /// rechazado. Solo un stream a la vez: este módulo no multiplexa
    /// varios streams sobre la misma conexión.
    pub fn open_service(&mut self, service: &str) -> Result<AdbStream<'_>, ChannelError> {
        if self.state != AdbState::Connected {
            return Err(ChannelError::Auth(
                "not connected: complete the handshake first".to_string(),
            ));
        }
        self.next_local_id = self.next_local_id.wrapping_add(1);
        if self.next_local_id == 0 {
            self.next_local_id = 1;
        }
        let local_id = self.next_local_id;
        let mut payload = service.as_bytes().to_vec();
        payload.push(0);
        let open = AdbMessage {
            command: ADB_COMMAND_OPEN,
            arg0: local_id,
            arg1: 0,
            data: payload,
        };
        self.channel.write(&open.encode())?;
        let remote_max_data = self.max_data;
        let mut seen = 0;
        loop {
            if seen >= 10 {
                return Err(ChannelError::Protocol(
                    "too many unexpected messages while opening service".to_string(),
                ));
            }
            seen += 1;
            let reply = Self::read_message(&mut self.channel)?;
            match reply.command {
                ADB_COMMAND_OKAY if reply.arg1 == local_id => {
                    return Ok(AdbStream {
                        channel: &mut self.channel,
                        local_id,
                        remote_id: reply.arg0,
                        remote_max_data,
                        closed: false,
                    });
                }
                ADB_COMMAND_CLSE if reply.arg1 == local_id => {
                    return Err(ChannelError::Protocol(format!(
                        "service refused (CLSE): {service}"
                    )));
                }
                _ => continue,
            }
        }
    }

    /// Ejecuta un comando en el teléfono (servicio "shell:") y
    /// devuelve su salida (stdout y stderr mezclados, shell v1).
    /// Espera hasta 30 s a que el comando termine; para más tiempo,
    /// usa shell_with_timeout(). No devuelve el exit code: si lo
    /// necesitas, añade "; echo EXIT:$?" al comando.
    pub fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
        self.shell_with_timeout(command, DEFAULT_SHELL_TIMEOUT)
    }

    /// Como shell(), con un tiempo máximo de espera propio.
    pub fn shell_with_timeout(
        &mut self,
        command: &str,
        timeout: Duration,
    ) -> Result<String, ChannelError> {
        let service = format!("shell:{command}");
        let mut stream = self.open_service(&service)?;
        let deadline = Instant::now() + timeout;
        let output = stream.read_all_until(deadline)?;
        Ok(String::from_utf8_lossy(&output).into_owned())
    }

    /// Ejecuta un comando sin pty (servicio "exec:") y devuelve su
    /// salida en bytes, tal cual, sin convertirla a texto: útil para
    /// salida binaria (por ejemplo, screencap). Igual que shell() en
    /// lo demás.
    pub fn exec_out(&mut self, command: &str) -> Result<Vec<u8>, ChannelError> {
        let service = format!("exec:{command}");
        let mut stream = self.open_service(&service)?;
        let deadline = Instant::now() + DEFAULT_SHELL_TIMEOUT;
        stream.read_all_until(deadline)
    }

    /// Ejecuta un comando con shell v2 (servicio "shell,v2,raw:")
    /// y devuelve stdout y stderr por separado y el exit code
    /// real, sin el workaround de "; echo EXIT:$?". Es opt-in:
    /// el dispositivo tiene que anunciar "shell_v2" en el CNXN
    /// (Android 7.0/API 24 o superior); si no, devuelve un error
    /// claro y el que llama puede caer a shell() v1. Sin stdin:
    /// se manda CloseStdin nada más abrir, como hace el cliente
    /// de AOSP cuando su stdin llega a EOF. Espera hasta 30 s a
    /// que el comando termine; para más tiempo, usa
    /// shell_v2_with_timeout().
    pub fn shell_v2(&mut self, command: &str) -> Result<ShellV2Result, ChannelError> {
        self.shell_v2_with_timeout(command, DEFAULT_SHELL_TIMEOUT)
    }

    /// Como shell_v2(), con un tiempo máximo de espera propio.
    pub fn shell_v2_with_timeout(
        &mut self,
        command: &str,
        timeout: Duration,
    ) -> Result<ShellV2Result, ChannelError> {
        self.shell_v2_with_stdin(command, &[], timeout)
    }

    /// Como shell_v2(), mandando antes `stdin` al proceso (en
    /// paquetes Stdin) y cerrando su stdin después. Útil para
    /// comandos que leen de stdin (por ejemplo, `cat` o
    /// `sh -s`). El stdin se manda entero antes de leer nada:
    /// para diálogo interactivo usa open_shell_v2().
    pub fn shell_v2_with_stdin(
        &mut self,
        command: &str,
        stdin: &[u8],
        timeout: Duration,
    ) -> Result<ShellV2Result, ChannelError> {
        let mut session = self.open_shell_v2(command)?;
        if !stdin.is_empty() {
            session.write_stdin(stdin)?;
        }
        session.close_stdin()?;
        let deadline = Instant::now() + timeout;
        session.read_all_until(deadline)
    }

    /// Abre una sesión shell v2 para un comando (servicio
    /// "shell,v2,raw:<comando>"): el que llama escribe en stdin
    /// con write_stdin(), lo cierra con close_stdin() y lee
    /// paquetes con read_packet_until() o todo con
    /// read_all_until(). Para un solo comando sin diálogo, es más
    /// cómodo shell_v2(). La sesión cierra el stream (CLSE) al
    /// soltarse, como AdbStream.
    pub fn open_shell_v2(&mut self, command: &str) -> Result<ShellV2Session<'_>, ChannelError> {
        if !self.has_feature("shell_v2") {
            return Err(ChannelError::Protocol(
                "device does not advertise shell_v2 (needs Android 7.0/API 24 or newer)".to_string(),
            ));
        }
        let service = format!("shell,v2,raw:{command}");
        let stream = self.open_service(&service)?;
        Ok(ShellV2Session {
            stream,
            buffer: Vec::new(),
            stdin_closed: false,
        })
    }

    /// Abre una sesión shell v2 interactiva (servicio
    /// "shell,v2,raw:", sin comando): el teléfono arranca un
    /// shell y el que llama dialoga con write_stdin() y
    /// read_packet_until(). Sin pty: la salida no se cocina
    /// (sin saltos de línea añadidos), como en exec_out().
    pub fn open_shell_v2_interactive(&mut self) -> Result<ShellV2Session<'_>, ChannelError> {
        self.open_shell_v2("")
    }
}

/// Ids de paquete del protocolo shell v2 (shell_protocol.h de
/// AOSP, system/core/adb/shell_protocol.h).
const SHELL_V2_ID_STDIN: u8 = 0;
const SHELL_V2_ID_STDOUT: u8 = 1;
const SHELL_V2_ID_STDERR: u8 = 2;
const SHELL_V2_ID_EXIT: u8 = 3;
const SHELL_V2_ID_CLOSE_STDIN: u8 = 4;

/// Tope de seguridad para un paquete shell v2 (1 MiB): adbd
/// manda trozos de unos 64 KiB, así que un paquete mayor es un
/// desajuste del protocolo, no salida real.
const SHELL_V2_MAX_PACKET: usize = 1024 * 1024;

/// Trozo máximo de un paquete Stdin al escribir (64 KiB, como
/// el búfer de adbd).
const SHELL_V2_STDIN_CHUNK: usize = 64 * 1024;

/// Un paquete del protocolo shell v2 leído del teléfono.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellV2Packet {
    /// Salida estándar del comando.
    Stdout(Vec<u8>),
    /// Salida de error del comando.
    Stderr(Vec<u8>),
    /// El proceso terminó: el byte es el exit code (0-255).
    Exit(u8),
}

/// Resultado de un comando shell v2: stdout y stderr por
/// separado y el exit code real. `exit_code` es None si el
/// teléfono cerró el stream sin mandar el paquete Exit (por
/// ejemplo, si el servicio se cayó a mitad).
#[derive(Debug, Clone, Default)]
pub struct ShellV2Result {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: Option<u8>,
}

impl ShellV2Result {
    /// stdout como texto (los bytes no válidos en UTF-8 se
    /// sustituyen, como hace shell()).
    pub fn stdout_string(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// stderr como texto.
    pub fn stderr_string(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    /// True si llegó el paquete Exit con código 0.
    pub fn succeeded(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// Una sesión shell v2 abierta con open_shell_v2(): un stream
/// "shell,v2,raw:" con paquetes [id: 1 byte][len: u32 LE]
/// [payload] encima. Presta el canal bulk de la conexión, así
/// que solo puede haber una sesión viva a la vez. Al soltarla,
/// el stream se cierra con CLSE (lo hace el Drop de AdbStream).
pub struct ShellV2Session<'a> {
    stream: AdbStream<'a>,
    // Bytes ya leídos del stream y aún sin consumir: un WRTE
    // puede traer medio paquete shell v2 o varios a la vez.
    buffer: Vec<u8>,
    stdin_closed: bool,
}

impl<'a> ShellV2Session<'a> {
    /// Escribe datos en el stdin del proceso, en paquetes Stdin
    /// de 64 KiB como máximo. Falla si el stdin ya se cerró.
    pub fn write_stdin(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        if self.stdin_closed {
            return Err(ChannelError::Protocol(
                "shell v2 stdin is already closed".to_string(),
            ));
        }
        for chunk in data.chunks(SHELL_V2_STDIN_CHUNK) {
            let mut packet = Vec::with_capacity(5 + chunk.len());
            packet.push(SHELL_V2_ID_STDIN);
            packet.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            packet.extend_from_slice(chunk);
            self.stream.write(&packet)?;
        }
        Ok(())
    }

    /// Cierra el stdin del proceso (paquete CloseStdin, id 4 con
    /// longitud 0). En un proceso raw, adbd cierra la escritura
    /// del stdin del hijo: es lo que deja terminar a comandos
    /// que leen de stdin. Llamarlo dos veces no hace nada.
    pub fn close_stdin(&mut self) -> Result<(), ChannelError> {
        if self.stdin_closed {
            return Ok(());
        }
        self.stdin_closed = true;
        let mut packet = Vec::with_capacity(5);
        packet.push(SHELL_V2_ID_CLOSE_STDIN);
        packet.extend_from_slice(&0u32.to_le_bytes());
        self.stream.write(&packet)
    }

    /// Lee un paquete del teléfono. Ok(Some(paquete)) con el
    /// paquete, Ok(None) cuando el teléfono cierra el stream
    /// (CLSE) sin mandar el paquete Exit. Espera hasta 30 s por
    /// defecto; para esperar más, usa read_packet_until().
    pub fn read_packet(&mut self) -> Result<Option<ShellV2Packet>, ChannelError> {
        self.read_packet_until(Instant::now() + DEFAULT_SHELL_TIMEOUT)
    }

    /// Como read_packet(), pero esperando hasta `deadline` si el
    /// teléfono aún no responde.
    pub fn read_packet_until(
        &mut self,
        deadline: Instant,
    ) -> Result<Option<ShellV2Packet>, ChannelError> {
        let mut header = [0u8; 5];
        if !self.read_exact(&mut header, deadline)? {
            // El stream se cerró sin entregar ningún byte de un
            // paquete nuevo: final limpio, sin Exit.
            return Ok(None);
        }
        let id = header[0];
        let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if len > SHELL_V2_MAX_PACKET {
            return Err(ChannelError::Protocol(format!(
                "shell v2 packet too large: {len} bytes"
            )));
        }
        let mut payload = vec![0u8; len];
        if !self.read_exact(&mut payload, deadline)? {
            return Err(ChannelError::Protocol(
                "shell v2 stream closed in the middle of a packet".to_string(),
            ));
        }
        match id {
            SHELL_V2_ID_STDOUT => Ok(Some(ShellV2Packet::Stdout(payload))),
            SHELL_V2_ID_STDERR => Ok(Some(ShellV2Packet::Stderr(payload))),
            SHELL_V2_ID_EXIT => {
                if payload.len() != 1 {
                    return Err(ChannelError::Protocol(format!(
                        "shell v2 exit packet has {} bytes, expected 1",
                        payload.len()
                    )));
                }
                Ok(Some(ShellV2Packet::Exit(payload[0])))
            }
            SHELL_V2_ID_STDIN | SHELL_V2_ID_CLOSE_STDIN => Err(ChannelError::Protocol(format!(
                "unexpected shell v2 packet id {id} from device (stdin direction)"
            ))),
            _ => Err(ChannelError::Protocol(format!(
                "unknown shell v2 packet id {id}"
            ))),
        }
    }

    /// Lee paquetes hasta el Exit o hasta que el teléfono cierra
    /// el stream, y devuelve todo junto. Si el stream se cierra
    /// sin Exit, exit_code queda en None.
    pub fn read_all_until(&mut self, deadline: Instant) -> Result<ShellV2Result, ChannelError> {
        let mut result = ShellV2Result::default();
        loop {
            match self.read_packet_until(deadline)? {
                Some(ShellV2Packet::Stdout(data)) => result.stdout.extend_from_slice(&data),
                Some(ShellV2Packet::Stderr(data)) => result.stderr.extend_from_slice(&data),
                Some(ShellV2Packet::Exit(code)) => {
                    result.exit_code = Some(code);
                    return Ok(result);
                }
                None => return Ok(result),
            }
        }
    }

    /// Cierra la sesión (envía CLSE). Llamarlo dos veces no hace
    /// nada; al soltar la sesión también se cierra.
    pub fn close(&mut self) -> Result<(), ChannelError> {
        self.stream.close()
    }

    /// Lee exactamente `out.len()` bytes del stream, juntando
    /// WRTEs en el búfer interno. Devuelve false si el teléfono
    /// cerró el stream sin entregar ningún byte (final limpio,
    /// solo válido al empezar un paquete); si cierra a medias o
    /// se agota el deadline, devuelve error. Ojo: si un timeout
    /// de transferencia llega con un paquete a medias, esos bytes
    /// se pierden (la misma salvedad que en sync.rs); en la
    /// práctica, el teléfono envía paquetes sin pausa, así que
    /// no ocurre.
    fn read_exact(&mut self, out: &mut [u8], deadline: Instant) -> Result<bool, ChannelError> {
        let mut filled = 0;
        while filled < out.len() {
            if !self.buffer.is_empty() {
                let take = (out.len() - filled).min(self.buffer.len());
                out[filled..filled + take].copy_from_slice(&self.buffer[..take]);
                self.buffer.drain(..take);
                filled += take;
                continue;
            }
            if Instant::now() >= deadline {
                return Err(ChannelError::Protocol(
                    "shell v2 operation timed out".to_string(),
                ));
            }
            match self.stream.read() {
                Ok(Some(chunk)) => self.buffer.extend_from_slice(&chunk),
                Ok(None) => {
                    if filled == 0 {
                        return Ok(false);
                    }
                    return Err(ChannelError::Protocol(
                        "shell v2 stream closed in the middle of a packet".to_string(),
                    ));
                }
                Err(error) if error.is_timeout() => {
                    // Sin datos en esta ventana de 5 s: se sigue
                    // esperando hasta el deadline.
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }
}

/// Un stream ADB abierto con open_service(): un servicio (shell,
/// sync, ...) sobre la conexión. Presta el canal bulk de la conexión,
/// así que solo puede haber un stream vivo a la vez. Al soltarlo
/// (o al llamar a close()) envía CLSE.
pub struct AdbStream<'a> {
    channel: &'a mut BulkChannel,
    local_id: u32,
    remote_id: u32,
    remote_max_data: u32,
    closed: bool,
}

impl<'a> AdbStream<'a> {
    /// Escribe datos en el stream, en trozos de como máximo el
    /// maxdata del teléfono.
    pub fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        if self.closed {
            return Err(ChannelError::Protocol("stream is closed".to_string()));
        }
        let max = if self.remote_max_data == 0 {
            4096
        } else {
            self.remote_max_data as usize
        };
        for chunk in data.chunks(max) {
            let message = AdbMessage {
                command: ADB_COMMAND_WRTE,
                arg0: self.local_id,
                arg1: self.remote_id,
                data: chunk.to_vec(),
            };
            self.channel.write(&message.encode())?;
        }
        Ok(())
    }

    /// Lee un WRTE del teléfono. Ok(Some(datos)) con el payload,
    /// Ok(None) cuando el teléfono cierra el stream (CLSE). Espera
    /// como máximo 5 s por transferencia; para esperar más, usa
    /// read_until().
    pub fn read(&mut self) -> Result<Option<Vec<u8>>, ChannelError> {
        if self.closed {
            return Ok(None);
        }
        let reply = AdbConnection::read_message(&mut *self.channel)?;
        self.dispatch(reply)
    }

    /// Como read(), pero sigue esperando hasta `deadline` si el
    /// teléfono aún no responde.
    pub fn read_until(&mut self, deadline: Instant) -> Result<Option<Vec<u8>>, ChannelError> {
        if self.closed {
            return Ok(None);
        }
        let reply = AdbConnection::read_message_until(&mut *self.channel, deadline)?;
        self.dispatch(reply)
    }

    /// Lee hasta que el teléfono cierra el stream y devuelve todo lo
    /// recibido, concatenado.
    pub fn read_all(&mut self) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::new();
        while let Some(data) = self.read()? {
            out.extend_from_slice(&data);
        }
        Ok(out)
    }

    /// Como read_all(), pero esperando hasta `deadline`.
    pub fn read_all_until(&mut self, deadline: Instant) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::new();
        while let Some(data) = self.read_until(deadline)? {
            out.extend_from_slice(&data);
        }
        Ok(out)
    }

    /// Cierra el stream (envía CLSE). Llamarlo dos veces no hace nada.
    pub fn close(&mut self) -> Result<(), ChannelError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let close = AdbMessage {
            command: ADB_COMMAND_CLSE,
            arg0: self.local_id,
            arg1: self.remote_id,
            data: Vec::new(),
        };
        self.channel.write(&close.encode())
    }

    /// Clasifica un mensaje recibido: WRTE -> sus datos (y confirma
    /// con OKAY, que es el control de flujo del protocolo), CLSE ->
    /// responde con CLSE y marca el stream como cerrado.
    fn dispatch(&mut self, reply: AdbMessage) -> Result<Option<Vec<u8>>, ChannelError> {
        match reply.command {
            ADB_COMMAND_WRTE if reply.arg1 == self.local_id => {
                let ack = AdbMessage {
                    command: ADB_COMMAND_OKAY,
                    arg0: self.local_id,
                    arg1: self.remote_id,
                    data: Vec::new(),
                };
                self.channel.write(&ack.encode())?;
                Ok(Some(reply.data))
            }
            ADB_COMMAND_CLSE if reply.arg1 == self.local_id => {
                let close = AdbMessage {
                    command: ADB_COMMAND_CLSE,
                    arg0: self.local_id,
                    arg1: self.remote_id,
                    data: Vec::new(),
                };
                let _ = self.channel.write(&close.encode());
                self.closed = true;
                Ok(None)
            }
            _ => Err(ChannelError::Protocol(format!(
                "unexpected ADB message 0x{:08x} on stream {}",
                reply.command, self.local_id
            ))),
        }
    }
}

impl Drop for AdbStream<'_> {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            let close = AdbMessage {
                command: ADB_COMMAND_CLSE,
                arg0: self.local_id,
                arg1: self.remote_id,
                data: Vec::new(),
            };
            let _ = self.channel.write(&close.encode());
        }
    }
}

/// Dispositivos ADB conectados ahora mismo.
pub fn find_adb_devices() -> Vec<UsbDevice> {
    list_devices()
        .into_iter()
        .filter(|device| device.mode == DeviceMode::Adb)
        .collect()
}

/// Evento del watcher ADB: solo dispositivos ADB.
#[derive(Debug, Clone)]
pub enum AdbEvent {
    Connected(UsbDevice),
    Disconnected(DeviceId),
}

/// Lanza el watcher ADB en su propio hilo.
/// Reutiliza spawn_usb_watcher y solo reenvía ADB; para las
/// desconexiones recuerda qué ids eran ADB.
pub fn spawn_adb_watcher(tx: Sender<AdbEvent>) -> JoinHandle<()> {
    thread::spawn(move || {
        let (internal_tx, internal_rx) = std::sync::mpsc::channel();
        let _watcher = spawn_usb_watcher(internal_tx);
        let mut adb_ids: HashMap<DeviceId, ()> = HashMap::new();
        for event in internal_rx {
            match event {
                UsbEvent::Connected(device) => {
                    if device.is_adb() {
                        adb_ids.insert(device.id, ());
                        if tx.send(AdbEvent::Connected(device)).is_err() {
                            break;
                        }
                    }
                }
                UsbEvent::Disconnected(id) => {
                    if adb_ids.remove(&id).is_some() {
                        if tx.send(AdbEvent::Disconnected(id)).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    })
}

/// Prueba un dispositivo ADB del evento: handshake CNXN sin autenticar.
/// Devuelve una línea lista para imprimir.
pub fn probe_adb_device(device: &UsbDevice) -> Result<String, ChannelError> {
    if !device.is_adb() {
        return Err(ChannelError::WrongMode(format!(
            "expected ADB, got {}",
            device.mode
        )));
    }
    let connection = AdbConnection::connect_by_id(device.id)?;
    Ok(connection.display())
}

/// Prueba un dispositivo ADB del evento autenticando con RSA y
/// reintentando si sigue sin autorizar. Devuelve una línea lista para
/// imprimir. Si el usuario no pulsa "Allow" en el teléfono, devuelve
/// Err tras agotar los intentos.
pub fn probe_adb_device_with_auth(
    device: &UsbDevice,
    key: &AdbKey,
    options: AdbAuthOptions,
) -> Result<String, ChannelError> {
    if !device.is_adb() {
        return Err(ChannelError::WrongMode(format!(
            "expected ADB, got {}",
            device.mode
        )));
    }
    let connection = AdbConnection::connect_with_auth_by_id(device.id, key, options)?;
    Ok(connection.display())
}
