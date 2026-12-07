// Transporte bulk local de Samsung.
//
// La apertura ya no vive aquí: BulkTransport abre con
// BulkChannel::open_interface_matching() (core/bulk_channel.rs),
// que implementa los mismos 4 pasos que tenía este archivo
// (configuración activa, resumen sin abrir, descriptor de la
// interfaz reclamada y pares habituales). Lo que queda aquí es
// solo lo propio de Samsung, que BulkChannel no cubre:
// - read_exact salta paquetes vacíos (ZLP): algunos equipos
//   mandan uno antes de la respuesta (hasta 10 seguidos).
// - zlp_enabled: tras una escritura de datos MTP cuya longitud
//   total es múltiplo del paquete, se cierra con ZLP (libmtp).
// - zlp_after_commands: tras cada caja de comando Odin de 1024
//   bytes, un paquete vacío (solo algunos equipos lo piden).
// ODIN_EMPTY_PACKET_TIMEOUT vive aquí porque MTP y Odin lo usan:
// MTP cierra con ZLP tras un múltiplo del paquete y Odin lo usa
// para drenar paquetes vacíos.
//
// Además viven aquí el trait OdinTransport (la interfaz común
// del protocolo Odin: bulk USB o serie) y SerialTransport, el
// camino serie por el COM que Windows expone en Download Mode
// (ver su documentación: brokkr-flash corre todo Odin por ese
// COM como stream, sin WinUSB).

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use nusb::DeviceInfo;

use crate::core::bulk_channel::{io_err, serial_err, BulkChannel, ChannelError};

use super::frp::{find_samsung_ports, SerialCandidate};

/// Tiempo de espera de un paquete vacío de drenaje (100 ms, samloader).
pub(crate) const ODIN_EMPTY_PACKET_TIMEOUT: Duration = Duration::from_millis(100);

/// Baudios del puerto serie Odin, como brokkr-flash
/// (usbfs_device.cpp: DCB a CBR_115200) y como mtk/brom_serial.rs.
/// Es solo line coding: por debajo es USB CDC ACM bulk, así que
/// NO limita el tamaño de los trozos (ver SerialTransport).
pub(crate) const SERIAL_BAUD_RATE: u32 = 115_200;
/// Timeout por lectura del puerto serie al abrirlo (100 ms).
/// Es el tope de CADA read(), no del total: read_exact y
/// read_packet aplican su propio deadline con Instant (ver
/// SerialTransport). No se puede reajustar por operación a
/// través de Box<dyn SerialStream> (el blanket impl impide
/// exponer set_timeout del puerto real), así que el puerto nace
/// con este valor fijo y el deadline del bucle hace el resto;
/// el peor exceso sobre el timeout pedido es una lectura (100 ms).
pub(crate) const SERIAL_READ_TIMEOUT: Duration = Duration::from_millis(100);
/// Tamaño de paquete que anuncia el transporte serie (512).
/// No es un límite del COM (brokkr-flash Windows: el chunking
/// de UsbFsConnection es un hint que nace en 1 MiB y
/// setup_transfer_options lo pone al packet_size negociado;
/// has_packet_size_limit() es false en Windows): 512 solo
/// alimenta el cálculo del ZLP tras las cajas de comando
/// (1024 % 512 == 0) y el tamaño de los trozos de read_exact.
pub(crate) const SERIAL_MAX_PACKET_SIZE: usize = 512;
/// Tamaño del búfer de CADA read() serie (64): read_packet
/// acumula varias lecturas hasta vaciar la respuesta, así que
/// NO es un tope de lo que devuelve (una DVIF de 183 B llega
/// entera). Solo alimenta el tamaño del búfer por lectura.
pub(crate) const SERIAL_READ_PACKET_MAX: usize = 64;

// =====================================================================
// Transporte bulk local de Samsung (sobre core/bulk_channel.rs)
// =====================================================================

/// Qué interfaz buscar al abrir el transporte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportKind {
    Mtp,
    Odin,
}

impl TransportKind {
    /// Etiqueta para errores.
    fn label(&self) -> &'static str {
        match self {
            TransportKind::Mtp => "MTP",
            TransportKind::Odin => "Odin",
        }
    }

    /// True si esta interfaz es la del transporte buscado.
    /// MTP: clase 0x06 Still Image, subclase 0x01, protocolo 0x01
    /// (algunos equipos usan 0x06 con otra subclase: se acepta).
    /// Odin: clase 0x0A CDC Data (cualquier subclase/protocolo).
    fn matches(&self, class: u8, subclass: u8, protocol: u8) -> bool {
        match self {
            TransportKind::Mtp => class == 0x06 && (subclass, protocol) == (0x01, 0x01),
            TransportKind::Odin => class == 0x0a,
        }
    }

    /// Respaldo para MTP: cualquier interfaz de clase 0x06.
    /// Para Odin no hay respaldo: 0x0A es también el puerto serie
    /// CDC de otros equipos, y no se puede distinguir por clase.
    fn matches_fallback(&self, class: u8, _subclass: u8, _protocol: u8) -> bool {
        match self {
            TransportKind::Mtp => class == 0x06,
            TransportKind::Odin => false,
        }
    }
}

