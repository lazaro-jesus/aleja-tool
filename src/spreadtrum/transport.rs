// transport.rs — Transporte bulk del modo descarga Spreadtrum.
//
// Parte de spreadtrum/ (ver mod.rs): apertura por BulkChannel con los
// respaldos propios de SPD, SET_CONTROL_LINE_STATE (CDC) y lectura
// de tramas HDLC con su propio búfer rx.

use std::time::{Duration, Instant};

use nusb::transfer::{Buffer, Bulk, ControlOut, ControlType, In, Out, Recipient, TransferError};
use nusb::{DeviceInfo, Endpoint};

use crate::core::bulk_channel::BulkChannel;

use super::protocol::{SpdError, HDLC_FLAG};

/// Tiempo máximo de espera por defecto de una transferencia bulk.
pub const SPD_DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Vendor ID de Spreadtrum / Unisoc.
pub const SPD_VENDOR_ID: u16 = 0x1782;
/// PID del modo descarga (BootROM / FDL).
pub const SPD_DOWNLOAD_PRODUCT_ID: u16 = 0x4d00;
/// PID del modo normal (Android arrancado, MTP/ADB).
// PID del modo normal (protocolo SPD): se conserva para la detección.
#[allow(dead_code)]
pub const SPD_NORMAL_PRODUCT_ID: u16 = 0x4001;
/// PID del modo almacenamiento masivo.
// PID del modo almacenamiento masivo (protocolo SPD): se conserva para la detección.
#[allow(dead_code)]
pub const SPD_MASS_STORAGE_PRODUCT_ID: u16 = 0x4d01;
/// PID del modo comunicación de datos por PC (diag).
// PID del modo diag (protocolo SPD): se conserva para la detección.
#[allow(dead_code)]
pub const SPD_DIAG_PRODUCT_ID: u16 = 0x3d00;

/// Endpoint bulk IN del modo descarga (par habitual 0x01 OUT / 0x81 IN).
pub const SPD_BULK_IN_ADDRESS: u8 = 0x81;
/// Endpoint bulk OUT del modo descarga.
pub const SPD_BULK_OUT_ADDRESS: u8 = 0x01;

/// Tamaño máximo de una trama HDLC completa, por seguridad.
const MAX_FRAME_SIZE: usize = 1 << 20;

/// Transporte bulk del modo descarga.
///
/// La apertura es la de BulkChannel (ver open()): mismos 4 pasos,
/// con los respaldos propios de SPD (interfaz 0 si no hay ninguna
/// con par bulk, último recurso solo 0x01/0x81) y el
/// SET_CONTROL_LINE_STATE CDC tras reclamar, antes de cualquier
/// tráfico bulk. La lectura/escritura bulk sigue siendo local:
/// HDLC con su propio búfer rx y petición de max_packet_size * 4.
pub(crate) struct SpdTransport {
    in_endpoint: Endpoint<Bulk, In>,
    out_endpoint: Endpoint<Bulk, Out>,
    max_packet_size: usize,
    /// Tamaño de paquete máximo del endpoint bulk OUT. En UMS9117,
    /// si es 512, cada transferencia múltiplo de 512 necesita un
    /// paquete vacío (ZLP) detrás para señalar el fin (spd_dump).
    out_max_packet_size: usize,
    /// Bytes recibidos que aún no forman una trama completa.
    rx_buf: Vec<u8>,
}

impl SpdTransport {
    /// Abre el canal bulk del modo descarga para este dispositivo.
    /// Es la apertura en 4 pasos de BulkChannel, con los respaldos
    /// propios de SPD: cualquier interfaz con un par bulk IN + OUT
    /// (paso 1b, sin filtro de clase), interfaz 0 si no hay ninguna
    /// y último recurso solo el par 0x01 OUT / 0x81 IN. El
    /// SET_CONTROL_LINE_STATE CDC va después de reclamar y antes de
    /// cualquier tráfico bulk, por control_out() sobre la interfaz
    /// retenida en el canal. Los pasos 3 y 4 de BulkChannel no hacen
    /// tráfico USB (descriptores en caché), así que el orden visible
    /// por el equipo es el mismo que antes: reclamar, CDC, bulk.
    /// Un matiz: si la apertura falla por falta de endpoints bulk,
    /// el CDC ya no se llega a enviar; antes se enviaba y luego se
    /// fallaba igual, sin efecto: el CDC es best-effort y la
    /// apertura se abandona en ambos casos.
    pub(crate) fn open(info: &DeviceInfo) -> Result<Self, SpdError> {
        let channel = BulkChannel::open_interface_matching_any_bulk_with_fallbacks(
            info,
            "no SPD download interface found",
            &|_, _, _| false,
            Some(0),
            &[(SPD_BULK_OUT_ADDRESS, SPD_BULK_IN_ADDRESS)],
        )?;

        // Paso 2: SET_CONTROL_LINE_STATE (CDC, wValue 0x601). Los
        // bootroms de smartphones lo exigen antes de hablar; en otros
        // equipos no hace daño. Best-effort: si falla, se sigue igual.
        // Va por la interfaz reclamada, no por el dispositivo: en
        // Windows, Device::control_out no está soportado y hay que
        // usar Interface::control_out (nusb 0.2.9). El byte bajo de
        // index tiene que ser el número de interfaz (límite WinUSB).
        let _ = channel.control_out(
            ControlOut {
                control_type: ControlType::Class,
                recipient: Recipient::Interface,
                request: 0x22,
                value: 0x0601,
                index: channel.interface_number() as u16,
                data: &[],
            },
            Duration::from_secs(1),
        );

        let (in_endpoint, out_endpoint) = channel.into_endpoints();
        let max_packet_size = in_endpoint.max_packet_size().max(64);
        let out_max_packet_size = out_endpoint.max_packet_size();
        Ok(Self {
            in_endpoint,
            out_endpoint,
            max_packet_size,
            out_max_packet_size,
            rx_buf: Vec::new(),
        })
    }

