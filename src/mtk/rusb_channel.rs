// mtk/rusb_channel.rs — Canal bulk MTK por rusb/libusb.
//
// Para los equipos cuyo driver es el filtro libusb-win32
// (libusb0.sys): nusb exige WinUSB y no los abre ("incompatible
// driver"). rusb habla por libusb, como mtkclient y SP Flash
// Tool. Solo se usa cuando la detección (transport_detect.rs)
// dijo que el filtro está instalado; nunca como reintento de
// nusb.
//
// En Windows rusb necesita libusb-1.0.dll junto al .exe (va en
// el zip; libusb es LGPL 2.1, ver README). Si el build no la
// encuentra por pkg-config, libusb1-sys compila libusb estático
// desde sus fuentes (vendored) y la DLL no hace falta en runtime.
//
// La interfaz que se reclama es la CDC de datos (0x0A/0x00/0x00)
// o, si el BROM no la expone, cualquier interfaz con un par bulk
// IN + OUT (mismo criterio que
// BulkChannel::open_interface_matching_any_bulk). La lectura es
// un flujo de bytes como en SerialChannel: read_exact acumula
// lecturas parciales hasta completar lo pedido o agotar el
// timeout, y un timeout con datos a medias es un "short read".

use std::time::{Duration, Instant};

use nusb::transfer::TransferError;
use rusb::{DeviceHandle, Direction, TransferType};

use crate::core::bulk_channel::{ChannelError, DEFAULT_TIMEOUT};

use super::BromTransport;

/// Canal bulk (IN + OUT) por rusb, sobre la interfaz reclamada.
/// El handle se cierra solo al soltar el canal (RAII de rusb).
pub struct RusbChannel {
    handle: DeviceHandle<rusb::GlobalContext>,
    in_endpoint: u8,
    out_endpoint: u8,
    max_packet: usize,
}

impl RusbChannel {
    /// Abre el dispositivo MTK por VID/PID y, si se dan, bus y
    /// dirección (para no abrir otro equipo igual conectado a la
    /// vez). Reclama la interfaz bulk. No toca la configuración
    /// activa: el BROM ya está en ella, como con nusb.
    pub fn open(
        vendor_id: u16,
        product_id: u16,
        bus: Option<u8>,
        address: Option<u8>,
    ) -> Result<Self, ChannelError> {
        let devices = rusb::devices().map_err(rusb_err)?;
        for device in devices.iter() {
            let descriptor = device.device_descriptor().map_err(rusb_err)?;
            if descriptor.vendor_id() != vendor_id || descriptor.product_id() != product_id {
                continue;
            }
            if let Some(bus_number) = bus {
                if device.bus_number() != bus_number {
                    continue;
                }
            }
            if let Some(device_address) = address {
                if device.address() != device_address {
                    continue;
                }
            }
            return Self::open_device(device);
        }
        Err(ChannelError::NotFound(format!(
            "no rusb device [{vendor_id:04x}:{product_id:04x}] found"
        )))
    }

    fn open_device(device: rusb::Device<rusb::GlobalContext>) -> Result<Self, ChannelError> {
        let (interface_number, in_endpoint, out_endpoint, max_packet) =
            find_bulk_interface(&device)?;
        let handle = device.open().map_err(rusb_err)?;
        handle.claim_interface(interface_number).map_err(rusb_err)?;
        Ok(Self {
            handle,
            in_endpoint,
            out_endpoint,
            max_packet,
        })
    }
}

/// Busca la interfaz bulk: primero la CDC de datos
/// (0x0A/0x00/0x00); si ninguna la es, cualquier interfaz con un
/// par bulk IN + OUT. Devuelve (interfaz, IN, OUT, max packet).
fn find_bulk_interface(
    device: &rusb::Device<rusb::GlobalContext>,
) -> Result<(u8, u8, u8, usize), ChannelError> {
    let config = device.config_descriptor(0).map_err(rusb_err)?;
    // Dos pasadas: la CDC de datos primero; si no hay, cualquier
    // par bulk. La segunda pasada repite la primera si la CDC no
    // traía par bulk (entonces la primera ya falló).
    for want_cdc in [true, false] {
        for interface in config.interfaces() {
            for descriptor in interface.descriptors() {
                let is_cdc = (
                    descriptor.class_code(),
                    descriptor.sub_class_code(),
                    descriptor.protocol_code(),
                ) == (0x0a, 0x00, 0x00);
                if want_cdc && !is_cdc {
                    continue;
                }
                if let Some((in_endpoint, out_endpoint, max_packet)) = bulk_pair(&descriptor) {
                    return Ok((
                        descriptor.interface_number(),
                        in_endpoint,
                        out_endpoint,
                        max_packet,
                    ));
                }
            }
        }
    }
    Err(ChannelError::NotFound(
        "no bulk interface found (no CDC data interface, no bulk IN+OUT pair)".to_string(),
    ))
}