/// Canal bulk (IN + OUT) de una interfaz MTP u Odin, sobre
/// BulkChannel. Los bytes sobrantes de una transferencia quedan
/// guardados para la próxima lectura (en el canal).
// Canal bulk Samsung (MTP/Odin): las direcciones de endpoint se conservan como parte del estado del transporte.
#[allow(dead_code)]
pub(crate) struct BulkTransport {
    channel: BulkChannel,
    pub in_address: u8,
    pub out_address: u8,
    pub max_packet_size: usize,
    /// Si es true, tras cada escritura cuya longitud es múltiplo exacto
    /// de max_packet_size se intenta un paquete vacío (ZLP). Si el ZLP
    /// falla, se desactiva para el resto de la sesión. Solo se usa en
    /// MTP (libmtp lo hace); en Odin los trozos van sin ZLP y las cajas
    /// de comando lo controlan con zlp_after_commands.
    pub(crate) zlp_enabled: bool,
    /// Solo Odin: si es true, tras cada caja de comando de 1024 bytes
    /// se envía un paquete vacío. Por defecto false: samloader solo lo
    /// hace en algunos equipos ("Gadget Serial", p. ej. S10).
    zlp_after_commands: bool,
}

// Transporte bulk: métodos de protocolo (ZLP, lectura de paquete) que se conservan a propósito.
#[allow(dead_code)]
impl BulkTransport {
    /// Abre el transporte del tipo indicado, con los mismos 4 pasos que
    /// BulkChannel::open_interface(): configuración activa, resumen sin
    /// abrir, descriptor de la interfaz reclamada y pares habituales.
    /// MTP busca la terna exacta (0x06, 0x01, 0x01) con respaldo a
    /// cualquier clase 0x06; Odin busca cualquier interfaz 0x0A.
    pub(crate) fn open(info: &DeviceInfo, kind: TransportKind) -> Result<Self, ChannelError> {
        let channel = BulkChannel::open_interface_matching(
            info,
            &format!("no {} interface found", kind.label()),
            |class, subclass, protocol| kind.matches(class, subclass, protocol),
            |class, subclass, protocol| kind.matches_fallback(class, subclass, protocol),
        );
        let channel = match channel {
            Ok(channel) => channel,
            Err(error) => {
                #[cfg(windows)]
                if kind == TransportKind::Mtp
                    && error
                        .to_string()
                        .to_ascii_lowercase()
                        .contains("incompatible driver")
                {
                    return Err(ChannelError::Usb(format!(
                        "{error}; Windows has a non-WinUSB driver bound to this interface (commonly WPD/MTP). Raw MTP access needs WinUSB, but replacing the driver can disable normal Windows MTP file access; the error does not identify the exact installed driver"
                    )));
                }
                return Err(error);
            }
        };
        Ok(Self {
            in_address: channel.in_address,
            out_address: channel.out_address,
            max_packet_size: channel.max_packet_size,
            channel,
            zlp_enabled: true,
            zlp_after_commands: false,
        })
    }

    /// Activa o desactiva el paquete vacío tras las cajas de comando
    /// Odin (por defecto desactivado; activarlo solo en equipos que lo
    /// piden, como los "Gadget Serial" de samloader).
    pub(crate) fn set_zlp_after_commands(&mut self, enabled: bool) {
        self.zlp_after_commands = enabled;
    }

    pub(crate) fn zlp_after_commands(&self) -> bool {
        self.zlp_after_commands
    }

    /// Envía bytes por el endpoint bulk OUT.
    pub(crate) fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        self.channel.write_timeout(data, timeout)
    }

    /// Envía un paquete vacío (ZLP) por bulk OUT.
    pub(crate) fn write_empty(&mut self, timeout: Duration) -> Result<(), ChannelError> {
        self.channel.write_empty_timeout(timeout)
    }

    /// Lee un solo paquete bulk IN (como máximo max_packet_size bytes).
    /// Si quedan bytes pendientes de una lectura anterior, los devuelve.
    pub(crate) fn read_packet(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_packet_timeout(timeout)
    }

    /// Lee exactamente `needed` bytes, juntando varios paquetes si hace
    /// falta. Los paquetes vacíos (ZLP) se saltan: algunos equipos
    /// mandan uno antes de la respuesta. Si llegan más de 10 seguidos,
    /// se da por terminada la lectura con error de lectura corta.
    pub(crate) fn read_exact(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_exact_skip_empty(needed, timeout)
    }
}

