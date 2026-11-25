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

use std::time::Duration;

use nusb::DeviceInfo;

use crate::core::bulk_channel::{BulkChannel, ChannelError};

use super::sahara::{EDL_WRITE_CHUNK, EDL_WRITE_TIMEOUT, ZLP_DRAIN_TIMEOUT};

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

    /// Devuelve bytes leídos antes a la cola, para que la próxima
    /// lectura los entregue primero (pushback de qdl usb.c).
    pub fn unread(&mut self, data: Vec<u8>) {
        self.channel.unread(data);
    }

    /// Envía bytes por bulk OUT, en trozos de como máximo 1 MiB (qdl
    /// usb.c). Si el total es múltiplo exacto del max packet size de
    /// salida, envía después un paquete de longitud cero (ZLP) para
    /// que el equipo sepa que la transferencia terminó.
    pub fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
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
    pub fn read_packet(&mut self, timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_packet_timeout(timeout)
    }

    /// Como read_packet(), pero Ok(None) si se agota el timeout sin
    /// datos (para los bucles de sondeo de Firehose).
    pub fn try_read_packet(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, ChannelError> {
        match self.read_packet(timeout) {
            Ok(data) => Ok(Some(data)),
            Err(error) if error.is_timeout() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Lee exactamente `needed` bytes, juntando varios paquetes si hace
    /// falta. Los bytes sobrantes quedan en pending. Un timeout a mitad
    /// es error (short read); qdl acepta datos parciales en timeout,
    /// aquí no: quien llama pasa un timeout generoso por chunk.
    pub fn read_exact(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        self.channel.read_exact_timeout(needed, timeout)
    }

    /// Consume el ZLP que el equipo envía tras un chunk completo de
    /// datos (qdl firehose.c: "every second transfer is empty during
    /// this stage"). Sondeo corto: si no llega nada en 100 ms, se
    /// asume que no hay ZLP y se sigue. Si llega datos en vez de un
    /// ZLP, se devuelven a pending para la próxima lectura.
    pub fn drain_zlp(&mut self) -> Result<(), ChannelError> {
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
