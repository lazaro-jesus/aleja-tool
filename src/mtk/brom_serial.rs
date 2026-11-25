// mtk/brom_serial.rs — MediaTek BROM / Preloader por puerto
// serie COM, con serialport 4.10.1.
//
// Por qué existe: en Windows, si el driver VCOM de MediaTek tiene
// el equipo, el camino USB (BromSession, bulk directo) no puede
// reclamar la interfaz: hace falta WinUSB (Zadig) o el filtro
// UsbDk. El puerto COM ("MediaTek USB Port (COMn)") es la
// alternativa que no toca el driver USB: el mismo protocolo BROM
// por el puerto serie, como el SerialClass de mtkclient.
//
// Referencia (leída, no copiada: implementación propia):
// mtkclient/Library/Connection/seriallib.py (SerialClass) y
// mtkclient/Library/Port.py (run_serial_handshake,
// serial_handshake). Lo que se tomó de ahí, hecho del protocolo:
// - Apertura a 115200 baudios, 8 bits, sin paridad, 1 bit de stop,
//   sin control de flujo (xonxoff/dsrdtr/rtscts a False) y sin
//   tocar RTS/DTR. El SET_LINE_CODING a 921600 + RTS de
//   run_handshake es solo del camino USB; por serie mtkclient no
//   lo hace: la velocidad se queda en 115200.
// - Handshake: los mismos 4 bytes A0 0A 50 05, de uno en uno, con
//   su eco invertido 5F F5 AF FA. Pero el timeout por byte es de
//   20 ms (no 500 ms como en USB) y, si un eco no coincide, el
//   intento vuelve al primer byte (i = 0) en vez de fallar; el
//   bucle exterior reintenta con 0,1 s de pausa (init() lo llama
//   con maxtries=100).
// - Escritura en trozos de 512 bytes (pktsize y
//   get_write_packetsize = 0x200), con flush y 5 ms de pausa tras
//   cada escritura.
// - Detección de puertos: cualquier ttyUSB/ttyACM, o VID en la
//   configuración y PID en la lista de ese VID (detectdevices).
//   Aquí la puntuación sigue el estilo de find_samsung_ports
//   (samsung/frp/mod.rs): VID MediaTek y/o descripción.
// - El resto del protocolo es idéntico al USB: mtkclient usa la
//   misma abstracción (usbread/usbwrite, echo, mtk_cmd) para los
//   dos transportes, así que GET_HW_CODE, SEND_DA, JUMP_DA y demás
//   no cambian. Por eso el protocolo vive una sola vez en
//   BromProto (mtk/mod.rs) sobre el trait BromTransport, y
//   este fichero solo aporta el transporte serie (SerialChannel)
//   y la sesión (BromSerialSession).
//
// Diferencias honestas frente a mtkclient:
// - Tope de seguridad: un intento de handshake serie se corta a
//   los 64 bytes de sync (16 reinicios). mtkclient no tiene tope:
//   si el equipo emitiese basura sin parar, su bucle no saldría
//   del intento hasta que una lectura agotase los 20 ms. Aquí el
//   intento falla y pasa al siguiente.
// - La escritura no reintenta 3 veces como SerialClass.write:
//   write_all ya escribe hasta completar o fallar, y un error de
//   E/S se devuelve tal cual.
// - El cambio de velocidad del DA (SerialClass.change_baud:
//   0xD2 0x02 0x01 y luego 460800) NO está implementado: es un
//   paso del protocolo del DA, no del BROM, y necesita el DA ya
//   corriendo. Por serie el DA se sube a 115200: unos 11,5 KB/s,
//   o sea ~18 s por cada 200 KB de DA (más 5 ms por trozo de
//   512 bytes, ~10 s por MB). Lento, pero es lo que hay a 115200.
//
// Límites:
// - Sin SLA/DAA: cero código de eso, como siempre. Si el target
//   config dice SLA o DAA, send_da() devuelve el error de siempre.
// - El modo (BROM/Preloader) sale del PID del puerto. Si el
//   puerto se identificó solo por la descripción, el modo es
//   BROM por defecto y se puede corregir con set_command_echo().
// - Eco de comandos, VERIFICADO en hardware (MT6765 por COM23,
//   2026-11-23): por serie el equipo ecoa cada opcode en BROM y
//   en Preloader, como esperan mtkclient (Port.mtk_cmd / Port.echo)
//   y Penumbra (PlProtocol::echo) sin distinguir modo ni
//   transporte. Por eso la sesión serie lleva command_echo = true
//   siempre. La regla vieja ("BROM no ecoa", verificada en MT6789
//   y en da-boot) vale SOLO para USB. Sin consumir el eco, el
//   primer byte leído es el opcode y todo sale desplazado: el log
//   real leyó hw code 0xFD07 en vez de 0x0766 y ME ID con longitud
//   15007744. Excepción: GET_BROM_VER (0xFF) y GET_PRELOADER_VER
//   (0xFE) no ecoan en ningún transporte ni modo (su único byte de
//   respuesta es la versión); BromProto los lee sin consumir eco.
//
// Flujo (el llamador lo encadena):
// 1. BromSerialSession::open() (o open_named) con el equipo ya en
//    modo BROM/Preloader y su puerto COM visible. Si hay varios
//    puertos MediaTek, se devuelve un error y hay que elegir por
//    nombre: nunca se toma el primero de la lista.
// 2. handshake() (100 intentos por defecto, 20 ms por byte).
// 3. chip_info(), target_config(), me_id(), read32(), send_da(),
//    jump_da(), como en BromSession.
// 4. Tras jump_da(), into_channel() entrega el canal como
//    MtkChannel::Serial, para seguir con la DA por serie.

