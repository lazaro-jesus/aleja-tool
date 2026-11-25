// Sahara: tabla completa de comandos y sesión del protocolo EDL.
// Superficie completa del protocolo Sahara: comandos, estados y
// sesión (p. ej. MEM_DEBUG/READ64, SWITCH_MODE); no borrar.
#![allow(dead_code)]
// Sahara: handshake y subida del loader (programmer) en EDL.
// El equipo envía HELLO, el host responde HELLO_RESP, el equipo pide
// el loader con READ_DATA y el host envía los bytes pedidos, hasta
// END_OF_IMAGE. El host responde DONE y el equipo confirma con
// DONE_RESP. Si el equipo ya corre un programmer Firehose (saludo
// "<?xm"), hello_handshake lo detecta y lo dice.

use std::time::Duration;

use nusb::{DeviceId, DeviceInfo};

use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::find_device_info;

use super::transport::{u16_le, u32_le, u64_le, EdlTransport};
use super::{find_first_edl_device_info, FIREHOSE_GREETING_MAGIC};

// Comandos Sahara (qdl sahara.c). Todos los valores little-endian.
pub const SAHARA_HELLO_CMD: u32 = 0x01;
pub const SAHARA_HELLO_RESP_CMD: u32 = 0x02;
pub const SAHARA_READ_DATA_CMD: u32 = 0x03;
pub const SAHARA_END_OF_IMAGE_CMD: u32 = 0x04;
pub const SAHARA_DONE_CMD: u32 = 0x05;
pub const SAHARA_DONE_RESP_CMD: u32 = 0x06;
pub const SAHARA_RESET_CMD: u32 = 0x07;
pub const SAHARA_RESET_RESP_CMD: u32 = 0x08;
pub const SAHARA_MEM_DEBUG_CMD: u32 = 0x09;
pub const SAHARA_MEM_READ_CMD: u32 = 0x0a;
pub const SAHARA_CMD_READY_CMD: u32 = 0x0b;
pub const SAHARA_SWITCH_MODE_CMD: u32 = 0x0c;
pub const SAHARA_EXECUTE_CMD: u32 = 0x0d;
pub const SAHARA_EXECUTE_RESP_CMD: u32 = 0x0e;
pub const SAHARA_EXECUTE_DATA_CMD: u32 = 0x0f;
pub const SAHARA_MEM_DEBUG64_CMD: u32 = 0x10;
pub const SAHARA_MEM_READ64_CMD: u32 = 0x11;
pub const SAHARA_READ_DATA64_CMD: u32 = 0x12;
pub const SAHARA_RESET_STATE_CMD: u32 = 0x13;
pub const SAHARA_WRITE_DATA_CMD: u32 = 0x14;

// Longitudes de paquete Sahara en el cable (qdl sahara.c).
pub const SAHARA_HELLO_LENGTH: usize = 0x30;
pub const SAHARA_READ_DATA_LENGTH: usize = 0x14;
pub const SAHARA_READ_DATA64_LENGTH: usize = 0x20;
pub const SAHARA_END_OF_IMAGE_LENGTH: usize = 0x10;
pub const SAHARA_DONE_LENGTH: usize = 0x08;
pub const SAHARA_DONE_RESP_LENGTH: usize = 0x0c;
pub const SAHARA_RESET_LENGTH: usize = 0x08;
pub const SAHARA_EXECUTE_LENGTH: usize = 0x0c;
pub const SAHARA_EXECUTE_RESP_LENGTH: usize = 16;
pub const SAHARA_PACKET_MAX_SIZE: usize = 0xffff;

// Versión de protocolo que anuncia el host (qdl SAHARA_VERSION 2).
pub const SAHARA_VERSION: u32 = 2;
pub const SAHARA_VERSION_COMPATIBLE: u32 = 1;
pub const SAHARA_SUCCESS: u32 = 0;