// =====================================================================
// OdinTransport: la interfaz común del protocolo Odin
// =====================================================================
//
// El protocolo (odin.rs) solo habla con este trait: por debajo
// puede ir el bulk USB (BulkTransport) o el puerto serie
// (SerialTransport). MTP NO usa el trait: sigue llamando a los
// métodos inherentes de BulkTransport directamente.

/// Transporte por el que viajan los bytes del protocolo Odin.
/// Send a propósito: la sesión Odin guardada viaja entre el
/// hilo del job de lectura del PIT y el del job de escritura
/// (OdinSessionSlot, en odin.rs), así que el transporte tiene
/// que poder cruzar hilos. Los dos transportes reales lo son
/// (BulkTransport: nusb; SerialTransport: serialport, cuyo
/// trait SerialPort ya exige Send); los falsos de los tests
/// usan Arc<Mutex<...>> por lo mismo.
// Interfaz común de transporte Odin: se conserva para los transportes bulk y serie.
#[allow(dead_code)]
pub(crate) trait OdinTransport: Send {
    /// Envía bytes. En serie el timeout no se puede imponer por
    /// operación con serialport: se documenta en cada
    /// implementación en vez de fingir que se aplica.
    fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError>;
    /// Envía un paquete vacío. En serie es un no-op: no hay paquetes.
    fn write_empty(&mut self, timeout: Duration) -> Result<(), ChannelError>;
    /// Lee lo que llegó en una lectura (hasta el paquete máximo
    /// del transporte). En serie espera hasta `timeout` por el
    /// primer byte y devuelve lo disponible (vacío si no llegó
    /// nada: no es error, el que llama decide).
    fn read_packet(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError>;
    /// Lee exactamente `needed` bytes, acumulando lecturas
    /// parciales hasta completar o agotar el deadline total; si
    /// se agota, error de lectura corta ("short read: got X of
    /// Y bytes", como BulkChannel).
    fn read_exact(&mut self, needed: usize, timeout: Duration) -> Result<Vec<u8>, ChannelError>;
    /// True si tras cada caja de comando hay que mandar un
    /// paquete vacío (solo algunos equipos lo piden).
    fn zlp_after_commands(&self) -> bool;
    /// Activa o desactiva el paquete vacío tras las cajas de comando.
    fn set_zlp_after_commands(&mut self, enabled: bool);
    /// Reabre el transporte sin tocar la sesión Odin que corre
    /// encima: cierra el tubo y lo vuelve a abrir por el mismo
    /// nombre. La sesión vive en el bootloader, así que reabrir
    /// no requiere un nuevo handshake ODIN→LOKE. Devuelve true
    /// si el transporte se reabrió de verdad. El default es
    /// no-op (false): el transporte bulk USB no tiene un handle
    /// que muera en espera y su sesión no se guarda entre jobs.
    /// CONTRATO DE ORDEN (log 2026-11-20 13:06 UTC, A505G):
    /// la implementación DEBE soltar el handle viejo ANTES de
    /// abrir el nuevo. En Windows el COM es exclusivo
    /// (CreateFile con share mode 0): abrir el mismo puerto
    /// mientras nuestro propio proceso lo tiene abierto falla
    /// SIEMPRE con ERROR_ACCESS_DENIED, y la reapertura anterior
    /// hacía justo eso (abrir antes de soltar), así que fallaba
    /// el 100% de las veces por nuestro propio handle. Si la
    /// apertura nueva falla después de soltar el viejo, el
    /// transporte queda SIN puerto vivo (sesión muerta: hay que
    /// abrir una nueva con handshake) y el error debe decirlo.
    fn reopen(&mut self) -> Result<bool, ChannelError> {
        Ok(false)
    }
    /// Tamaño de paquete del transporte (bulk USB: el del
    /// endpoint; serie: 512, ver SERIAL_MAX_PACKET_SIZE).
    fn max_packet_size(&self) -> usize;
    /// Descripción legible para el registro ("USB bulk" o
    /// "serial COM6").
    fn description(&self) -> String;
}

impl OdinTransport for BulkTransport {
    fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        self.channel.write_timeout(data, timeout)
    }

    fn write_empty(&mut self, timeout: Duration) -> Result<(), ChannelError> {
        self.channel.write_empty_timeout(timeout)
    }

    fn read_packet(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_packet_timeout(timeout)
    }

    fn read_exact(&mut self, needed: usize, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_exact_skip_empty(needed, timeout)
    }

    fn zlp_after_commands(&self) -> bool {
        self.zlp_after_commands
    }

    fn set_zlp_after_commands(&mut self, enabled: bool) {
        self.zlp_after_commands = enabled;
    }

    fn max_packet_size(&self) -> usize {
        self.max_packet_size
    }

    fn description(&self) -> String {
        "USB bulk".to_string()
    }
}