    /// Envía bytes en crudo por el endpoint bulk OUT.
    pub(crate) fn write_raw(&mut self, data: &[u8], timeout: Duration) -> Result<(), SpdError> {
        let completion = self
            .out_endpoint
            .transfer_blocking(data.to_vec().into(), timeout);
        let _ = completion.into_result()?;
        // Peculiaridad de UMS9117 (spd_dump): si el paquete máximo de
        // salida es 512 y la transferencia es múltiplo de 512, el
        // equipo espera demasiado sin un paquete vacío que señale el
        // fin. Se manda el ZLP detrás. Sin hardware no se puede
        // probar: queda como comportamiento del transporte.
        if self.out_max_packet_size == 512 && !data.is_empty() && data.len() % 512 == 0 {
            let completion = self
                .out_endpoint
                .transfer_blocking(Vec::<u8>::new().into(), timeout);
            let _ = completion.into_result()?;
        }
        Ok(())
    }

    /// Lee un solo paquete bulk IN (como máximo max_packet_size * 4 bytes).
    fn read_raw_packet(&mut self, timeout: Duration) -> Result<Vec<u8>, SpdError> {
        let request_len = (self.max_packet_size * 4).max(64);
        let completion = self
            .in_endpoint
            .transfer_blocking(Buffer::new(request_len), timeout);
        let buffer = completion.into_result()?;
        Ok(buffer.to_vec())
    }

    /// Saca la primera trama HDLC completa del búfer, si la hay.
    /// Descarta la basura anterior al primer 0x7E y las tramas vacías
    /// (dos 0x7E seguidos). Los bytes sobrantes quedan para la próxima.
    /// Iterativo, no recursivo: un flujo largo de 0x7E seguidos
    /// (equipo atascado) desbordaba la pila con la versión recursiva.
    fn extract_frame(&mut self) -> Option<Vec<u8>> {
        loop {
            let start = self.rx_buf.iter().position(|&byte| byte == HDLC_FLAG)?;
            if start > 0 {
                self.rx_buf.drain(..start);
            }
            let end = self.rx_buf[1..]
                .iter()
                .position(|&byte| byte == HDLC_FLAG)?
                + 1;
            if end == 1 {
                self.rx_buf.drain(..1);
                continue;
            }
            let frame: Vec<u8> = self.rx_buf.drain(..=end).collect();
            return Some(frame);
        }
    }

    /// Lee una trama HDLC completa, juntando paquetes bulk hasta el
    /// 0x7E de cierre o hasta el deadline. Un timeout de transferencia
    /// sin bytes nuevos no es un error: se reintenta hasta el deadline.
    pub(crate) fn read_frame_deadline(&mut self, deadline: Instant) -> Result<Vec<u8>, SpdError> {
        loop {
            if let Some(frame) = self.extract_frame() {
                return Ok(frame);
            }
            if self.rx_buf.len() > MAX_FRAME_SIZE {
                return Err(SpdError::Protocol(
                    "frame too large, no closing 0x7E".to_string(),
                ));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(SpdError::Timeout);
            }
            let timeout = (deadline - now).min(Duration::from_secs(5));
            match self.read_raw_packet(timeout) {
                Ok(bytes) => {
                    if !bytes.is_empty() {
                        self.rx_buf.extend_from_slice(&bytes);
                    }
                }
                Err(SpdError::Transfer(TransferError::Cancelled)) => {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
    }
}