use std::io::{Read, Write};
use std::time::Duration;

use crate::core::bulk_channel::{io_err, serial_err, ChannelError, DEFAULT_TIMEOUT};
use crate::core::usb_monitor::{is_phone_serial_port, DeviceMode};

use super::{
    BromMode, BromProto, BromTransport, ChipInfo, HandshakeConfig, MtkChannel, MtkInfoSession,
    TargetConfig, MTK_BROM_PIDS, MTK_PRELOADER_PIDS, MTK_VENDOR_ID,
};

/// Baud del puerto serie BROM/Preloader, como mtkclient
/// (SerialClass.connect: baudrate=115200).
pub const SERIAL_BAUD_RATE: u32 = 115_200;
/// Timeout del puerto al abrirlo. mtkclient abre pyserial con
/// timeout=500 (segundos) pero cada lectura fija su propio
/// timeout; aquí el timeout por defecto es el del proyecto
/// (5 s) y cada read_exact_timeout fija el suyo.
pub const SERIAL_PORT_TIMEOUT: Duration = DEFAULT_TIMEOUT;
/// Timeout por byte del handshake serie, como mtkclient
/// (run_serial_handshake: ep_in(1, timeout=20)).
pub const SERIAL_HANDSHAKE_BYTE_TIMEOUT: Duration = Duration::from_millis(20);
/// Intentos del handshake serie por defecto, como mtkclient
/// (MtkPreloader.init llama a serial_handshake(maxtries=100)).
/// Cada intento fallido es rápido (~0,1-0,5 s), así que 100
/// intentos son del orden de 15-50 s: hay que lanzar el handshake
/// justo al conectar o encender el equipo, como en USB.
pub const SERIAL_HANDSHAKE_ATTEMPTS: u32 = 100;
/// Tope de bytes de sync por intento de handshake (ver cabecera).
pub const SERIAL_HANDSHAKE_MAX_BYTES_PER_ATTEMPT: usize = 64;
/// Pausa entre intentos del handshake, como mtkclient
/// (serial_handshake: time.sleep(0.1)).
pub const SERIAL_RETRY_DELAY: Duration = Duration::from_millis(100);
/// Trozo de escritura serie, como mtkclient (pktsize = 512 y
/// get_write_packetsize = 0x200).
pub const SERIAL_WRITE_CHUNK: usize = 512;
/// Pausa tras cada escritura, como mtkclient (write: flush y
/// time.sleep(0.005)). Da aire al receptor UART del equipo entre
/// trozos; a 115200 un trozo de 512 bytes ya tarda ~44 ms en
/// salir, así que el coste es pequeño.
pub const SERIAL_WRITE_SETTLE_DELAY: Duration = Duration::from_millis(5);