// =====================================================================
// SerialTransport: Odin por el puerto COM (CDC ACM) de Download
// =====================================================================
//
// Por qué existe: en Windows, el equipo Samsung en Download
// expone una interfaz CDC ACM; Windows liga el driver Samsung
// y lo muestra como COM ("SAMSUNG Mobile USB Modem"). El bulk
// USB no puede reclamar esa interfaz ("incompatible driver" en
// el A505G). brokkr-flash prueba que TODO el protocolo Odin
// corre por ese COM como stream (CreateFile a 115200 8N1, sin
// WinUSB): su UsbFsDevice abre el COM con DCB 115200 8N1 y su
// UsbFsConnection hace ReadFile/WriteFile con reintentos.
//
// Verificación de brokkr (leído, no copiado): el camino COM SÍ
// trocea, pero no por un límite del COM: UsbFsConnection
// (usbfs_conn.cpp) parte cada send/recv por max_pack_size_, un
// hint que nace en 1 MiB (usbfs_conn.hpp) y que
// setup_transfer_options pone al packet_size negociado
// (cmd.cpp: solo lo guarda si es > 0). En Windows,
// UsbFsDevice::has_packet_size_limit() es false: no hay límite
// de paquete en el camino COM. El 115200 es solo line coding;
// por debajo es USB CDC ACM bulk, así que NO se capa el
// packet_size a 115200 baudios: los trozos del protocolo ya van
// por packet_size (128 KiB / 1 MiB) y una caja de 1024 bytes
// sale entera en un write_all.
//
// Convenciones copiadas de mtk/brom_serial.rs (SerialChannel):
// apertura a 115200 8N1 sin flujo, clear del buffer de entrada
// al abrir (best-effort), errores serial_err/io_err a
// ChannelError::Usb. Diferencias frente a ese patrón, propias
// del CDC ACM (no UART real):
// - La escritura es un write_all entero, sin troceado de 512
//   bytes ni pausas de 5 ms (eso es de mtkclient para UART
//   real; aquí el receptor es USB bulk).
// - El timeout de lectura del puerto es fijo (100 ms): cada
//   read() vuelve como mucho a los 100 ms y el deadline total
//   lo aplica el bucle con Instant (ver SERIAL_READ_TIMEOUT).

/// Un stream serie: cualquier cosa que se pueda leer y escribir.
/// Send a propósito, por lo mismo que OdinTransport: el
/// transporte serie cruza hilos dentro de la sesión guardada.
/// El blanket impl hace que los streams en memoria de los tests
/// encajen; el puerto real va envuelto en PortStream (abajo).
pub trait SerialStream: Read + Write + Send {}

impl<T: Read + Write + Send> SerialStream for T {}

/// Envoltorio del puerto serie real: serialport::SerialPort ya
/// es Read + Write, pero Box<dyn SerialPort> no se deja convertir
/// a Box<dyn SerialStream> por coerción (el blanket impl no se
/// aplica al objeto de trait en la coerción), así que se envuelve
/// en un newtype y el blanket impl lo cubre.
struct PortStream(Box<dyn serialport::SerialPort>);

impl Read for PortStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for PortStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Stream cerrado: lo que queda en el transporte serie si la
/// reapertura falla después de soltar el handle viejo (ver
/// reopen()). Cualquier lectura o escritura falla con
/// NotConnected ("serial port is closed") en vez de tocar un
/// handle muerto: la sesión quedó sin puerto y hay que abrir
/// una nueva con handshake.
struct ClosedSerialStream;

impl Read for ClosedSerialStream {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "serial port is closed",
        ))
    }
}

impl Write for ClosedSerialStream {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "serial port is closed",
        ))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "serial port is closed",
        ))
    }
}

/// Transporte Odin por puerto serie (COM), sobre un stream
/// serie. El protocolo es el mismo que por USB: la lectura es
/// un flujo de bytes, no paquetes.
pub(crate) struct SerialTransport {
    stream: Box<dyn SerialStream>,
    port_name: String,
    /// Solo Odin: si es true, tras cada caja de comando se pide
    /// un paquete vacío; en serie write_empty es no-op, así que
    /// el flag se guarda pero es inocuo.
    zlp_after_commands: bool,
}

