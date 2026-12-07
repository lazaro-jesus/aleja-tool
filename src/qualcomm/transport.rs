// Transporte bulk de la interfaz EDL.
//
// La apertura y las transferencias viven en BulkChannel
// (core/bulk_channel.rs): este transporte es una envoltura fina
// que conserva la semántica propia de EDL/Sahara/Firehose:
// - La interfaz es vendor-specific (clase 0xFF, subclase 0xFF)
//   con protocolo 0xFF, 0x10, 0x11 o 0x13 (qdl usb.c / Ultron
//   PROTOCOL.md §3): se abre con
//   BulkChannel::open_interface_matching(), con los mismos 4
//   pasos que tenía este archivo.
// - write() parte en trozos de como máximo 1 MiB (qdl usb.c) y
//   manda un ZLP si el total es múltiplo exacto del max packet
//   size de salida.
// - read_packet() pide un paquete por transferencia (BulkChannel),
//   en vez de los 4 paquetes de antes: los bytes que llegan son
//   los mismos y los timeouts también, solo cambia la
//   granularidad interna (los llamadores acumulan hasta su
//   marca: </data> en Firehose, longitud en Sahara).
// - read_exact() es el de BulkChannel: sus transferencias
//   también son múltiplos del max packet size, así que los
//   bytes y los timeouts son los mismos.
// - try_read_packet() y drain_zlp() son el sondeo de Firehose.

#[cfg(test)]
use std::collections::VecDeque;
use std::time::Duration;

#[cfg(test)]
use nusb::transfer::TransferError;
use nusb::DeviceInfo;

use crate::core::bulk_channel::{BulkChannel, ChannelError};

use super::sahara::{EDL_WRITE_CHUNK, EDL_WRITE_TIMEOUT, ZLP_DRAIN_TIMEOUT};