/// Un puerto serie candidato a puerto BROM/Preloader de MediaTek.
#[derive(Debug, Clone)]
pub struct BromSerialCandidate {
    /// Nombre del puerto (COM3, /dev/ttyUSB0, ...).
    pub port_name: String,
    /// VID USB, si el sistema lo informa.
    pub vid: Option<u16>,
    /// PID USB, si el sistema lo informa.
    pub pid: Option<u16>,
    /// Fabricante, si el sistema lo informa.
    pub manufacturer: Option<String>,
    /// Producto, si el sistema lo informa.
    pub product: Option<String>,
    /// Puntuación de la identificación (ver `score_mtk_port`).
    pub score: u8,
    /// Modo según el PID, si es uno conocido de MediaTek.
    pub mode: Option<BromMode>,
}

impl BromSerialCandidate {
    /// Una línea legible para elegir el puerto a mano.
    pub fn display(&self) -> String {
        let mut out = self.port_name.clone();
        if let (Some(vid), Some(pid)) = (self.vid, self.pid) {
            out.push_str(&format!(" ({vid:04x}:{pid:04x})"));
        }
        let mut description = String::new();
        if let Some(manufacturer) = &self.manufacturer {
            description.push_str(manufacturer);
        }
        if let Some(product) = &self.product {
            if !description.is_empty() {
                description.push(' ');
            }
            description.push_str(product);
        }
        if !description.is_empty() {
            out.push_str(&format!(" {description}"));
        }
        if let Some(mode) = self.mode {
            out.push_str(&format!(" [{mode}]"));
        }
        out
    }
}

/// Puntuación de un puerto como BROM/Preloader de MediaTek, con
/// el estilo de find_samsung_ports: +2 por VID MediaTek (0x0e8d),
/// +2 si el PID es de BROM o +1 si es de Preloader (solo con el
/// VID: un PID 0x0003 de otro fabricante no puntúa), +1 si la
/// descripción dice "mediatek" y +1 si dice "usb port", "vcom",
/// "preloader" o "brom". Solo los puertos con 2 o más puntos son
/// candidatos: el VID solo ya basta, y un puerto sin VID también
/// vale si su descripción dice "MediaTek" y "USB Port".
fn score_mtk_port(info: &serialport::SerialPortInfo) -> u8 {
    let mut score = 0u8;
    if let serialport::SerialPortType::UsbPort(usb) = &info.port_type {
        if usb.vid == MTK_VENDOR_ID {
            score += 2;
            if MTK_BROM_PIDS.contains(&usb.pid) {
                score += 2;
            } else if MTK_PRELOADER_PIDS.contains(&usb.pid) {
                score += 1;
            }
        }
        let mut description = String::new();
        if let Some(manufacturer) = &usb.manufacturer {
            description.push_str(manufacturer);
            description.push(' ');
        }
        if let Some(product) = &usb.product {
            description.push_str(product);
        }
        let description = description.to_lowercase();
        if description.contains("mediatek") {
            score += 1;
        }
        if description.contains("usb port")
            || description.contains("vcom")
            || description.contains("preloader")
            || description.contains("brom")
        {
            score += 1;
        }
    }
    score
}

fn candidate_from(info: &serialport::SerialPortInfo, score: u8) -> BromSerialCandidate {
    let (vid, pid, manufacturer, product, mode) =
        if let serialport::SerialPortType::UsbPort(usb) = &info.port_type {
            (
                Some(usb.vid),
                Some(usb.pid),
                usb.manufacturer.clone(),
                usb.product.clone(),
                BromMode::from_pid(usb.pid),
            )
        } else {
            (None, None, None, None, None)
        };
    BromSerialCandidate {
        port_name: info.port_name.clone(),
        vid,
        pid,
        manufacturer,
        product,
        score,
        mode,
    }
}