// Transporte serie: construcción sobre stream abierto (tests) que se conserva a propósito.
#[allow(dead_code)]
impl SerialTransport {
    /// Abre el puerto a 115200 8N1 sin control de flujo, con el
    /// timeout de lectura fijo (100 ms), y limpia el buffer de
    /// entrada (el equipo puede tener bytes viejos de una sesión
    /// anterior). No toca RTS/DTR.
    pub(crate) fn open(name: &str) -> Result<Self, ChannelError> {
        let port = serialport::new(name, SERIAL_BAUD_RATE)
            .timeout(SERIAL_READ_TIMEOUT)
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
            stream: Box::new(PortStream(port)),
            port_name: name.to_string(),
            zlp_after_commands: false,
        })
    }

    /// Construye el transporte sobre un stream ya abierto (para
    /// tests con un stream en memoria, o para un puerto abierto
    /// por el que llama).
    pub(crate) fn from_stream(stream: Box<dyn SerialStream>, port_name: &str) -> Self {
        Self {
            stream,
            port_name: port_name.to_string(),
            zlp_after_commands: false,
        }
    }

    /// Nombre del puerto abierto.
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// Reapertura con la apertura inyectada (costura de test):
    /// la lógica del orden vive aquí y es la misma para el
    /// puerto real y para los tests, que pasan un abridor falso
    /// con un registro de puertos abiertos.
    fn reopen_with_open(
        &mut self,
        open: impl FnOnce(&str) -> Result<Self, ChannelError>,
    ) -> Result<bool, ChannelError> {
        // Reapertura del puerto serie (log 2026-11-20 13:06
        // UTC, A505G): la sesión guardada mantuvo el COM
        // abierto mientras esperaba entre la lectura del PIT
        // y la escritura, y el handle se murió en ese rato.
        // La sesión Odin vive en el bootloader; el puerto es
        // solo el tubo, así que reabrirlo NO requiere un nuevo
        // handshake ODIN→LOKE ni manda nada al equipo. Mismo
        // nombre, misma línea (115200 8N1, sin flujo), mismo
        // timeout por lectura y misma limpieza del búfer de
        // entrada que open().
        //
        // ORDEN (la causa raíz del log 13:06): SOLTAR el
        // handle viejo ANTES de abrir el nuevo. En Windows el
        // COM es exclusivo: la reapertura anterior abría el
        // handle nuevo con el viejo todavía vivo (Self::open
        // y solo después self.stream = fresh.stream), así que
        // fallaba SIEMPRE con ERROR_ACCESS_DENIED por nuestro
        // propio handle, y el mensaje culpaba a SamFw/Odin.
        // Al asignar el stream cerrado, el viejo se suelta
        // (Drop cierra el handle) antes de llamar a open().
        //
        // Si la apertura nueva falla después de soltar el
        // viejo, el transporte queda con el stream cerrado: la
        // sesión quedó SIN puerto (cualquier lectura o
        // escritura posterior falla con "serial port is
        // closed") y hay que abrir una sesión nueva con
        // handshake. No se intenta reabrir el viejo: ya no
        // existe.
        let name = self.port_name.clone();
        self.stream = Box::new(ClosedSerialStream);
        let fresh = open(&name)?;
        self.stream = fresh.stream;
        Ok(true)
    }
}

impl OdinTransport for SerialTransport {
    fn write(&mut self, data: &[u8], _timeout: Duration) -> Result<(), ChannelError> {
        // El timeout no se aplica a la escritura en sí: con
        // serialport no se puede imponer por operación (como en
        // brom_serial.rs). Un write_all entero, sin pausas
        // artificiales ni troceado con delays: por debajo es
        // CDC ACM bulk, no UART real.
        self.stream.write_all(data).map_err(io_err)?;
        let _ = self.stream.flush();
        Ok(())
    }

    fn write_empty(&mut self, _timeout: Duration) -> Result<(), ChannelError> {
        // En serie no hay paquetes: no-op.
        Ok(())
    }

    fn read_packet(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        // Espera hasta `timeout` por el PRIMER byte y luego sigue
        // leyendo hasta vaciar lo que llegó: por serie, un read()
        // devuelve solo lo que hay en el buffer en ese momento y
        // una respuesta de 183 B (DVIF) no cabe en un solo read()
        // de 64 B. La lectura extra termina con el primer timeout
        // del puerto (sin datos nuevos, ~100 ms como mucho): así
        // el paquete llega entero a quien lo pidió. Sin esto, el
        // resto de la respuesta quedaba en el buffer y lo leía el
        // siguiente paso como si fuera su respuesta ("expected
        // LOKE, got FWVER=..." en el flasheo del A115F por COM6,
        // 2026-11-23). El arreglo vive aquí, en la base común:
        // lo usan el handshake, el probe DVIF y los drenajes, así
        // que vale para todos sin parchear cada llamada.
        // request_and_response usa read_exact, así que el bucle
        // de flasheo no paga el extra: solo lo pagan el
        // handshake, el probe y los drenajes (pocas llamadas por
        // sesión).
        let deadline = Instant::now() + timeout;
        let mut out = Vec::new();
        let mut buf = [0u8; SERIAL_READ_PACKET_MAX];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => return Ok(out),
                Ok(n) => {
                    out.extend_from_slice(&buf[..n]);
                    if Instant::now() >= deadline {
                        return Ok(out);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    if out.is_empty() {
                        if Instant::now() >= deadline {
                            return Ok(Vec::new());
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    } else {
                        // Sin datos nuevos: el paquete terminó.
                        return Ok(out);
                    }
                }
                Err(error) => return Err(io_err(error)),
            }
        }
    }

