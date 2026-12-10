// core/bulk_channel.rs — Canal bulk compartido por ADB y Fastboot, con Rust y nusb 0.2.9
//
// Este módulo es solo transporte: no sabe nada del protocolo ADB ni del
// de Fastboot. Ambos usan lo mismo por debajo: una interfaz USB con dos
// endpoints bulk (uno IN y uno OUT), así que la apertura, la lectura y
// la escritura viven aquí una sola vez.
//
// Qué hace:
// - BulkChannel::open(): abre el dispositivo, encuentra la interfaz del
//   modo pedido (ADB 0xFF/0x42/0x01 o Fastboot 0xFF/0x42/0x03), la
//   reclama y descubre sus endpoints bulk IN/OUT desde el descriptor
//   de configuración. Si eso falla, prueba los pares habituales.
// - BulkChannel::open_interface(): lo mismo para cualquier interfaz,
//   por clase/subclase/protocolo (MTP, EDL, Odin, Spreadtrum, MTK...).
// - BulkChannel::open_interface_matching(): lo mismo cuando la
//   interfaz no se puede describir con una sola terna (EDL acepta
//   varios protocolos, Odin es cualquier interfaz de clase 0x0A) o
//   necesita un respaldo (MTP: cualquier clase 0x06; BROM: cualquier
//   interfaz con un par bulk IN + OUT).
// - BulkChannel::open_interface_matching_any_bulk_with_fallbacks():
//   como el anterior, pero si ninguna interfaz tiene un par bulk se
//   reclama la interfaz de respaldo indicada y el último recurso es
//   solo los pares indicados (Spreadtrum: interfaz 0 y 0x01/0x81).
// - control_out(): una transferencia de control OUT por la interfaz
//   reclamada, que el canal retiene (SPD: SET_CONTROL_LINE_STATE
//   tras reclamar, antes de cualquier tráfico bulk).
//   into_endpoints() devuelve los endpoints bulk para quien necesite
//   su propio framing sobre ellos (SPD: HDLC con su propio búfer).
// - write(): envía bytes por bulk OUT, con timeout.
// - read_packet(): lee un solo paquete bulk IN.
// - read_exact(): lee exactamente N bytes, juntando varios paquetes;
//   los bytes sobrantes quedan guardados para la próxima lectura,
//   porque un mensaje ADB puede llegar en varios paquetes.
//
// Cargo.toml:
//   [dependencies]
//   nusb = "0.2.9"
//   futures-lite = "2.6.1"

use std::fmt;
use std::time::Duration;

use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, ControlOut, Direction, In, Out, TransferError};
use nusb::{DeviceInfo, Endpoint, Interface, MaybeFuture};

use crate::core::usb_monitor::{is_phone_device, open_with_retry, DeviceMode, UsbDevice};

/// Tiempo máximo de espera de una transferencia bulk.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Pares bulk habituales del último recurso de la apertura
/// (OUT, IN): 0x01/0x81 y 0x02/0x82.
const DEFAULT_FALLBACK_PAIRS: [(u8, u8); 2] = [(0x01, 0x81), (0x02, 0x82)];

/// Error del canal bulk. Los mensajes van en inglés; el detalle del
/// error original de nusb se conserva como texto. La variante Transfer
/// guarda el TransferError original para poder distinguir un timeout
/// (Cancelled) de otros fallos de transferencia.
#[derive(Debug)]
pub enum ChannelError {
    Usb(String),
    Transfer(TransferError),
    NotFound(String),
    WrongMode(String),
    Protocol(String),
    Auth(String),
    /// El usuario pulsó Stop (botón Stop de la GUI): el trabajo
    /// en curso se aborta limpio en el próximo trozo, sin más
    /// tráfico. No es un fallo del equipo ni del transporte.
    Cancelled,
}

/// Convierte un error de serialport en ChannelError. Una sola
/// copia para los tres transportes serie que la usan
/// (samsung/transport.rs, samsung/frp/mod.rs, mtk/brom_serial.rs).
pub(crate) fn serial_err(error: serialport::Error) -> ChannelError {
    ChannelError::Usb(error.to_string())
}

/// Convierte un error de E/S (lectura/escritura del puerto) en
/// ChannelError. Misma copia única que serial_err.
pub(crate) fn io_err(error: std::io::Error) -> ChannelError {
    ChannelError::Usb(error.to_string())
}