/// Lista los puertos serie que parecen el puerto BROM/Preloader
/// de un MediaTek, ordenados por puntuación. Vacío si no hay
/// ninguno: el equipo tiene que estar ya en modo BROM o
/// Preloader y su puerto COM visible en el sistema.
pub fn find_mediatek_serial_ports() -> Result<Vec<BromSerialCandidate>, ChannelError> {
    let ports = serialport::available_ports().map_err(serial_err)?;
    let mut candidates: Vec<BromSerialCandidate> = ports
        .iter()
        .filter(|info| is_phone_serial_port(info))
        .filter_map(|info| {
            let score = score_mtk_port(info);
            if score >= 2 {
                Some(candidate_from(info, score))
            } else {
                None
            }
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.port_name.cmp(&b.port_name))
    });
    Ok(candidates)
}

/// Canal serie para BROM/Preloader: un puerto COM abierto a
/// 115200 8N1, sin control de flujo.
///
/// Implementa BromTransport para que el protocolo (BromProto)
/// sea el mismo que por USB:
/// - La lectura es un flujo de bytes, no paquetes: read_exact
///   acumula lecturas parciales hasta completar lo pedido o
///   agotar el timeout, y un timeout con datos a medias es un
///   "short read", como en BulkChannel.
/// - write_zlp no hace nada: en serie no hay paquetes que
///   delimitar (mtkclient escribe un búfer vacío y sigue).
/// - El timeout de escritura no se puede aplicar por operación
///   con serialport: la escritura de pocos bytes a 115200 tarda
///   décimas de milisegundo, y el timeout que protege cada paso
///   es el de lectura. Se documenta aquí en vez de fingir que
///   se aplica.
// Canal serie del BROM: el nombre del puerto se conserva como parte del estado del canal.
#[allow(dead_code)]
pub struct SerialChannel {
    port: Box<dyn serialport::SerialPort>,
    port_name: String,
    /// Timeout de lectura vigente en el puerto.
    timeout: Duration,
}

impl SerialChannel {
    /// Abre el puerto a 115200 8N1 sin control de flujo, con el
    /// timeout por defecto, y limpia el buffer de entrada (el
    /// equipo puede tener bytes viejos de una sesión anterior).
    /// No toca RTS/DTR: mtkclient abre el puerto serie sin
    /// control de flujo ni líneas de control.
    pub fn open(name: &str) -> Result<Self, ChannelError> {
        let port = serialport::new(name, SERIAL_BAUD_RATE)
            .timeout(SERIAL_PORT_TIMEOUT)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .open()
            .map_err(serial_err)?;
        // Limpieza best-effort: si falla no se aborta, el primer
        // comando dirá si el canal está sano.
        let _ = port.clear(serialport::ClearBuffer::Input);
        Ok(Self {
            port,
            port_name: name.to_string(),
            timeout: SERIAL_PORT_TIMEOUT,
        })
    }

    /// Nombre del puerto abierto.
// Nombre del puerto abierto: se conserva para diagnóstico.
#[allow(dead_code)]
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// Lee hasta completar `needed` bytes con el timeout ya
    /// fijado en el puerto. Una lectura parcial seguida de
    /// silencio (timeout) o de fin de flujo corta la espera y
    /// se informa como lectura corta, como en BulkChannel.
    fn read_loop(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::with_capacity(needed);
        let mut chunk = [0u8; SERIAL_WRITE_CHUNK];
        while out.len() < needed {
            let want = (needed - out.len()).min(chunk.len());
            match self.port.read(&mut chunk[..want]) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => break,
                Err(error) => return Err(io_err(error)),
            }
        }
        if out.len() < needed {
            return Err(ChannelError::Protocol(format!(
                "short read: got {} of {} bytes",
                out.len(),
                needed
            )));
        }
        Ok(out)
    }
}