    fn read_exact(&mut self, needed: usize, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        if needed == 0 {
            return Ok(Vec::new());
        }
        // DEADLINE total: cada read() vuelve como mucho a los
        // 100 ms (timeout fijo del puerto), así que el bucle
        // nunca se pasa del deadline más de una lectura. Nunca
        // se usa el timeout del puerto como total (serialport
        // lo aplica por read()).
        let deadline = Instant::now() + timeout;
        let mut out = Vec::with_capacity(needed);
        let mut chunk = [0u8; SERIAL_MAX_PACKET_SIZE];
        while out.len() < needed {
            if Instant::now() >= deadline {
                break;
            }
            let want = (needed - out.len()).min(chunk.len());
            match self.stream.read(&mut chunk[..want]) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    std::thread::sleep(Duration::from_millis(1));
                }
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

    fn zlp_after_commands(&self) -> bool {
        self.zlp_after_commands
    }

    fn set_zlp_after_commands(&mut self, enabled: bool) {
        self.zlp_after_commands = enabled;
    }

    fn reopen(&mut self) -> Result<bool, ChannelError> {
        self.reopen_with_open(|name| Self::open(name))
    }

    fn max_packet_size(&self) -> usize {
        SERIAL_MAX_PACKET_SIZE
    }

    fn description(&self) -> String {
        format!("serial {}", self.port_name)
    }
}

// =====================================================================
// Detección del COM de Download
// =====================================================================
//
// Reutiliza find_samsung_ports() (samsung/frp/mod.rs): el COM
// de Download puntúa igual que el módem (VID Samsung 0x04e8 +
// descripción), porque es la misma interfaz CDC ACM con el
// mismo driver. No hay ciclo de imports: frp no importa este
// módulo (solo adb::transport y core).
//
// LIMITACIÓN: solo se usa el puerto si hay EXACTAMENTE UN
// candidato. Con cero no hay nada que probar; con varios no se
// sabe cuál es el equipo en Download (podría ser el módem de
// otro Samsung, o el COM de otro equipo) y nunca se toma el
// primero a ciegas: se devuelve None y el que llama cae al USB.
// El que llama debe ofrecer elegir por nombre cuando haya
// varios (trabajo del cableado en menús/paneles, no de aquí).

/// El único candidato Samsung, si hay exactamente uno; None con
/// cero o con varios (ver la limitación de arriba). Función pura
/// para poder probarla sin hardware.
pub(crate) fn select_unique_samsung_port(candidates: &[SerialCandidate]) -> Option<String> {
    if candidates.len() == 1 {
        Some(candidates[0].port_name.clone())
    } else {
        None
    }
}

/// Nombre del puerto serie Samsung si hay exactamente un
/// candidato en el sistema; None en cualquier otro caso (cero,
/// varios, o no se pudo enumerar los puertos: sin lista no se
/// puede elegir y se cae al USB).
pub(crate) fn find_unique_samsung_serial_port() -> Option<String> {
    match find_samsung_ports() {
        Ok(candidates) => select_unique_samsung_port(&candidates),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    /// Stream en memoria: devuelve como mucho `chunk` bytes por
    /// lectura y guarda lo escrito en un búfer compartido (el
    /// test lo conserva tras mover el stream al transporte).
    /// Con `timeout_reads` en true, la lectura sin datos
    /// devuelve TimedOut (como un puerto serie real sin nada
    /// que leer).
    struct MemStream {
        read_data: Vec<u8>,
        read_pos: usize,
        chunk: usize,
        written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        timeout_reads: bool,
    }

    impl MemStream {
        fn with_data(data: &[u8], chunk: usize) -> Self {
            Self {
                read_data: data.to_vec(),
                read_pos: 0,
                chunk,
                written: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
                timeout_reads: false,
            }
        }

        fn empty_timeout() -> Self {
            Self {
                read_data: Vec::new(),
                read_pos: 0,
                chunk: 64,
                written: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
                timeout_reads: true,
            }
        }

        fn written_handle(&self) -> std::sync::Arc<std::sync::Mutex<Vec<u8>>> {
            std::sync::Arc::clone(&self.written)
        }
    }

    impl Read for MemStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.read_pos >= self.read_data.len() {
                if self.timeout_reads {
                    return Err(std::io::Error::new(ErrorKind::TimedOut, "timed out"));
                }
                return Ok(0);
            }
            let n = (self.read_data.len() - self.read_pos)
                .min(buf.len())
                .min(self.chunk);
            buf[..n].copy_from_slice(&self.read_data[self.read_pos..self.read_pos + n]);
            self.read_pos += n;
            Ok(n)
        }
    }

    impl Write for MemStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Candidato Samsung sintético, para probar la selección sin
    /// hardware (la puntuación vive en frp/score_port y no se
    /// re-testea aquí: este módulo solo decide por el nº de
    /// candidatos).
    fn candidate(port_name: &str) -> SerialCandidate {
        SerialCandidate {
            port_name: port_name.to_string(),
            vid: Some(0x04e8),
            pid: Some(0x685d),
            manufacturer: Some("SAMSUNG".to_string()),
            product: Some("SAMSUNG Mobile USB Modem".to_string()),
            friendly_name: None,
            score: 4,
        }
    }