// Comandos de modo comando (EXECUTE): lectura de identidad del chip.
pub const SAHARA_CMD_SERIAL_NUM_READ: u32 = 0x01;
pub const SAHARA_CMD_MSM_HW_ID_READ: u32 = 0x02;
pub const SAHARA_CMD_OEM_PK_HASH_READ: u32 = 0x03;
pub const SAHARA_CMD_READ_CHIP_ID_V3: u32 = 0x0a;

// Tiempos. Sahara usa 5 s por transferencia (como el resto de la
// herramienta); Firehose sigue los tiempos de qdl firehose.c.
const SAHARA_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const EDL_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const EDL_WRITE_CHUNK: usize = 1024 * 1024;

pub(crate) const ZLP_DRAIN_TIMEOUT: Duration = Duration::from_millis(100);

/// Modo Sahara, anunciado por el equipo en HELLO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaharaMode {
    ImageTxPending = 0,
    ImageTxComplete = 1,
    MemoryDebug = 2,
    Command = 3,
}

impl SaharaMode {
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(SaharaMode::ImageTxPending),
            1 => Some(SaharaMode::ImageTxComplete),
            2 => Some(SaharaMode::MemoryDebug),
            3 => Some(SaharaMode::Command),
            _ => None,
        }
    }
}

/// Lo que anunció el equipo en HELLO.
#[derive(Debug, Clone, Copy)]
pub struct SaharaHello {
    pub version: u32,
    pub compatible: u32,
    pub max_length: u32,
    pub mode: SaharaMode,
}

/// Identidad del chip, leída en modo comando (EXECUTE).
#[derive(Debug, Clone, Copy)]
pub struct ChipId {
    pub msm_id: u32,
    pub oem_id: u32,
    /// Solo en protocolo v3+; en v2 queda en 0 (el word bajo de
    /// MSM_HW_ID_READ empaqueta oem/model sin separar aquí).
    pub model_id: u32,
}

/// Construye un paquete Sahara: cabecera (cmd, length) + payload.
/// length incluye la cabecera de 8 bytes.
fn build_sahara_packet(cmd: u32, payload: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(8 + payload.len());
    packet.extend_from_slice(&cmd.to_le_bytes());
    packet.extend_from_slice(&((8 + payload.len()) as u32).to_le_bytes());
    packet.extend_from_slice(payload);
    packet
}

/// Sesión Sahara: handshake y subida del loader (programmer).
pub struct SaharaSession {
    transport: EdlTransport,
    pub hello: Option<SaharaHello>,
}

impl SaharaSession {
    /// Abre la sesión Sahara con este dispositivo EDL.
    pub fn open(info: &DeviceInfo) -> Result<Self, ChannelError> {
        Ok(Self {
            transport: EdlTransport::open(info)?,
            hello: None,
        })
    }

    /// Abre la sesión con el primer equipo EDL conectado.
    pub fn open_first() -> Result<Self, ChannelError> {
        let info = find_first_edl_device_info()
            .ok_or_else(|| ChannelError::NotFound("no EDL device found".to_string()))?;
        Self::open(&info)
    }

    /// Abre la sesión con el equipo EDL de este DeviceId (el del evento
    /// del watcher, por ejemplo).
    pub fn open_by_id(id: DeviceId) -> Result<Self, ChannelError> {
        let info = find_device_info(id)
            .ok_or_else(|| ChannelError::NotFound(format!("device {:?} not found", id)))?;
        Self::open(&info)
    }

    /// Devuelve el transporte, para seguir con Firehose después de
    /// subir el loader (o para reintentar de otra forma).
    pub fn into_transport(self) -> EdlTransport {
        self.transport
    }