impl BromTransport for SerialChannel {
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        self.write_timeout(data, DEFAULT_TIMEOUT)
    }

    fn write_timeout(&mut self, data: &[u8], _timeout: Duration) -> Result<(), ChannelError> {
        // Trozos de 512 bytes con flush y 5 ms de pausa, como
        // mtkclient (SerialClass.write). El timeout no se aplica
        // a la escritura en sí (ver la doc del struct).
        for chunk in data.chunks(SERIAL_WRITE_CHUNK) {
            self.port.write_all(chunk).map_err(io_err)?;
            self.port.flush().map_err(io_err)?;
            std::thread::sleep(SERIAL_WRITE_SETTLE_DELAY);
        }
        Ok(())
    }

    fn write_zlp(&mut self) -> Result<(), ChannelError> {
        Ok(())
    }

    fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        self.read_exact_timeout(needed, self.timeout)
    }

    fn read_exact_timeout(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        if needed == 0 {
            return Ok(Vec::new());
        }
        let previous = self.timeout;
        let _ = self.port.set_timeout(timeout);
        self.timeout = timeout;
        let outcome = self.read_loop(needed);
        // Se restaura el timeout anterior best-effort: si falla,
        // el puerto está tocado y la siguiente operación lo dirá.
        let _ = self.port.set_timeout(previous);
        self.timeout = previous;
        outcome
    }

    fn max_packet_size(&self) -> usize {
        SERIAL_WRITE_CHUNK
    }
}

/// Sesión con un equipo MediaTek en BROM o Preloader por puerto
/// serie. El puerto se cierra solo al soltar la sesión (RAII de
/// serialport). El protocolo es el mismo que BromSession (USB):
/// los comandos delegan en BromProto con los parámetros serie
/// (handshake de 20 ms por byte, con reinicio al fallar un eco).
pub struct BromSerialSession {
    channel: SerialChannel,
    port_name: String,
    mode: BromMode,
    /// Por serie el equipo ecoa cada opcode, en BROM y en
    /// Preloader (verificado en hardware; ver la nota del eco en
    /// la cabecera). Se puede cambiar con set_command_echo().
    command_echo: bool,
}

// Sesión BROM por serie: métodos de la superficie del protocolo.
#[allow(dead_code)]
impl BromSerialSession {
    /// Abre el puerto serie con el modo indicado.
    fn open_with_mode(name: &str, mode: BromMode) -> Result<Self, ChannelError> {
        let channel = SerialChannel::open(name)?;
        // Por serie el equipo ecoa cada opcode, en BROM y en
        // Preloader (verificado en MT6765 por COM23, 2026-11-23;
        // ver la nota del eco en la cabecera). Distinto de USB,
        // donde el BROM no ecoa. Se puede cambiar a mano con
        // set_command_echo() si un chip se comporta distinto.
        let command_echo = true;
        Ok(Self {
            channel,
            port_name: name.to_string(),
            mode,
            command_echo,
        })
    }