    #[test]
    fn serial_write_is_whole_and_intact() {
        // Una caja de 1024 bytes sale entera por serie, sin
        // troceado ni pausas: el stream recibe exactamente lo
        // que se escribió.
        let stream = MemStream::with_data(&[], 64);
        let written = stream.written_handle();
        let mut transport = SerialTransport::from_stream(Box::new(stream), "COM6");
        let data: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
        transport.write(&data, Duration::from_secs(3)).unwrap();
        assert_eq!(
            written
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            data
        );
        assert_eq!(transport.description(), "serial COM6");
        assert_eq!(transport.max_packet_size(), 512);
    }

    #[test]
    fn serial_write_empty_is_noop() {
        let mut transport =
            SerialTransport::from_stream(Box::new(MemStream::with_data(&[], 64)), "COM6");
        transport.write_empty(Duration::from_millis(100)).unwrap();
        transport.set_zlp_after_commands(true);
        assert!(transport.zlp_after_commands());
        transport.set_zlp_after_commands(false);
        assert!(!transport.zlp_after_commands());
    }

    #[test]
    fn serial_read_exact_accumulates_partial_reads() {
        // Lecturas parciales de 3 bytes que se acumulan hasta
        // completar los 8 pedidos.
        let data = [0x4c, 0x4f, 0x4b, 0x45, 0x01, 0x02, 0x03, 0x04];
        let mut transport =
            SerialTransport::from_stream(Box::new(MemStream::with_data(&data, 3)), "COM6");
        let out = transport.read_exact(8, Duration::from_secs(3)).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn serial_read_exact_short_read_on_eof() {
        // Solo 3 bytes y luego EOF: lectura corta con el mismo
        // mensaje que BulkChannel.
        let data = [0x4c, 0x4f, 0x4b];
        let mut transport =
            SerialTransport::from_stream(Box::new(MemStream::with_data(&data, 64)), "COM6");
        match transport.read_exact(8, Duration::from_secs(3)) {
            Ok(_) => assert!(false, "expected a short read error"),
            Err(error) => assert_eq!(
                error.to_string(),
                "protocol error: short read: got 3 of 8 bytes"
            ),
        }
    }

    #[test]
    fn serial_read_exact_short_read_on_timeout() {
        // Nada que leer y el puerto devuelve TimedOut: se agota
        // el deadline y es lectura corta (0 de 4).
        let mut transport =
            SerialTransport::from_stream(Box::new(MemStream::empty_timeout()), "COM6");
        match transport.read_exact(4, Duration::from_millis(150)) {
            Ok(_) => assert!(false, "expected a short read error"),
            Err(error) => assert_eq!(
                error.to_string(),
                "protocol error: short read: got 0 of 4 bytes"
            ),
        }
    }

    #[test]
    fn serial_read_packet_returns_what_arrived() {
        let mut transport =
            SerialTransport::from_stream(Box::new(MemStream::with_data(b"LOKE", 64)), "COM6");
        let out = transport.read_packet(Duration::from_secs(1)).unwrap();
        assert_eq!(out, b"LOKE");
    }

    #[test]
    fn serial_read_packet_accumulates_beyond_64_bytes() {
        // Una respuesta de 100 bytes que llega en trozos de 64:
        // read_packet la devuelve entera (antes se cortaba a 64
        // y el resto envenenaba la siguiente lectura: "expected
        // LOKE, got FWVER=..." en el flasheo del A115F por COM6).
        let data = vec![0xAAu8; 100];
        let mut transport =
            SerialTransport::from_stream(Box::new(MemStream::with_data(&data, 64)), "COM6");
        let out = transport.read_packet(Duration::from_secs(1)).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn serial_read_packet_accumulates_dvif_sized_reply() {
        // Respuesta DVIF de 183 bytes en trozos de 32 (tamaño
        // real de la cadena @#...@#): llega entera.
        let data: Vec<u8> = (0..183).map(|i| (i % 251) as u8).collect();
        let mut transport =
            SerialTransport::from_stream(Box::new(MemStream::with_data(&data, 32)), "COM6");
        let out = transport.read_packet(Duration::from_secs(1)).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn serial_read_packet_empty_on_timeout() {
        // Sin datos y sin EOF: espera hasta el deadline y
        // devuelve vacío (no es error: el handshake lo trata
        // como mismatch y los drenajes lo ignoran).
        let mut transport =
            SerialTransport::from_stream(Box::new(MemStream::empty_timeout()), "COM6");
        let out = transport.read_packet(Duration::from_millis(50)).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn select_unique_port_none_with_zero() {
        assert_eq!(select_unique_samsung_port(&[]), None);
    }

    #[test]
    fn select_unique_port_one_candidate() {
        let candidates = vec![candidate("COM6")];
        assert_eq!(
            select_unique_samsung_port(&candidates),
            Some("COM6".to_string())
        );
    }

    #[test]
    fn select_unique_port_none_with_several() {
        // Varios candidatos: nunca se toma el primero a ciegas.
        let candidates = vec![candidate("COM6"), candidate("COM7")];
        assert_eq!(select_unique_samsung_port(&candidates), None);
    }

    /// Transporte mínimo que no sobrescribe reopen(): el
    /// default del trait es no-op y devuelve false, como el
    /// bulk USB (que no tiene handle que reabrir).
    struct StubTransport;

    impl OdinTransport for StubTransport {
        fn write(&mut self, _data: &[u8], _timeout: Duration) -> Result<(), ChannelError> {
            Ok(())
        }
        fn write_empty(&mut self, _timeout: Duration) -> Result<(), ChannelError> {
            Ok(())
        }
        fn read_packet(&mut self, _timeout: Duration) -> Result<Vec<u8>, ChannelError> {
            Ok(Vec::new())
        }
        fn read_exact(
            &mut self,
            _needed: usize,
            _timeout: Duration,
        ) -> Result<Vec<u8>, ChannelError> {
            Ok(Vec::new())
        }
        fn zlp_after_commands(&self) -> bool {
            false
        }
        fn set_zlp_after_commands(&mut self, _enabled: bool) {}
        fn max_packet_size(&self) -> usize {
            512
        }
        fn description(&self) -> String {
            "stub".to_string()
        }
    }

    #[test]
    fn reopen_default_is_noop() {
        let mut transport = StubTransport;
        assert_eq!(transport.reopen().unwrap(), false);
    }

    /// Stream que marca al soltarse: comprueba que reopen()
    /// suelta el handle viejo antes de abrir el nuevo.
    struct DropFlagStream {
        dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Drop for DropFlagStream {
        fn drop(&mut self) {
            self.dropped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Read for DropFlagStream {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for DropFlagStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn serial_reopen_drops_old_handle_before_opening() {
        // Log 2026-11-20 13:06 UTC: la reapertura anterior
        // abría el handle nuevo con el viejo todavía vivo y en
        // Windows (COM exclusivo) fallaba SIEMPRE con acceso
        // denegado por nuestro propio handle. El orden
        // correcto es soltar primero: el abridor falso lo
        // comprueba (el flag ya está puesto cuando corre) y la
        // escritura posterior va al stream nuevo.
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut transport = SerialTransport::from_stream(
            Box::new(DropFlagStream {
                dropped: std::sync::Arc::clone(&dropped),
            }),
            "COM6",
        );
        let fresh = MemStream::with_data(&[], 64);
        let written = fresh.written_handle();
        let reopened = transport
            .reopen_with_open(|name| {
                assert_eq!(name, "COM6");
                assert!(
                    dropped.load(std::sync::atomic::Ordering::SeqCst),
                    "reopen must release the old handle before opening the new one: on Windows the COM port is exclusive"
                );
                Ok(SerialTransport::from_stream(Box::new(fresh), name))
            })
            .unwrap();
        assert!(reopened);
        transport.write(b"ODIN", Duration::from_secs(1)).unwrap();
        assert_eq!(
            written
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            b"ODIN".to_vec()
        );
    }

    #[test]
    fn serial_reopen_failure_after_release_leaves_dead_transport() {
        // Si la apertura nueva falla DESPUÉS de soltar el
        // viejo, el transporte queda sin puerto: el viejo ya
        // no existe (el flag lo confirma) y cualquier
        // lectura o escritura posterior falla claro con
        // "serial port is closed" en vez de tocar un handle
        // muerto. La sesión se perdió y hay que abrir una
        // nueva con handshake.
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut transport = SerialTransport::from_stream(
            Box::new(DropFlagStream {
                dropped: std::sync::Arc::clone(&dropped),
            }),
            "COM6",
        );
        let error = transport
            .reopen_with_open(|_name| {
                assert!(
                    dropped.load(std::sync::atomic::Ordering::SeqCst),
                    "the old handle must be released even on the failure path"
                );
                Err(ChannelError::Usb(
                    "Access is denied. (os error 5)".to_string(),
                ))
            })
            .unwrap_err();
        assert!(error.is_access_denied());
        let write_error = transport
            .write(&[0x4f], Duration::from_secs(1))
            .unwrap_err();
        assert!(
            write_error.to_string().contains("serial port is closed"),
            "unexpected error: {write_error}"
        );
        let read_error = transport
            .read_packet(Duration::from_millis(100))
            .unwrap_err();
        assert!(
            read_error.to_string().contains("serial port is closed"),
            "unexpected error: {read_error}"
        );
    }
}