    /// Lee un paquete Sahara completo (cabecera de 8 bytes + payload
    /// según length). Valida que length sea coherente.
    fn read_packet(&mut self) -> Result<Vec<u8>, ChannelError> {
        let header = self.transport.read_exact(8, SAHARA_TIMEOUT)?;
        let length = u32_le(&header, 4) as usize;
        if length < 8 || length > SAHARA_PACKET_MAX_SIZE {
            return Err(ChannelError::Protocol(format!(
                "invalid Sahara packet length {}",
                length
            )));
        }
        let mut packet = header;
        if length > 8 {
            packet.extend_from_slice(&self.transport.read_exact(length - 8, SAHARA_TIMEOUT)?);
        }
        Ok(packet)
    }

    fn send_packet(&mut self, cmd: u32, payload: &[u8]) -> Result<(), ChannelError> {
        self.transport.write(&build_sahara_packet(cmd, payload))
    }

    /// Handshake Sahara: lee el HELLO del equipo y responde con
    /// HELLO_RESP (versión 2, compatible 1, status 0, mismo modo que
    /// pidió el equipo). Si el equipo ya está en Firehose (los
    /// primeros bytes son "<?xml"), devuelve error y deja esos bytes
    /// en pending para que FirehoseSession::start() los lea.
    pub fn hello_handshake(&mut self) -> Result<SaharaHello, ChannelError> {
        let header = self.transport.read_exact(8, SAHARA_TIMEOUT)?;
        if header[..4] == FIREHOSE_GREETING_MAGIC {
            self.transport.unread(header);
            return Err(ChannelError::Protocol(
                "device is already running a Firehose programmer (XML greeting); use FirehoseSession::start on this transport".to_string(),
            ));
        }
        let cmd = u32_le(&header, 0);
        let length = u32_le(&header, 4) as usize;
        if cmd != SAHARA_HELLO_CMD {
            return Err(ChannelError::Protocol(format!(
                "expected Sahara HELLO (0x01), got command 0x{:02x}",
                cmd
            )));
        }
        if length != SAHARA_HELLO_LENGTH {
            return Err(ChannelError::Protocol(format!(
                "malformed HELLO packet: length {} (expected 0x30)",
                length
            )));
        }
        let mut packet = header;
        packet.extend_from_slice(&self.transport.read_exact(length - 8, SAHARA_TIMEOUT)?);
        let hello = SaharaHello {
            version: u32_le(&packet, 8),
            compatible: u32_le(&packet, 12),
            max_length: u32_le(&packet, 16),
            mode: SaharaMode::from_u32(u32_le(&packet, 20)).ok_or_else(|| {
                ChannelError::Protocol(format!(
                    "unknown Sahara mode {} in HELLO",
                    u32_le(&packet, 20)
                ))
            })?,
        };
        // HELLO_RESP: versión 2, compatible 1, status 0, mismo modo.
        let mut payload = Vec::with_capacity(40);
        payload.extend_from_slice(&SAHARA_VERSION.to_le_bytes());
        payload.extend_from_slice(&SAHARA_VERSION_COMPATIBLE.to_le_bytes());
        payload.extend_from_slice(&SAHARA_SUCCESS.to_le_bytes());
        payload.extend_from_slice(&(hello.mode as u32).to_le_bytes());
        payload.extend_from_slice(&[0u8; 24]);
        self.send_packet(SAHARA_HELLO_RESP_CMD, &payload)?;
        self.hello = Some(hello);
        Ok(hello)
    }