/// Par bulk (IN, OUT, max packet del OUT) de una interfaz, si lo
/// tiene. Si hay varios pares, el primero.
fn bulk_pair(descriptor: &rusb::InterfaceDescriptor) -> Option<(u8, u8, usize)> {
    let mut in_endpoint = None;
    let mut out_endpoint = None;
    let mut max_packet = 0usize;
    for endpoint in descriptor.endpoint_descriptors() {
        if endpoint.transfer_type() != TransferType::Bulk {
            continue;
        }
        match endpoint.direction() {
            Direction::In => {
                if in_endpoint.is_none() {
                    in_endpoint = Some(endpoint.address());
                }
            }
            Direction::Out => {
                if out_endpoint.is_none() {
                    out_endpoint = Some(endpoint.address());
                    max_packet = endpoint.max_packet_size() as usize;
                }
            }
        }
    }
    match (in_endpoint, out_endpoint) {
        (Some(in_endpoint), Some(out_endpoint)) => {
            Some((in_endpoint, out_endpoint, max_packet.max(1)))
        }
        _ => None,
    }
}

/// Un timeout de libusb es el mismo timeout que nusb marca como
/// TransferError::Cancelled (ver ChannelError::is_timeout).
fn rusb_err(error: rusb::Error) -> ChannelError {
    match error {
        rusb::Error::Timeout => ChannelError::Transfer(TransferError::Cancelled),
        other => ChannelError::Usb(other.to_string()),
    }
}

fn timeout_error() -> ChannelError {
    ChannelError::Transfer(TransferError::Cancelled)
}

impl BromTransport for RusbChannel {
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        self.write_timeout(data, DEFAULT_TIMEOUT)
    }

    fn write_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        // write_bulk puede escribir menos de lo pedido: repetir
        // hasta completar o agotar el timeout.
        let start = Instant::now();
        let mut written = 0;
        while written < data.len() {
            let remaining = timeout
                .checked_sub(start.elapsed())
                .ok_or_else(timeout_error)?;
            let count = self
                .handle
                .write_bulk(self.out_endpoint, &data[written..], remaining)
                .map_err(rusb_err)?;
            if count == 0 {
                return Err(ChannelError::Protocol(
                    "rusb bulk write wrote 0 bytes".to_string(),
                ));
            }
            written += count;
        }
        Ok(())
    }

    fn write_zlp(&mut self) -> Result<(), ChannelError> {
        // Transferencia bulk de longitud 0: libusb la manda como
        // paquete de longitud cero (ZLP).
        self.handle
            .write_bulk(self.out_endpoint, &[], DEFAULT_TIMEOUT)
            .map_err(rusb_err)?;
        Ok(())
    }

    fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        self.read_exact_timeout(needed, DEFAULT_TIMEOUT)
    }

    fn read_exact_timeout(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        if needed == 0 {
            return Ok(Vec::new());
        }
        // Se lee en trozos del tamaño del paquete máximo, con el
        // búfer justo para lo que falta: así no sobran bytes que
        // guardar para la próxima lectura.
        let mut out = Vec::with_capacity(needed);
        let mut chunk = vec![0u8; self.max_packet.max(1)];
        let start = Instant::now();
        while out.len() < needed {
            let remaining = timeout
                .checked_sub(start.elapsed())
                .ok_or_else(timeout_error)?;
            let want = (needed - out.len()).min(chunk.len());
            match self
                .handle
                .read_bulk(self.in_endpoint, &mut chunk[..want], remaining)
            {
                Ok(count) => out.extend_from_slice(&chunk[..count]),
                Err(rusb::Error::Timeout) => break,
                Err(error) => return Err(rusb_err(error)),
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

    fn max_packet_size(&self) -> usize {
        self.max_packet
    }
}