/// Interfaz de transporte EDL (Sahara + Firehose): lo que las
/// sesiones necesitan del bulk, sin atarse al BulkChannel real.
/// Extracción mínima e idéntica para poder probar las sesiones
/// con un transporte falso (ver FakeEdlTransport, solo tests):
/// los métodos son los que ya tenía EdlTransport, con la misma
/// semántica; `try_read_packet` y `drain_zlp` viven como
/// métodos por defecto porque se construyen sobre los demás.
pub trait EdlChannel: Send {
    /// Envía bytes por bulk OUT (trozos de 1 MiB + ZLP si el
    /// total es múltiplo exacto del max packet size, en el
    /// transporte real).
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError>;
    /// Lee un solo paquete bulk IN.
    fn read_packet(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError>;
    /// Lee exactamente `needed` bytes, juntando varios paquetes
    /// si hace falta.
    fn read_exact(&mut self, needed: usize, timeout: Duration) -> Result<Vec<u8>, ChannelError>;
    /// Devuelve bytes leídos antes a la cola, para que la próxima
    /// lectura los entregue primero (pushback de qdl usb.c).
    fn unread(&mut self, data: Vec<u8>);

    /// Como read_packet(), pero Ok(None) si se agota el timeout sin
    /// datos (para los bucles de sondeo de Firehose).
    fn try_read_packet(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, ChannelError> {
        match self.read_packet(timeout) {
            Ok(data) => Ok(Some(data)),
            Err(error) if error.is_timeout() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Consume el ZLP que el equipo envía tras un chunk completo de
    /// datos (qdl firehose.c: "every second transfer is empty during
    /// this stage"). Sondeo corto: si no llega nada en 100 ms, se
    /// asume que no hay ZLP y se sigue. Si llega datos en vez de un
    /// ZLP, se devuelven a pending para la próxima lectura.
    fn drain_zlp(&mut self) -> Result<(), ChannelError> {
        match self.try_read_packet(ZLP_DRAIN_TIMEOUT)? {
            None => Ok(()),
            Some(data) if data.is_empty() => Ok(()),
            Some(data) => {
                self.unread(data);
                Ok(())
            }
        }
    }
}

pub(crate) fn u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

pub(crate) fn u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

pub(crate) fn u64_le(bytes: &[u8], offset: usize) -> u64 {
    let mut value = 0u64;
    for i in 0..8 {
        value |= (bytes[offset + i] as u64) << (i * 8);
    }
    value
}

/// Transporte bulk de la interfaz EDL, sobre BulkChannel.
/// Los bytes sobrantes de una lectura quedan guardados para la
/// próxima (en el canal).
// Transporte bulk EDL: las direcciones de endpoint se conservan como parte del estado del transporte.
#[allow(dead_code)]
pub struct EdlTransport {
    channel: BulkChannel,
    pub in_address: u8,
    pub out_address: u8,
    pub in_max_packet_size: usize,
    pub out_max_packet_size: usize,
}

impl EdlTransport {
    /// Abre el canal bulk EDL de este dispositivo.
    pub fn open(info: &DeviceInfo) -> Result<Self, ChannelError> {
        // Protocolos de interfaz EDL aceptados (qdl usb.c).
        const EDL_PROTOCOLS: [u8; 4] = [0xff, 0x10, 0x11, 0x13];
        let channel = BulkChannel::open_interface_matching(
            info,
            "no EDL interface found",
            |class, subclass, protocol| {
                class == 0xff && subclass == 0xff && EDL_PROTOCOLS.contains(&protocol)
            },
            |_, _, _| false,
        )?;
        Ok(Self {
            in_address: channel.in_address,
            out_address: channel.out_address,
            // El de entrada es el max_packet_size del canal (con
            // suelo 64, como antes en la práctica: en EDL es 512);
            // el de salida es el tamaño real del endpoint, que es
            // el que decide el ZLP de write().
            in_max_packet_size: channel.max_packet_size,
            out_max_packet_size: channel.out_max_packet_size,
            channel,
        })
    }
}

impl EdlChannel for EdlTransport {
    /// Devuelve bytes leídos antes a la cola, para que la próxima
    /// lectura los entregue primero (pushback de qdl usb.c).
    fn unread(&mut self, data: Vec<u8>) {
        self.channel.unread(data);
    }

    /// Envía bytes por bulk OUT, en trozos de como máximo 1 MiB (qdl
    /// usb.c). Si el total es múltiplo exacto del max packet size de
    /// salida, envía después un paquete de longitud cero (ZLP) para
    /// que el equipo sepa que la transferencia terminó.
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        for chunk in data.chunks(EDL_WRITE_CHUNK) {
            self.channel.write_timeout(chunk, EDL_WRITE_TIMEOUT)?;
        }
        if !data.is_empty() && data.len() % self.out_max_packet_size == 0 {
            // Paquete vacío: nusb lo envía como ZLP. Si tu versión de
            // nusb lo rechaza, esto falla aquí con un error claro en
            // vez de dejar al equipo esperando el final del chunk.
            self.channel.write_empty_timeout(EDL_WRITE_TIMEOUT)?;
        }
        Ok(())
    }

    /// Lee un solo paquete bulk IN (como máximo max_packet_size
    /// bytes). Primero sirve lo que quedó en pending.
    fn read_packet(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_packet_timeout(timeout)
    }

    /// Lee exactamente `needed` bytes, juntando varios paquetes si hace
    /// falta. Los bytes sobrantes quedan en pending. Un timeout a mitad
    /// es error (short read); qdl acepta datos parciales en timeout,
    /// aquí no: quien llama pasa un timeout generoso por chunk.
    fn read_exact(&mut self, needed: usize, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_exact_timeout(needed, timeout)
    }
}

/// Transporte falso con respuestas enlatadas (patrón
/// FakeOdinTransport de samsung/odin): lo escrito se guarda en
/// un búfer compartido, `read_packet` sirve los paquetes
/// enlatados en orden y `read_exact` sirve del flujo de bytes
/// enlatado, juntando paquetes si hace falta como el canal
/// real. Sin paquetes enlatados, `read_packet` da timeout (el
/// sondeo de Firehose lo ve como "sin datos"); sin bytes en el
/// flujo, `read_exact` da error de lectura corta.
#[cfg(test)]
pub(crate) struct FakeEdlTransport {
    written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    packet_replies: VecDeque<Vec<u8>>,
    exact_stream: VecDeque<u8>,
    /// Bytes devueltos con unread(): se sirven antes que
    /// cualquier otra cosa, en orden; compartido para que el
    /// test pueda comprobar el pushback tras mover el fake a
    /// la sesión.
    pending: std::sync::Arc<std::sync::Mutex<VecDeque<u8>>>,
}

#[cfg(test)]
impl FakeEdlTransport {
    /// `packet_replies`: un paquete por read_packet(), en
    /// orden. `exact_bytes`: flujo del que read_exact() toma
    /// exactamente los bytes pedidos, en orden.
    pub(crate) fn new(packet_replies: Vec<Vec<u8>>, exact_bytes: Vec<u8>) -> Self {
        Self {
            written: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            packet_replies: packet_replies.into(),
            exact_stream: exact_bytes.into(),
            pending: std::sync::Arc::new(std::sync::Mutex::new(VecDeque::new())),
        }
    }

    /// Todo lo escrito por la sesión, en orden.
    pub(crate) fn written_handle(&self) -> std::sync::Arc<std::sync::Mutex<Vec<u8>>> {
        std::sync::Arc::clone(&self.written)
    }

    /// Bytes en pending (devueltos con unread() y aún no
    /// servidos), para comprobar el pushback.
    pub(crate) fn pending_handle(&self) -> std::sync::Arc<std::sync::Mutex<VecDeque<u8>>> {
        std::sync::Arc::clone(&self.pending)
    }
}

#[cfg(test)]
impl EdlChannel for FakeEdlTransport {
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        self.written
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend_from_slice(data);
        Ok(())
    }

    fn read_packet(&mut self, _timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !pending.is_empty() {
            return Ok(pending.drain(..).collect());
        }
        drop(pending);
        match self.packet_replies.pop_front() {
            Some(packet) => Ok(packet),
            // Sin respuesta enlatada: como un timeout USB, para
            // que el sondeo de Firehose siga (try_read_packet
            // lo convierte en None) en vez de fallar.
            None => Err(ChannelError::Transfer(TransferError::Cancelled)),
        }
    }

    fn read_exact(&mut self, needed: usize, _timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::with_capacity(needed);
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            while out.len() < needed {
                match pending.pop_front() {
                    Some(byte) => out.push(byte),
                    None => break,
                }
            }
        }
        while out.len() < needed {
            match self.exact_stream.pop_front() {
                Some(byte) => out.push(byte),
                None => {
                    return Err(ChannelError::Protocol(format!(
                        "fake transport: short read: got {} of {needed} bytes",
                        out.len()
                    )));
                }
            }
        }
        Ok(out)
    }

    fn unread(&mut self, data: Vec<u8>) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.extend(data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u32_le_reads_little_endian_at_any_offset() {
        let bytes = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];
        assert_eq!(u32_le(&bytes, 0), 0x3322_1100);
        assert_eq!(u32_le(&bytes, 2), 0x5544_3322);
        assert_eq!(u32_le(&bytes, 4), 0x7766_5544);
        // Round-trip con la construcción del proyecto.
        assert_eq!(u32_le(&0xdead_beefu32.to_le_bytes(), 0), 0xdead_beef);
    }

    #[test]
    fn u16_le_reads_little_endian_at_any_offset() {
        let bytes = [0x00, 0x11, 0x22, 0x33];
        assert_eq!(u16_le(&bytes, 0), 0x1100);
        assert_eq!(u16_le(&bytes, 1), 0x2211);
        assert_eq!(u16_le(&bytes, 2), 0x3322);
        assert_eq!(u16_le(&0xbeeFu16.to_le_bytes(), 0), 0xbeef);
    }

    #[test]
    fn u64_le_reads_little_endian() {
        let value = 0x0807_0605_0403_0201u64;
        assert_eq!(u64_le(&value.to_le_bytes(), 0), value);
        // El byte 0x00 inicial es el hueco: la lectura con
        // offset 1 tiene que ver los bytes 0x01..0x08 del
        // valor, no 0x02..0x09.
        let bytes = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        assert_eq!(u64_le(&bytes, 1), value);
    }
}