    /// Sube el loader (programmer) respondiendo a los READ_DATA del
    /// equipo hasta END_OF_IMAGE, y después envía DONE. Solo vale un
    /// loader: si el equipo pide otra imagen (DONE_RESP con status 0),
    /// devuelve error (multi-imagen no soportado).
    /// Antes hay que haber hecho hello_handshake(). En modo
    /// ImageTxComplete no hay nada que subir (ya está); en modo
    /// Command o MemoryDebug, error.
    pub fn upload_loader(&mut self, loader: &[u8]) -> Result<(), ChannelError> {
        let hello = self
            .hello
            .ok_or_else(|| ChannelError::Protocol("hello_handshake() first".to_string()))?;
        match hello.mode {
            SaharaMode::ImageTxComplete => return Ok(()),
            SaharaMode::ImageTxPending => {}
            SaharaMode::Command => {
                return Err(ChannelError::Protocol(
                    "device is in Command mode, not image transfer".to_string(),
                ))
            }
            SaharaMode::MemoryDebug => {
                return Err(ChannelError::Protocol(
                    "device is in Memory Debug mode (ramdump not supported)".to_string(),
                ))
            }
        }
        loop {
            let packet = self.read_packet()?;
            let cmd = u32_le(&packet, 0);
            match cmd {
                SAHARA_READ_DATA_CMD => {
                    if packet.len() < SAHARA_READ_DATA_LENGTH {
                        return Err(ChannelError::Protocol("short READ_DATA packet".to_string()));
                    }
                    let offset = u32_le(&packet, 12) as usize;
                    let length = u32_le(&packet, 16) as usize;
                    // Modo single-image de qdl: el id pedido se ignora,
                    // todo se sirve del único loader.
                    let end = offset.checked_add(length).ok_or_else(|| {
                        ChannelError::Protocol("READ_DATA offset overflow".to_string())
                    })?;
                    if end > loader.len() {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(format!(
                            "READ_DATA out of range: offset {} length {} (loader is {} bytes)",
                            offset,
                            length,
                            loader.len()
                        )));
                    }
                    self.transport.write(&loader[offset..end])?;
                }
                SAHARA_READ_DATA64_CMD => {
                    if packet.len() < SAHARA_READ_DATA64_LENGTH {
                        return Err(ChannelError::Protocol(
                            "short READ_DATA64 packet".to_string(),
                        ));
                    }
                    let offset = u64_le(&packet, 16);
                    let length = u64_le(&packet, 24);
                    let end = offset.checked_add(length).ok_or_else(|| {
                        ChannelError::Protocol("READ_DATA64 offset overflow".to_string())
                    })?;
                    if end > loader.len() as u64 {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(format!(
                            "READ_DATA64 out of range: offset {} length {} (loader is {} bytes)",
                            offset,
                            length,
                            loader.len()
                        )));
                    }
                    let offset = offset as usize;
                    let end = end as usize;
                    self.transport.write(&loader[offset..end])?;
                }
                SAHARA_END_OF_IMAGE_CMD => {
                    if packet.len() < SAHARA_END_OF_IMAGE_LENGTH {
                        return Err(ChannelError::Protocol(
                            "short END_OF_IMAGE packet".to_string(),
                        ));
                    }
                    let status = u32_le(&packet, 12);
                    if status != SAHARA_SUCCESS {
                        return Err(ChannelError::Protocol(format!(
                            "END_OF_IMAGE failed with status {}",
                            status
                        )));
                    }
                    self.send_packet(SAHARA_DONE_CMD, &[])?;
                    let done = self.read_packet()?;
                    if u32_le(&done, 0) != SAHARA_DONE_RESP_CMD {
                        return Err(ChannelError::Protocol(
                            "expected DONE_RESPONSE after DONE".to_string(),
                        ));
                    }
                    if done.len() < SAHARA_DONE_RESP_LENGTH {
                        return Err(ChannelError::Protocol(
                            "short DONE_RESPONSE packet".to_string(),
                        ));
                    }
                    let status = u32_le(&done, 8);
                    if status == 1 {
                        return Ok(());
                    }
                    return Err(ChannelError::Protocol(
                        "device expects more images (multi-image upload not supported)".to_string(),
                    ));
                }
                SAHARA_RESET_RESP_CMD => {
                    return Err(ChannelError::Protocol(
                        "device reset during upload (RESET_RESPONSE)".to_string(),
                    ));
                }
                _ => {
                    return Err(ChannelError::Protocol(format!(
                        "unexpected Sahara command 0x{:02x} during upload",
                        cmd
                    )));
                }
            }
        }
    }

    /// Envía RESET (0x07) al equipo. El equipo se reinicia y suele
    /// desconectar del USB: después de esto, el transporte ya no sirve.
    pub fn reset(&mut self) -> Result<(), ChannelError> {
        self.send_packet(SAHARA_RESET_CMD, &[])
    }

    /// Una transacción EXECUTE en modo comando: envía EXECUTE con el
    /// client_cmd, espera EXECUTE_RESPONSE con data_length, envía
    /// EXECUTE_DATA y lee data_length bytes crudos.
    fn execute(&mut self, client_cmd: u32) -> Result<Vec<u8>, ChannelError> {
        self.send_packet(SAHARA_EXECUTE_CMD, &client_cmd.to_le_bytes())?;
        let resp = self.read_packet()?;
        if u32_le(&resp, 0) != SAHARA_EXECUTE_RESP_CMD {
            return Err(ChannelError::Protocol(format!(
                "expected EXECUTE_RESPONSE (0x0e), got 0x{:02x}",
                u32_le(&resp, 0)
            )));
        }
        if resp.len() < SAHARA_EXECUTE_RESP_LENGTH {
            return Err(ChannelError::Protocol(
                "short EXECUTE_RESPONSE packet".to_string(),
            ));
        }
        let resp_cmd = u32_le(&resp, 8);
        let data_length = u32_le(&resp, 12) as usize;
        if resp_cmd != client_cmd {
            return Err(ChannelError::Protocol(format!(
                "EXECUTE_RESPONSE for command 0x{:02x}, expected 0x{:02x}",
                resp_cmd, client_cmd
            )));
        }
        if data_length == 0 {
            return Err(ChannelError::Protocol(
                "EXECUTE_RESPONSE with zero data_length".to_string(),
            ));
        }
        self.send_packet(SAHARA_EXECUTE_DATA_CMD, &client_cmd.to_le_bytes())?;
        self.transport.read_exact(data_length, SAHARA_TIMEOUT)
    }

    /// Lee la identidad del chip (modo comando). En protocolo v3+ usa
    /// READ_CHIP_ID_V3 (0x0a, respuesta >= 44 B: msm_id en 36, oem_id
    /// en 40, model_id en 42); en v2 usa MSM_HW_ID_READ (0x02, 8 B:
    /// msm_id es el u32 alto, oem/model el bajo).
    pub fn chip_id(&mut self) -> Result<ChipId, ChannelError> {
        let hello = self
            .hello
            .ok_or_else(|| ChannelError::Protocol("hello_handshake() first".to_string()))?;
        if hello.mode != SaharaMode::Command {
            return Err(ChannelError::Protocol(
                "chip_id needs Command mode (HELLO mode 3)".to_string(),
            ));
        }
        if hello.version >= 3 {
            let data = self.execute(SAHARA_CMD_READ_CHIP_ID_V3)?;
            if data.len() < 44 {
                return Err(ChannelError::Protocol(format!(
                    "CHIP_ID_V3 response too short: {} bytes (expected >= 44)",
                    data.len()
                )));
            }
            let msm_id = u32_le(&data, 36);
            let mut oem_id = u16_le(&data, 40) as u32;
            let model_id = u16_le(&data, 42) as u32;
            if oem_id == 0 && data.len() >= 46 {
                oem_id = u16_le(&data, 44) as u32;
            }
            Ok(ChipId {
                msm_id,
                oem_id,
                model_id,
            })
        } else {
            let data = self.execute(SAHARA_CMD_MSM_HW_ID_READ)?;
            if data.len() < 8 {
                return Err(ChannelError::Protocol(format!(
                    "MSM_HW_ID response too short: {} bytes (expected 8)",
                    data.len()
                )));
            }
            Ok(ChipId {
                msm_id: u32_le(&data, 4),
                oem_id: u32_le(&data, 0),
                model_id: 0,
            })
        }
    }
}