impl ChannelError {
    /// True si el error es un timeout: en transfer_blocking, un timeout
    /// se devuelve como TransferError::Cancelled.
    pub fn is_timeout(&self) -> bool {
        matches!(self, ChannelError::Transfer(TransferError::Cancelled))
    }

    /// True si el sistema operativo denegó el acceso al puerto o al
    /// dispositivo: en Windows es "Access is denied. (os error 5)",
    /// que es el fallo que se ve cuando otro programa (SamFw, Odin,
    /// otra instancia) tiene el COM abierto en exclusiva, o cuando
    /// el handle del puerto serie murió mientras la sesión Odin
    /// esperaba (log 2026-11-20 12:19 UTC, A505G). Mira el texto
    /// del error Usb Y del Protocol que lo envuelve (los errores
    /// de slice pasan por slice_partial_write_error, que los
    /// convierte a Protocol sin borrar el texto original); un
    /// fallo de protocolo de LOKE no es acceso denegado aunque
    /// también corte la escritura.
    pub fn is_access_denied(&self) -> bool {
        let message = match self {
            ChannelError::Usb(message) | ChannelError::Protocol(message) => message,
            _ => return false,
        };
        let lower = message.to_lowercase();
        lower.contains("access is denied") || lower.contains("os error 5")
    }

    /// True si el sistema operativo abortó una E/S en curso: en
    /// Windows es el error 995 ("The I/O operation has been
    /// aborted because of either a thread exit or an application
    /// request"), el fallo de los dos flasheos del A136U (log
    /// 2026-12-09 19:47 UTC): el puerto COM se cayó a mitad del
    /// flasheo y la transferencia serie quedó abortada. El
    /// sufijo "(os error 995)" lo pone Rust y no depende del
    /// idioma del sistema; el texto del mensaje sí puede
    /// variar. Como is_access_denied, mira también el texto
    /// del Protocol que envuelve al Usb original (los errores
    /// de slice se envuelven en slice_partial_write_error).
    /// Un `Cancelled` (Stop) es otra variante y nunca pasa
    /// por aquí.
    pub fn is_io_aborted(&self) -> bool {
        let message = match self {
            ChannelError::Usb(message) | ChannelError::Protocol(message) => message,
            _ => return false,
        };
        message.to_lowercase().contains("os error 995")
    }
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChannelError::Usb(message) => write!(f, "USB error: {message}"),
            ChannelError::Transfer(error) => write!(f, "transfer error: {error}"),
            ChannelError::NotFound(message) => write!(f, "not found: {message}"),
            ChannelError::WrongMode(message) => write!(f, "wrong mode: {message}"),
            ChannelError::Protocol(message) => write!(f, "protocol error: {message}"),
            ChannelError::Auth(message) => write!(f, "auth error: {message}"),
            ChannelError::Cancelled => write!(f, "cancelled by user"),
        }
    }
}

impl std::error::Error for ChannelError {}

impl From<nusb::Error> for ChannelError {
    fn from(error: nusb::Error) -> Self {
        ChannelError::Usb(error.to_string())
    }
}

impl From<TransferError> for ChannelError {
    fn from(error: TransferError) -> Self {
        ChannelError::Transfer(error)
    }
}

/// Canal bulk (IN + OUT) de una interfaz ADB o Fastboot.
/// Guarda los bytes sobrantes de una transferencia para la siguiente
/// lectura, porque un mensaje ADB puede llegar en varios paquetes.
pub struct BulkChannel {
    in_endpoint: Endpoint<Bulk, In>,
    out_endpoint: Endpoint<Bulk, Out>,
    /// La interfaz reclamada: se retiene para poder mandar
    /// transferencias de control por ella (SPD: SET_CONTROL_LINE_STATE
    /// tras reclamar) y porque el claim vive mientras quede algún
    /// endpoint o clon de la interfaz (nusb 0.2.9). Antes se soltaba
    /// al final de open_matching(); retenerla no cambia nada para los
    /// demás modos: los endpoints ya mantenían el claim vivo.
    interface: Interface,
    pub in_address: u8,
    pub out_address: u8,
    pub max_packet_size: usize,
    /// Tamaño máximo de paquete del endpoint bulk OUT, sin el suelo
    /// de 64 del de entrada: EDL lo usa para decidir el ZLP tras una
    /// escritura múltiplo del paquete, y ahí el tamaño real del
    /// endpoint es el que manda.
    pub out_max_packet_size: usize,
    pending: Vec<u8>,
}

