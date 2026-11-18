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

use std::time::Duration;

use nusb::DeviceInfo;

use crate::core::bulk_channel::{BulkChannel, ChannelError};

/// Tiempo de espera de un paquete vacío de drenaje (100 ms, samloader).
pub(crate) const ODIN_EMPTY_PACKET_TIMEOUT: Duration = Duration::from_millis(100);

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
        )?;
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
    pub(crate) fn read_exact(&mut self, needed: usize, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_exact_skip_empty(needed, timeout)
    }
}