    /// Abre el puerto serie MediaTek si hay exactamente uno. Con
    /// cero candidatos devuelve NotFound (con los puertos
    /// disponibles listados); con varios devuelve un error que
    /// los lista para elegir por nombre. Nunca toma el primero
    /// de la lista a ciegas.
    pub fn open() -> Result<Self, ChannelError> {
        let candidates = find_mediatek_serial_ports()?;
        match candidates.len() {
            0 => {
                let all = serialport::available_ports().map_err(serial_err)?;
                let names: Vec<String> = all
                    .iter()
                    .filter(|info| is_phone_serial_port(info))
                    .map(|info| info.port_name.clone())
                    .collect();
                let available = if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                };
                Err(ChannelError::NotFound(format!(
                    "no MediaTek BROM/Preloader serial port found (available: {available}); \
                     the device must already expose its MediaTek USB Port (COM) in BROM or Preloader mode"
                )))
            }
            1 => {
                let mode = candidates[0].mode.unwrap_or(BromMode::Brom);
                let port_name = candidates[0].port_name.clone();
                Self::open_with_mode(&port_name, mode)
            }
            _ => {
                let names: Vec<String> = candidates
                    .iter()
                    .map(BromSerialCandidate::display)
                    .collect();
                Err(ChannelError::Protocol(format!(
                    "several MediaTek serial ports found, choose one by name: {}",
                    names.join("; ")
                )))
            }
        }
    }

    /// Abre el puerto por nombre, pero solo si está entre los
    /// candidatos a puerto BROM/Preloader de MediaTek. Si el
    /// nombre no existe, NotFound; si existe pero no parece un
    /// puerto MediaTek, WrongMode (usa `open_named_unchecked`
    /// solo si sabes lo que haces).
    pub fn open_named(name: &str) -> Result<Self, ChannelError> {
        let candidates = find_mediatek_serial_ports()?;
        if let Some(candidate) = candidates
            .iter()
            .find(|candidate| candidate.port_name.eq_ignore_ascii_case(name))
        {
            let mode = candidate.mode.unwrap_or(BromMode::Brom);
            let port_name = candidate.port_name.clone();
            return Self::open_with_mode(&port_name, mode);
        }
        let all = serialport::available_ports().map_err(serial_err)?;
        if all
            .iter()
            .any(|info| info.port_name.eq_ignore_ascii_case(name))
        {
            Err(ChannelError::WrongMode(format!(
                "serial port {name} exists but does not look like a MediaTek BROM/Preloader port; \
                 use open_named_unchecked only if you are sure"
            )))
        } else {
            Err(ChannelError::NotFound(format!(
                "serial port {name} not found"
            )))
        }
    }

    /// Abre el puerto por nombre sin comprobar que sea un puerto
    /// MediaTek. Solo para drivers que no informan VID ni
    /// descripción, y para probar con un puerto virtual (par
    /// COM de com0com con un respondedor falso): el llamador
    /// asume la responsabilidad de no mandar comandos BROM a un
    /// puerto que no sea el del equipo. El modo es BROM por
    /// defecto; el eco de comandos va siempre activado en serie.
    pub fn open_named_unchecked(name: &str) -> Result<Self, ChannelError> {
        Self::open_with_mode(name, BromMode::Brom)
    }

    /// Nombre del puerto abierto.
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    pub fn mode(&self) -> BromMode {
        self.mode
    }

    /// Cambia el comportamiento del eco de comandos. Es una
    /// válvula de escape para un chip que ecoe (o no ecoe)
    /// distinto de lo esperado: el primer comando fallaría con
    /// echo mismatch y aquí se corrige. Por serie el eco va
    /// activado por defecto (verificado en hardware).
    pub fn set_command_echo(&mut self, echo: bool) {
        self.command_echo = echo;
    }

    pub fn display(&self) -> String {
        format!(
            "MediaTek {} on {} (serial, {} baud 8N1)",
            self.mode, self.port_name, SERIAL_BAUD_RATE
        )
    }

    /// El protocolo sobre este canal, con el eco de comandos de
    /// esta sesión. Todos los comandos de abajo delegan aquí.
    fn proto(&mut self) -> BromProto<'_> {
        BromProto::new(&mut self.channel, self.command_echo)
    }

    /// Entrega el canal serie de esta sesión, para seguir hablando
    /// con el equipo tras jump_da(): el DA corre en el equipo y
    /// habla por el mismo puerto. Consume la sesión. El canal sale
    /// como MtkChannel::Serial, así que alimenta a DaSession igual
    /// que los de USB.
    pub fn into_channel(self) -> MtkChannel {
        MtkChannel::Serial(self.channel)
    }

    /// Handshake de sincronización con los reintentos habituales
    /// (100 intentos, 20 ms por byte, reinicio al fallar un eco,
    /// 0,1 s entre intentos), como mtkclient. Hay que lanzarlo
    /// justo al conectar o encender el equipo.
    pub fn handshake(&mut self) -> Result<(), ChannelError> {
        self.handshake_with_attempts(SERIAL_HANDSHAKE_ATTEMPTS)
    }

    /// El handshake, con el número de intentos que se pida.
    pub fn handshake_with_attempts(&mut self, attempts: u32) -> Result<(), ChannelError> {
        self.proto().handshake_with_attempts(HandshakeConfig {
            attempts,
            byte_timeout: SERIAL_HANDSHAKE_BYTE_TIMEOUT,
            restart_on_mismatch: true,
            retry_delay: SERIAL_RETRY_DELAY,
            max_bytes_per_attempt: SERIAL_HANDSHAKE_MAX_BYTES_PER_ATTEMPT,
        })?;
        // Drenaje tras el sync, como Penumbra (ba90a8c "core:
        // Drain port during pl handshake on echo"): si el equipo
        // ya estaba sincronizado puede quedar un byte viejo en el
        // buffer (p. ej. un 0xA0) que contaminaría el primer
        // comando. Best-effort y con tope: si el buffer está
        // limpio, la primera lectura agota el timeout (20 ms) y
        // se sale. Solo serie: el handshake USB no se toca.
        for _ in 0..16 {
            match self
                .channel
                .read_exact_timeout(1, Duration::from_millis(20))
            {
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        Ok(())
    }

    /// HW code del chip (GET_HW_CODE 0xFD). Respuesta: hwcode u16
    /// + segunda palabra u16, ambas big-endian.
    pub fn hw_code(&mut self) -> Result<u16, ChannelError> {
        self.proto().hw_code()
    }

    /// HW subcode, HW version y SW version (GET_HW_SW_VER 0xFC).
    pub fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
        self.proto().hw_sw_ver()
    }

    /// Identificación completa: HW code, versiones y, si el equipo
    /// las da, target config y versiones del BROM/Preloader.
    pub fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        self.proto().chip_info()
    }

    /// Target config (GET_TARGET_CONFIG 0xD8): u32 big-endian con los
    /// bits SBC/SLA/DAA + status u16 que debe ser 0.
    pub fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        self.proto().target_config()
    }

    /// ME ID (GET_ME_ID 0xE1): longitud u32 big-endian, N bytes de
    /// identificador y status u16 que debe ser 0. Solo en equipos
    /// modernos; en legacy no existe.
    pub fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.proto().me_id()
    }

    /// SOC ID (GET_SOC_ID 0xE7): longitud u32 big-endian, 32 bytes
    /// de identificador y status u16 que debe ser 0.
    pub fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
        self.proto().soc_id()
    }

    /// Versión del BROM (GET_BROM_VER 0xFF): 1 byte. Si devuelve
    /// 0xFF, el equipo está en modo Preloader, no BROM.
    pub fn brom_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().brom_version()
    }

    /// Versión del Preloader (GET_PRELOADER_VER 0xFE): 1 byte. Si
    /// devuelve 0xFE, el equipo está en modo BROM, no Preloader.
    pub fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().preloader_version()
    }

    /// Lee dwords de 32 bits de la memoria del equipo (READ32 0xD1):
    /// dirección y cantidad como u32 big-endian, y devuelve los
    /// valores como u32 big-endian.
    /// TODO: verificar en hardware que los parámetros no llevan eco
    /// y que no hay status final; las fuentes consultadas no lo
    /// dicen y aquí se asume el flujo mínimo (da-boot).
    pub fn read32(&mut self, address: u32, dwords: u32) -> Result<Vec<u32>, ChannelError> {
        self.proto().read32(address, dwords)
    }

    /// Sube un Download Agent (SEND_DA 0xD7). Mismo flujo que por
    /// USB (dirección/tamaño/sig_len con eco, status, datos en
    /// trozos de 512 bytes, checksum XOR y verificación de la
    /// respuesta del equipo), pero a 115200 baudios: lento
    /// (~11,5 KB/s). Si el equipo tiene SLA/DAA, la subida se
    /// rechaza con el status 0x1D0D; quien llama puede leer antes
    /// el target_config() para avisar sin subir nada.
    pub fn send_da(&mut self, address: u32, da: &[u8], sig_len: u32) -> Result<(), ChannelError> {
        self.proto().send_da(address, da, sig_len)
    }

    /// Envía el archivo de autenticación (SEND_AUTH 0xE2).
    /// Debe llamarse ANTES de send_da() si el target_config
    /// tiene DAA activo.
    pub fn send_auth(&mut self, auth_data: &[u8]) -> Result<(), ChannelError> {
        self.proto().send_auth(auth_data)
    }

    /// Salta a ejecutar el DA subido (JUMP_DA 0xD5): dirección BE
    /// u32 con eco + status u16. Tras esto el equipo ya no habla el
    /// protocolo BROM: habla el protocolo del DA. El canal serie se
    /// entrega con into_channel().
    pub fn jump_da(&mut self, address: u32) -> Result<(), ChannelError> {
        self.proto().jump_da(address)
    }
}