// Canal bulk genérico: apertura y lectura de paquete que se conservan para los transportes que los usen.
#[allow(dead_code)]
impl BulkChannel {
    /// Abre el canal bulk del modo indicado para este dispositivo.
    /// Descubre la interfaz y los endpoints desde el descriptor de
    /// configuración; si eso falla, prueba los pares habituales.
    pub fn open(info: &DeviceInfo, mode: DeviceMode) -> Result<Self, ChannelError> {
        let (class, subclass, protocol) = match mode {
            DeviceMode::Adb => (0xff, 0x42, 0x01),
            DeviceMode::Fastboot => (0xff, 0x42, 0x03),
            _ => {
                return Err(ChannelError::WrongMode(format!(
                    "expected ADB or Fastboot, got {mode}"
                )))
            }
        };
        Self::open_interface(info, class, subclass, protocol)
    }

    /// Abre el canal bulk de la interfaz indicada por clase,
    /// subclase y protocolo, para cualquier modo (MTP, EDL, Odin,
    /// Spreadtrum, MTK...). Es la misma apertura en 4 pasos que
    /// open(), sin limitarse a ADB/Fastboot.
    pub fn open_interface(
        info: &DeviceInfo,
        expected_class: u8,
        expected_subclass: u8,
        expected_protocol: u8,
    ) -> Result<Self, ChannelError> {
        let not_found = format!(
            "no interface {:02x}:{:02x}:{:02x} found",
            expected_class, expected_subclass, expected_protocol
        );
        Self::open_matching(
            info,
            &not_found,
            &|class, subclass, protocol| {
                (class, subclass, protocol)
                    == (expected_class, expected_subclass, expected_protocol)
            },
            &|_, _, _| false,
            false,
            None,
            &DEFAULT_FALLBACK_PAIRS,
        )
    }

    /// Abre el canal bulk de la primera interfaz que cumpla
    /// `matches` (clase, subclase, protocolo), con los mismos 4
    /// pasos que open_interface(). Sirve cuando la interfaz no se
    /// puede describir con una sola terna: EDL acepta varios
    /// protocolos (0xFF, 0x10, 0x11, 0x13) y Odin es cualquier
    /// interfaz de clase 0x0A. Si la configuración activa y el
    /// resumen no dan ninguna, `matches_fallback` se prueba solo
    /// sobre el resumen (respaldo MTP: cualquier clase 0x06).
    /// `not_found` es el mensaje de error cuando no hay interfaz.
    pub fn open_interface_matching(
        info: &DeviceInfo,
        not_found: &str,
        matches: impl Fn(u8, u8, u8) -> bool,
        matches_fallback: impl Fn(u8, u8, u8) -> bool,
    ) -> Result<Self, ChannelError> {
        Self::open_matching(
            info,
            not_found,
            &matches,
            &matches_fallback,
            false,
            None,
            &DEFAULT_FALLBACK_PAIRS,
        )
    }

    /// Como open_interface_matching(), pero si ninguna interfaz
    /// cumple `matches`, vale cualquier interfaz con un par bulk
    /// IN + OUT (respaldo BROM/Preloader de MediaTek: algunos BROM
    /// exponen una interfaz vendor-specific sin clase fija).
    pub fn open_interface_matching_any_bulk(
        info: &DeviceInfo,
        not_found: &str,
        matches: impl Fn(u8, u8, u8) -> bool,
    ) -> Result<Self, ChannelError> {
        Self::open_matching(
            info,
            not_found,
            &matches,
            &|_, _, _| false,
            true,
            None,
            &DEFAULT_FALLBACK_PAIRS,
        )
    }

    /// Como open_interface_matching_any_bulk(), pero con los dos
    /// respaldos propios del modo descarga de Spreadtrum: si ninguna
    /// interfaz tiene un par bulk IN + OUT se reclama la interfaz
    /// `fallback_interface` (0 en SPD, en vez de fallar con
    /// NotFound), y el último recurso es solo los pares
    /// `fallback_pairs` (en SPD, solo 0x01 OUT / 0x81 IN, no
    /// 0x02/0x82). `matches` se sigue probando primero en el paso 1;
    /// SPD pasa una que nunca cumple, así que su paso 1 es solo el
    /// 1b (cualquier interfaz con par bulk).
    pub fn open_interface_matching_any_bulk_with_fallbacks(
        info: &DeviceInfo,
        not_found: &str,
        matches: impl Fn(u8, u8, u8) -> bool,
        fallback_interface: Option<u8>,
        fallback_pairs: &[(u8, u8)],
    ) -> Result<Self, ChannelError> {
        Self::open_matching(
            info,
            not_found,
            &matches,
            &|_, _, _| false,
            true,
            fallback_interface,
            fallback_pairs,
        )
    }

    /// Núcleo de apertura compartido por open_interface() y
    /// open_interface_matching(): los mismos 4 pasos en todos los
    /// modos, con el criterio de búsqueda como parámetro.
    /// - Paso 1: interfaz y endpoints desde la configuración
    ///   activa, con `matches`. Si `any_bulk_fallback` es true y
    ///   no hay ninguna, vale cualquier interfaz con un par bulk
    ///   IN + OUT (paso 1b del BROM de MediaTek).
    /// - Paso 2: si la configuración no dio la interfaz, el
    ///   resumen sin abrir que ya guarda UsbDevice, con `matches`
    ///   y luego con `matches_fallback`. Si tampoco hay nada y
    ///   `fallback_interface` es Some(n), se reclama la interfaz n
    ///   (respaldo SPD: 0) en vez de fallar con NotFound.
    /// - Paso 3: si faltan endpoints, el descriptor de la
    ///   interfaz ya reclamada.
    /// - Paso 4: último recurso, los pares habituales 0x01/0x81 y
    ///   0x02/0x82, o solo `fallback_pairs` si se indican otros
    ///   (SPD: solo 0x01/0x81).
    /// `not_found` es el mensaje de error cuando no hay interfaz.
    fn open_matching(
        info: &DeviceInfo,
        not_found: &str,
        matches: &dyn Fn(u8, u8, u8) -> bool,
        matches_fallback: &dyn Fn(u8, u8, u8) -> bool,
        any_bulk_fallback: bool,
        fallback_interface: Option<u8>,
        fallback_pairs: &[(u8, u8)],
    ) -> Result<Self, ChannelError> {
        let device = open_with_retry(info)?;

        // Paso 1: interfaz y endpoints desde la configuración activa.
        let mut interface_number: Option<u8> = None;
        let mut in_address: Option<u8> = None;
        let mut out_address: Option<u8> = None;
        if let Ok(config) = device.active_configuration() {
            for grouped in config.interfaces() {
                let alt = grouped.first_alt_setting();
                if matches(alt.class(), alt.subclass(), alt.protocol()) {
                    interface_number = Some(alt.interface_number());
                    for endpoint in alt.endpoints() {
                        if endpoint.transfer_type() == TransferType::Bulk {
                            match endpoint.direction() {
                                Direction::In if in_address.is_none() => {
                                    in_address = Some(endpoint.address());
                                }
                                Direction::Out if out_address.is_none() => {
                                    out_address = Some(endpoint.address());
                                }
                                _ => {}
                            }
                        }
                    }
                    break;
                }
            }
            // Paso 1b (solo BROM/Preloader): si no hay interfaz con
            // la terna pedida, vale cualquier interfaz con un par
            // bulk IN + OUT. Se vuelve a pedir la configuración
            // activa, como hacía MtkChannel.
            if interface_number.is_none() && any_bulk_fallback {
                if let Ok(config) = device.active_configuration() {
                    for grouped in config.interfaces() {
                        let alt = grouped.first_alt_setting();
                        let mut found_in = None;
                        let mut found_out = None;
                        for endpoint in alt.endpoints() {
                            if endpoint.transfer_type() == TransferType::Bulk {
                                match endpoint.direction() {
                                    Direction::In if found_in.is_none() => {
                                        found_in = Some(endpoint.address());
                                    }
                                    Direction::Out if found_out.is_none() => {
                                        found_out = Some(endpoint.address());
                                    }
                                    _ => {}
                                }
                            }
                        }
                        if let (Some(input), Some(output)) = (found_in, found_out) {
                            interface_number = Some(alt.interface_number());
                            in_address = Some(input);
                            out_address = Some(output);
                            break;
                        }
                    }
                }
            }
        }

        // Paso 2: si la configuración no dio la interfaz, usa el resumen
        // sin abrir que ya guarda UsbDevice (número de interfaz y clases).
        if interface_number.is_none() {
            let summary = UsbDevice::from_info(info);
            let found = summary
                .interfaces
                .iter()
                .find(|i| matches(i.class, i.subclass, i.protocol))
                .or_else(|| {
                    summary
                        .interfaces
                        .iter()
                        .find(|i| matches_fallback(i.class, i.subclass, i.protocol))
                });
            if let Some(iface) = found {
                interface_number = Some(iface.number);
            }
        }

        // Respaldo propio de SPD: si nada dio una interfaz, se
        // reclama la indicada (0) en vez de fallar con NotFound.
        let interface_number = interface_number
            .or(fallback_interface)
            .ok_or_else(|| ChannelError::NotFound(not_found.to_string()))?;
        let interface = device.claim_interface(interface_number).wait()?;

        // Paso 3: si faltan endpoints, léelos del descriptor de la
        // interfaz ya reclamada.
        if in_address.is_none() || out_address.is_none() {
            if let Some(descriptor) = interface.descriptor() {
                for endpoint in descriptor.endpoints() {
                    if endpoint.transfer_type() == TransferType::Bulk {
                        match endpoint.direction() {
                            Direction::In if in_address.is_none() => {
                                in_address = Some(endpoint.address());
                            }
                            Direction::Out if out_address.is_none() => {
                                out_address = Some(endpoint.address());
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        // Paso 4: último recurso, los pares habituales 0x01/0x81 y
        // 0x02/0x82 (o solo los indicados, en SPD solo 0x01/0x81).
        let (in_address, out_address) = match (in_address, out_address) {
            (Some(input), Some(output)) => (input, output),
            _ => {
                let mut found = None;
                for &(output, input) in fallback_pairs {
                    let out_ok = interface.endpoint::<Bulk, Out>(output).is_ok();
                    let in_ok = interface.endpoint::<Bulk, In>(input).is_ok();
                    if out_ok && in_ok {
                        found = Some((input, output));
                        break;
                    }
                }
                found
                    .ok_or_else(|| ChannelError::NotFound("no bulk endpoints found".to_string()))?
            }
        };

        let out_endpoint = interface.endpoint::<Bulk, Out>(out_address)?;
        let in_endpoint = interface.endpoint::<Bulk, In>(in_address)?;
        let max_packet_size = in_endpoint.max_packet_size().max(64);
        // El de salida se guarda aparte, sin el suelo de 64: EDL lo
        // usa para decidir el ZLP tras una escritura múltiplo del
        // paquete, y ahí el tamaño real del endpoint es el que manda.
        let out_max_packet_size = out_endpoint.max_packet_size().max(1);
        Ok(Self {
            in_endpoint,
            out_endpoint,
            interface,
            in_address,
            out_address,
            max_packet_size,
            out_max_packet_size,
            pending: Vec::new(),
        })
    }

    /// Número de la interfaz reclamada (el que hay que poner en el
    /// byte bajo de index en las transferencias de control con
    /// recipient Interface, límite WinUSB).
    pub fn interface_number(&self) -> u8 {
        self.interface.interface_number()
    }

    /// Una transferencia de control OUT por la interfaz reclamada.
    /// La necesita SPD: SET_CONTROL_LINE_STATE (CDC) tras reclamar
    /// y antes de cualquier tráfico bulk; en Windows,
    /// Device::control_out no está soportado y hay que usar
    /// Interface::control_out (nusb 0.2.9).
    pub fn control_out(
        &self,
        control: ControlOut<'_>,
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        self.interface.control_out(control, timeout).wait()?;
        Ok(())
    }

    /// Consume el canal y devuelve sus endpoints bulk IN y OUT, para
    /// quien necesite su propio framing sobre ellos (SPD: HDLC con
    /// su propio búfer rx). Soltar la interfaz aquí no libera el
    /// claim: los endpoints lo mantienen vivo (nusb 0.2.9), igual
    /// que cuando open_matching() la soltaba al final.
    pub fn into_endpoints(self) -> (Endpoint<Bulk, In>, Endpoint<Bulk, Out>) {
        (self.in_endpoint, self.out_endpoint)
    }

    /// Envía bytes por el endpoint bulk OUT.
    pub fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        self.write_timeout(data, DEFAULT_TIMEOUT)
    }

    /// Como write(), con un tiempo máximo de espera propio.
    pub fn write_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        let completion = self
            .out_endpoint
            .transfer_blocking(data.to_vec().into(), timeout);
        completion.into_result().map(|_| ()).map_err(|e| e.into())
    }

    /// Envía un paquete vacío (ZLP) por bulk OUT, con el timeout
    /// por defecto. Lo usan MTP (cierre tras un múltiplo del
    /// paquete), EDL (tras un chunk múltiplo del paquete) y el
    /// BROM de MediaTek (ZLP cada 0x2000 bytes en SEND_DA).
    pub fn write_empty(&mut self) -> Result<(), ChannelError> {
        self.write_empty_timeout(DEFAULT_TIMEOUT)
    }

    /// Como write_empty(), con un tiempo máximo de espera propio.
    pub fn write_empty_timeout(&mut self, timeout: Duration) -> Result<(), ChannelError> {
        let completion = self
            .out_endpoint
            .transfer_blocking(Vec::<u8>::new().into(), timeout);
        completion.into_result().map(|_| ()).map_err(|e| e.into())
    }

    /// Devuelve bytes al búfer de lectura, para que la próxima
    /// read_packet() o read_exact() los devuelva antes de leer del
    /// endpoint. Sirve cuando se leyó de más (por ejemplo, al detectar
    /// un saludo Firehose en el transporte Sahara).
    pub fn unread(&mut self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        let mut old = std::mem::take(&mut self.pending);
        let mut pending = data;
        pending.append(&mut old);
        self.pending = pending;
    }

    /// Lee un solo paquete bulk IN (como máximo max_packet_size bytes).
    pub fn read_packet(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.read_packet_timeout(DEFAULT_TIMEOUT)
    }

    /// Como read_packet(), con un tiempo máximo de espera propio.
    pub fn read_packet_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        if !self.pending.is_empty() {
            return Ok(std::mem::take(&mut self.pending));
        }
        let completion = self
            .in_endpoint
            .transfer_blocking(Buffer::new(self.max_packet_size), timeout);
        let buffer = completion.into_result()?;
        Ok(buffer.to_vec())
    }

    /// Lee exactamente `needed` bytes, juntando varios paquetes si hace
    /// falta. Los bytes sobrantes quedan guardados para la próxima lectura.
    pub fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        self.read_exact_timeout(needed, DEFAULT_TIMEOUT)
    }

    /// Como read_exact(), con un tiempo máximo de espera propio.
    pub fn read_exact_timeout(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::with_capacity(needed);
        if !self.pending.is_empty() {
            let take = needed.min(self.pending.len());
            out.extend_from_slice(&self.pending[..take]);
            self.pending.drain(..take);
        }
        while out.len() < needed {
            let packet = self.read_one_transfer(timeout)?;
            if packet.is_empty() {
                break;
            }
            let remaining = needed - out.len();
            if packet.len() <= remaining {
                out.extend_from_slice(&packet);
            } else {
                out.extend_from_slice(&packet[..remaining]);
                self.pending.extend_from_slice(&packet[remaining..]);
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

    /// Como read_exact_timeout(), pero los paquetes vacíos (ZLP) se
    /// saltan: algunos equipos Samsung mandan uno antes de la
    /// respuesta. Si llegan más de 10 seguidos, se da por terminada
    /// la lectura con error de lectura corta. Es la variante que
    /// usaba el transporte local de Samsung; ADB, Fastboot y MTK
    /// siguen con read_exact(), que corta con el primer paquete
    /// vacío.
    pub fn read_exact_skip_empty(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::with_capacity(needed.min(1 << 20));
        if !self.pending.is_empty() {
            let take = needed.min(self.pending.len());
            out.extend_from_slice(&self.pending[..take]);
            self.pending.drain(..take);
        }
        let mut empty_in_a_row = 0;
        while out.len() < needed {
            let packet = self.read_one_transfer(timeout)?;
            if packet.is_empty() {
                empty_in_a_row += 1;
                if empty_in_a_row > 10 {
                    break;
                }
                continue;
            }
            empty_in_a_row = 0;
            let remaining = needed - out.len();
            if packet.len() <= remaining {
                out.extend_from_slice(&packet);
            } else {
                out.extend_from_slice(&packet[..remaining]);
                self.pending.extend_from_slice(&packet[remaining..]);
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

    fn read_one_transfer(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        let request_len = (self.max_packet_size * 4).max(64);
        let completion = self
            .in_endpoint
            .transfer_blocking(Buffer::new(request_len), timeout);
        let buffer = completion.into_result()?;
        Ok(buffer.to_vec())
    }
}

/// Busca el DeviceInfo del primer TELÉFONO conectado en ese modo
/// (solo teléfonos: ver is_phone_device en usb_monitor.rs).
// Búsqueda del primer teléfono en un modo: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn find_first_device_info(mode: DeviceMode) -> Option<DeviceInfo> {
    match nusb::list_devices().wait() {
        Ok(mut list) => list.find(|info| {
            let device = UsbDevice::from_info(info);
            device.mode == mode && is_phone_device(&device)
        }),
        Err(_) => None,
    }
}