impl MtkInfoSession for BromSerialSession {
    fn device_mode(&self) -> DeviceMode {
        match self.mode() {
            BromMode::Brom => DeviceMode::Brom,
            BromMode::Preloader => DeviceMode::Preloader,
        }
    }

    fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        self.proto().chip_info()
    }

    fn hw_code(&mut self) -> Result<u16, ChannelError> {
        self.proto().hw_code()
    }

    fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
        self.proto().hw_sw_ver()
    }

    fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        self.proto().target_config()
    }

    fn brom_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().brom_version()
    }

    fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().preloader_version()
    }

    fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.proto().me_id()
    }

    fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
        self.proto().soc_id()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Info de puerto USB sintética, para probar la puntuación
    /// sin hardware.
    fn usb_info(
        port_name: &str,
        vid: u16,
        pid: u16,
        manufacturer: Option<&str>,
        product: Option<&str>,
    ) -> serialport::SerialPortInfo {
        serialport::SerialPortInfo {
            port_name: port_name.to_string(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid,
                pid,
                serial_number: None,
                manufacturer: manufacturer.map(str::to_string),
                product: product.map(str::to_string),
            }),
        }
    }

    #[test]
    fn brom_pid_scores_highest_and_sets_brom_mode() {
        let info = usb_info(
            "COM3",
            MTK_VENDOR_ID,
            0x0003,
            Some("MediaTek"),
            Some("USB Port"),
        );
        assert_eq!(score_mtk_port(&info), 6);
        let candidate = candidate_from(&info, score_mtk_port(&info));
        assert_eq!(candidate.mode, Some(BromMode::Brom));
    }

    #[test]
    fn preloader_pid_scores_lower_than_brom() {
        let info = usb_info(
            "COM4",
            MTK_VENDOR_ID,
            0x2000,
            Some("MediaTek"),
            Some("USB Port"),
        );
        assert_eq!(score_mtk_port(&info), 5);
        let candidate = candidate_from(&info, score_mtk_port(&info));
        assert_eq!(candidate.mode, Some(BromMode::Preloader));
    }

    #[test]
    fn vid_alone_is_enough() {
        let info = usb_info("COM5", MTK_VENDOR_ID, 0x9999, None, None);
        assert_eq!(score_mtk_port(&info), 2);
        let candidate = candidate_from(&info, score_mtk_port(&info));
        assert_eq!(candidate.mode, None);
    }

    #[test]
    fn description_without_vid_is_enough() {
        let info = usb_info(
            "COM6",
            0x1234,
            0x5678,
            Some("MediaTek Inc."),
            Some("USB Port"),
        );
        assert_eq!(score_mtk_port(&info), 2);
    }

    #[test]
    fn other_vendors_pid_does_not_score() {
        // PID 0x0003 de otro fabricante: sin VID MediaTek y sin
        // descripción, no es candidato.
        let info = usb_info("COM7", 0x1234, 0x0003, None, None);
        assert_eq!(score_mtk_port(&info), 0);
    }

    #[test]
    fn unknown_port_type_scores_zero() {
        let info = serialport::SerialPortInfo {
            port_name: "COM8".to_string(),
            port_type: serialport::SerialPortType::Unknown,
        };
        assert_eq!(score_mtk_port(&info), 0);
    }
}
