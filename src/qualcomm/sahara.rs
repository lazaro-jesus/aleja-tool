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

use super::transport::{u16_le, u32_le, u64_le, EdlChannel, EdlTransport};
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

/// Id Sahara del programmer Firehose (qdl
/// SAHARA_ID_EHOSTDL_IMG): el equipo lo pide con READ_DATA
/// cuando el programmer es la primera imagen multi-imagen.
pub const SAHARA_ID_FIREHOSE_PROGRAMMER: u32 = 13;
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

// Longitudes de los paquetes de Memory Debug / ramdump (qdl
// sahara.c L180-182; bkerler sahara_defs.py): MEM_DEBUG y
// MEM_READ son de 0x10 bytes, MEM_DEBUG64 y MEM_READ64 de 0x18.
pub const SAHARA_MEM_DEBUG_LENGTH: usize = 0x10;
pub const SAHARA_MEM_READ_LENGTH: usize = 0x10;
pub const SAHARA_MEM_DEBUG64_LENGTH: usize = 0x18;
pub const SAHARA_MEM_READ64_LENGTH: usize = 0x18;

// Tamaño de chunk para leer la memoria en ramdump: 512 KiB
// (qdl DEBUG_BLOCK_SIZE, sahara.c L206; bkerler 0x080000).
pub const SAHARA_DEBUG_BLOCK_SIZE: usize = 512 * 1024;
// La tabla de regiones de ramdump no puede pasar de 64 KiB
// (qdl sahara.c L1635-1643).
pub const SAHARA_DEBUG_TABLE_MAX_SIZE: usize = 64 * 1024;
// Tamaño de una entrada de la tabla de regiones: 64 B en 64
// bits, 52 B en 32 bits (qdl sahara_debug_region64;
// bkerler parttbl_64bit / parttbl).
pub const SAHARA_DEBUG_REGION64_SIZE: usize = 64;
pub const SAHARA_DEBUG_REGION32_SIZE: usize = 52;

// Estados de END_OF_IMAGE de autenticación (qdl sahara.c,
// sahara_status_str()): el PBL rechazó el programmer porque
// su firma/hash no verifica contra la clave OEM fusionada.
pub const SAHARA_STATUS_AUTH_HASH_TABLE: u32 = 0x21;
pub const SAHARA_STATUS_AUTH_SEGMENT_HASH: u32 = 0x22;
pub const SAHARA_STATUS_AUTH_NO_HASH_TABLE: u32 = 0x23;
pub const SAHARA_STATUS_AUTH_INIT_FAILED: u32 = 0x2b;
// 0x25 NO es autenticación: "failed to find valid ELF image
// entry address" (qdl sahara.c L493-495).
pub const SAHARA_STATUS_NO_ELF_ENTRY: u32 = 0x25;

// Versión de protocolo que anuncia el host (qdl SAHARA_VERSION 2).
pub const SAHARA_VERSION: u32 = 2;
pub const SAHARA_VERSION_COMPATIBLE: u32 = 1;
pub const SAHARA_SUCCESS: u32 = 0;

// Comandos de modo comando (EXECUTE): lectura de identidad del chip.
pub const SAHARA_CMD_SERIAL_NUM_READ: u32 = 0x01;
pub const SAHARA_CMD_MSM_HW_ID_READ: u32 = 0x02;
pub const SAHARA_CMD_OEM_PK_HASH_READ: u32 = 0x03;
/// Cambia el PBL a descarga DMSS (EXECUTE 0x04, SharpEDLClient
/// SaharaStructs.cs SAHARA_EXEC_CMD_SWITCH_TO_DMSS_DLOAD).
pub const SAHARA_CMD_SWITCH_TO_DMSS_DLOAD: u32 = 0x04;
/// Cambia el PBL a descarga por streaming (EXECUTE 0x05,
/// SAHARA_EXEC_CMD_SWITCH_TO_STREAM_DLOAD).
pub const SAHARA_CMD_SWITCH_TO_STREAM_DLOAD: u32 = 0x05;
/// Lee datos de depuración del PBL (EXECUTE 0x06,
/// SAHARA_EXEC_CMD_READ_DEBUG_DATA).
pub const SAHARA_CMD_READ_DEBUG_DATA: u32 = 0x06;
/// Versión de software del SBL (EXECUTE 0x07,
/// SAHARA_EXEC_CMD_GET_SOFTWARE_VERSION_SBL).
pub const SAHARA_CMD_GET_SOFTWARE_VERSION_SBL: u32 = 0x07;
pub const SAHARA_CMD_READ_CHIP_ID_V3: u32 = 0x0a;

// Tiempos. Sahara usa 5 s por transferencia (como el resto de la
// herramienta); Firehose sigue los tiempos de qdl firehose.c.
// Las lecturas crudas de ramdump usan 30 s por chunk (qdl
// sahara.c L996: qdl_read(..., 30000)), aparte del timeout de
// paquetes de 5 s.
const SAHARA_TIMEOUT: Duration = Duration::from_secs(5);
pub const SAHARA_RAMDUMP_READ_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const EDL_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const EDL_WRITE_CHUNK: usize = 1024 * 1024;

/// Tope de iteraciones del bucle de subida (upload_images): sin
/// deadline global, un equipo que pida datos en bucle ciclaría
/// para siempre. 100.000 iteraciones cubre de sobra cualquier
/// subida legítima (un READ_DATA por trozo).
const UPLOAD_MAX_ITERATIONS: u32 = 100_000;

/// Tope del payload de EXECUTE_DATA (qdl sahara.c rechaza
/// data_len == 0 o mayor que el búfer): un EXECUTE que anuncie
/// más de 1 MiB es un equipo corrupto, no una respuesta real.
const SAHARA_EXECUTE_MAX_DATA: usize = 1024 * 1024;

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

/// Una región de memoria anunciada por el equipo en la tabla de
/// Memory Debug (ramdump). Layout de la entrada (qdl
/// sahara_debug_region64; bkerler parttbl_64bit / parttbl):
/// 64 bits: type u64 @0, addr u64 @8, length u64 @16,
/// region[20] @24, filename[20] @44 (64 B por entrada).
/// 32 bits: type u32 @0, addr u32 @4, length u32 @8,
/// region[20] @12, filename[20] @32 (52 B por entrada).
/// Los campos de nombre pueden no llevar terminador NUL.
/// El primer campo es `type` en qdl y `save_pref` en bkerler;
/// su semántica no está documentada en ninguna de las dos
/// fuentes: se expone tal cual, sin interpretarlo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaharaDebugRegion {
    pub region_type: u64,
    pub addr: u64,
    pub length: u64,
    pub region: String,
    pub filename: String,
}

fn parse_debug_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_debug_region64(entry: &[u8]) -> SaharaDebugRegion {
    SaharaDebugRegion {
        region_type: u64_le(entry, 0),
        addr: u64_le(entry, 8),
        length: u64_le(entry, 16),
        region: parse_debug_string(&entry[24..44]),
        filename: parse_debug_string(&entry[44..64]),
    }
}

fn parse_debug_region32(entry: &[u8]) -> SaharaDebugRegion {
    SaharaDebugRegion {
        region_type: u32_le(entry, 0) as u64,
        addr: u32_le(entry, 4) as u64,
        length: u32_le(entry, 8) as u64,
        region: parse_debug_string(&entry[12..32]),
        filename: parse_debug_string(&entry[32..52]),
    }
}

/// Valida el nombre de fichero de una región de ramdump (qdl
/// sahara.c L927-945): no vacío, sin '/' ni '\'.
fn validate_debug_filename(filename: &str) -> Result<(), ChannelError> {
    if filename.is_empty() {
        return Err(ChannelError::Protocol(
            "memory debug region has an empty filename".to_string(),
        ));
    }
    if filename.contains('/') || filename.contains('\\') {
        return Err(ChannelError::Protocol(format!(
            "unsafe memory debug filename {:?}",
            filename
        )));
    }
    Ok(())
}

/// Error de END_OF_IMAGE según su status (qdl sahara.c,
/// sahara_status_str()). Los estados 0x21/0x22/0x23/0x2b son
/// rechazo de firma por secure boot: ningún reintento del host
/// ayuda, hace falta otro loader firmado para este SoC/OEM.
/// 0x25 NO es autenticación: el ELF no tiene dirección de
/// entrada válida.
fn end_of_image_error(status: u32) -> ChannelError {
    match status {
        SAHARA_STATUS_AUTH_HASH_TABLE
        | SAHARA_STATUS_AUTH_SEGMENT_HASH
        | SAHARA_STATUS_AUTH_NO_HASH_TABLE
        | SAHARA_STATUS_AUTH_INIT_FAILED => ChannelError::Protocol(format!(
            "programmer rejected by secure boot: signature/hash verification failed \
             — this loader is not signed for this device's OEM key; supply the correctly \
             signed loader for this SoC/OEM (END_OF_IMAGE status 0x{:02x})",
            status
        )),
        SAHARA_STATUS_NO_ELF_ENTRY => ChannelError::Protocol(
            "END_OF_IMAGE failed: failed to find valid ELF image entry address (status 0x25)"
                .to_string(),
        ),
        _ => ChannelError::Protocol(format!(
            "END_OF_IMAGE failed with status {} ({})",
            status,
            super::sahara_status::sahara_status_description(status)
        )),
    }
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
    // Box<dyn> como OdinSession (samsung/odin): el transporte
    // real es EdlTransport, pero los tests meten un
    // FakeEdlTransport sin tocar el USB.
    transport: Box<dyn EdlChannel>,
    pub hello: Option<SaharaHello>,
}

impl SaharaSession {
    /// Sesión sobre un transporte ya construido (solo tests:
    /// en producción se abre con open()/open_first()).
    #[cfg(test)]
    pub(crate) fn from_transport(transport: Box<dyn EdlChannel>) -> Self {
        Self {
            transport,
            hello: None,
        }
    }

    /// Abre la sesión Sahara con este dispositivo EDL.
    pub fn open(info: &DeviceInfo) -> Result<Self, ChannelError> {
        Ok(Self {
            transport: Box::new(EdlTransport::open(info)?),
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
    pub fn into_transport(self) -> Box<dyn EdlChannel> {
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

    /// Envía HELLO_RESP (versión 2, compatible 1, status 0,
    /// mismo modo que pidió el equipo). Lo usa el handshake
    /// inicial y también el re-handshake que algunos equipos
    /// hacen entre imágenes de una subida multi-imagen.
    fn send_hello_resp(&mut self, mode: SaharaMode) -> Result<(), ChannelError> {
        let mut payload = Vec::with_capacity(40);
        payload.extend_from_slice(&SAHARA_VERSION.to_le_bytes());
        payload.extend_from_slice(&SAHARA_VERSION_COMPATIBLE.to_le_bytes());
        payload.extend_from_slice(&SAHARA_SUCCESS.to_le_bytes());
        payload.extend_from_slice(&(mode as u32).to_le_bytes());
        payload.extend_from_slice(&[0u8; 24]);
        self.send_packet(SAHARA_HELLO_RESP_CMD, &payload)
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
        let mode = SaharaMode::from_u32(u32_le(&packet, 20)).ok_or_else(|| {
            ChannelError::Protocol(format!(
                "unknown Sahara mode {} in HELLO",
                u32_le(&packet, 20)
            ))
        })?;
        let hello = SaharaHello {
            version: u32_le(&packet, 8),
            compatible: u32_le(&packet, 12),
            max_length: u32_le(&packet, 16),
            mode,
        };
        // HELLO_RESP: versión 2, compatible 1, status 0, mismo modo.
        self.send_hello_resp(mode)?;
        self.hello = Some(hello);
        Ok(hello)
    }

    /// Sube el loader (programmer) respondiendo a los READ_DATA del
    /// equipo hasta END_OF_IMAGE, y después envía DONE. Modo
    /// single-file (como bkerler con un solo .bin/.elf): el único
    /// loader se sirve para CUALQUIER image_id pedido.
    /// Antes hay que haber hecho hello_handshake(). En modo
    /// ImageTxComplete no hay nada que subir (ya está); en modo
    /// Command o MemoryDebug, error (para ramdump, dump_memory()).
    pub fn upload_loader(&mut self, loader: &[u8]) -> Result<(), ChannelError> {
        self.upload_images(&[(0, loader)], true)
    }

    /// Sube varias imágenes Sahara: el equipo pide cada una por su
    /// image_id en READ_DATA/READ_DATA64 y la sesión sirve los
    /// bytes del mapa id → fichero (qdl: id:file por CLI, XML
    /// sahara_config o archivo CPIO; bkerler: <image
    /// image_id="N" image_path="..."/>). El número de imágenes
    /// no se conoce de antemano: lo decide el equipo; la subida
    /// termina solo cuando un DONE_RESP llega con status distinto
    /// de 0 (0 = PENDING, más imágenes; 1 = COMPLETE, como qdl
    /// sahara_run()). Un image_id desconocido se responde con
    /// RESET + error (qdl). Quirk MSM8916 (qdl
    /// sahara_has_done_pending_quirk()): si se suministró
    /// exactamente una imagen con id 13 — o un único fichero en
    /// modo single-file, que es el programmer — un DONE_RESP con
    /// status 0 se trata como completo.
    pub fn upload_loader_multi(
        &mut self,
        images: &[(u32, &[u8])],
    ) -> Result<(), ChannelError> {
        self.upload_images(images, false)
    }

    /// Sube el loader principal más imágenes extra
    /// (multi-imagen): el loader se sirve como imagen 13 (el id
    /// del programmer Firehose en qdl) y cada extra con su id;
    /// si un extra trae id 13, manda el extra. Con extras
    /// vacíos equivale a upload_loader() (sirve el loader para
    /// cualquier id pedido). Las rutas de los extras hay que
    /// leerlas antes (parse_image_map + fs::read en el llamador).
    pub fn upload_loader_with_extras(
        &mut self,
        loader: &[u8],
        extras: &[(u32, &[u8])],
    ) -> Result<(), ChannelError> {
        if extras.is_empty() {
            return self.upload_loader(loader);
        }
        let mut images: Vec<(u32, &[u8])> = extras.to_vec();
        images.push((SAHARA_ID_FIREHOSE_PROGRAMMER, loader));
        self.upload_loader_multi(&images)
    }

    /// Bucle de subida compartido por upload_loader()
    /// (single_file: el único fichero sirve para cualquier id)
    /// y upload_loader_multi() (se busca cada id en el mapa).
    fn upload_images(
        &mut self,
        images: &[(u32, &[u8])],
        single_file: bool,
    ) -> Result<(), ChannelError> {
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
                    "device is in Memory Debug mode, not image transfer; use dump_memory() to read memory"
                        .to_string(),
                ))
            }
        }
        // Quirk MSM8916: una sola imagen con id 13 que reporta
        // DONE_RESP status 0 es completa (qdl). En modo
        // single_file el único fichero ES el programmer (se sirve
        // para cualquier id, incluido el 13), así que el quirk
        // aplica también ahí: antes la condición exigía
        // !single_file y el quirk era inalcanzable en el camino
        // normal upload_loader().
        let msm8916_quirk =
            images.len() == 1 && (single_file || images[0].0 == 13);
        // Resuelve qué bytes servir para un image_id pedido.
        let resolve = |image_id: u32| -> Option<&[u8]> {
            if single_file {
                images.first().map(|(_, bytes)| *bytes)
            } else {
                images
                    .iter()
                    .find(|(id, _)| *id == image_id)
                    .map(|(_, bytes)| *bytes)
            }
        };
        // Tope de iteraciones: un equipo que pida READ_DATA de
        // longitud 0 o DONE_RESP 0 en bucle no debe ciclar para
        // siempre (solo hay timeout por paquete, no deadline
        // global). Una subida legítima es un puñado de miles de
        // iteraciones como mucho (un READ_DATA por trozo).
        let mut iterations: u32 = 0;
        loop {
            iterations = iterations.checked_add(1).ok_or_else(|| {
                ChannelError::Protocol("Sahara upload iteration limit exceeded".to_string())
            })?;
            if iterations > UPLOAD_MAX_ITERATIONS {
                return Err(ChannelError::Protocol(
                    "Sahara upload iteration limit exceeded (device keeps requesting data)"
                        .to_string(),
                ));
            }
            let packet = self.read_packet()?;
            let cmd = u32_le(&packet, 0);
            match cmd {
                SAHARA_HELLO_CMD => {
                    // Algunos equipos re-hacen el handshake entre
                    // imágenes (bkerler: "handle multiple hello
                    // requests"; qdl despacha HELLO_CMD en
                    // cualquier punto del bucle). Se responde
                    // HELLO_RESP con el modo pedido y se sigue.
                    if packet.len() < SAHARA_HELLO_LENGTH {
                        return Err(ChannelError::Protocol(
                            "short HELLO packet during upload".to_string(),
                        ));
                    }
                    let mode = SaharaMode::from_u32(u32_le(&packet, 20)).ok_or_else(|| {
                        ChannelError::Protocol(format!(
                            "unknown Sahara mode {} in HELLO during upload",
                            u32_le(&packet, 20)
                        ))
                    })?;
                    self.send_hello_resp(mode)?;
                    self.hello = Some(SaharaHello {
                        version: u32_le(&packet, 8),
                        compatible: u32_le(&packet, 12),
                        max_length: u32_le(&packet, 16),
                        mode,
                    });
                }
                SAHARA_READ_DATA_CMD => {
                    if packet.len() < SAHARA_READ_DATA_LENGTH {
                        return Err(ChannelError::Protocol("short READ_DATA packet".to_string()));
                    }
                    let image_id = u32_le(&packet, 8);
                    let Some(image) = resolve(image_id) else {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(format!(
                            "device requested unknown image id {}, ensure that all Sahara images are provided",
                            image_id
                        )));
                    };
                    let offset = u32_le(&packet, 12) as usize;
                    let length = u32_le(&packet, 16) as usize;
                    if length == 0 {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(
                            "READ_DATA with zero length (device looping?)".to_string(),
                        ));
                    }
                    let end = offset.checked_add(length).ok_or_else(|| {
                        ChannelError::Protocol("READ_DATA offset overflow".to_string())
                    })?;
                    if end > image.len() {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(format!(
                            "READ_DATA out of range: offset {} length {} (image {} is {} bytes)",
                            offset,
                            length,
                            image_id,
                            image.len()
                        )));
                    }
                    self.transport.write(&image[offset..end])?;
                }
                SAHARA_READ_DATA64_CMD => {
                    if packet.len() < SAHARA_READ_DATA64_LENGTH {
                        return Err(ChannelError::Protocol(
                            "short READ_DATA64 packet".to_string(),
                        ));
                    }
                    let image_id = u32_le(&packet, 8);
                    let Some(image) = resolve(image_id) else {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(format!(
                            "device requested unknown image id {}, ensure that all Sahara images are provided",
                            image_id
                        )));
                    };
                    let offset = u64_le(&packet, 16);
                    let length = u64_le(&packet, 24);
                    if length == 0 {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(
                            "READ_DATA64 with zero length (device looping?)".to_string(),
                        ));
                    }
                    let end = offset.checked_add(length).ok_or_else(|| {
                        ChannelError::Protocol("READ_DATA64 offset overflow".to_string())
                    })?;
                    if end > image.len() as u64 {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(format!(
                            "READ_DATA64 out of range: offset {} length {} (image {} is {} bytes)",
                            offset,
                            length,
                            image_id,
                            image.len()
                        )));
                    }
                    let offset = offset as usize;
                    let end = end as usize;
                    self.transport.write(&image[offset..end])?;
                }
                SAHARA_END_OF_IMAGE_CMD => {
                    if packet.len() < SAHARA_END_OF_IMAGE_LENGTH {
                        return Err(ChannelError::Protocol(
                            "short END_OF_IMAGE packet".to_string(),
                        ));
                    }
                    let status = u32_le(&packet, 12);
                    if status != SAHARA_SUCCESS {
                        return Err(end_of_image_error(status));
                    }
                    self.send_packet(SAHARA_DONE_CMD, &[])?;
                    let done = self.read_packet()?;
                    if u32_le(&done, 0) != SAHARA_DONE_RESP_CMD {
                        return Err(ChannelError::Protocol(
                            "expected DONE_RESPONSE after DONE".to_string(),
                        ));
                    }
                    if done.len() < SAHARA_DONE_RESP_LENGTH {
                        let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
                        return Err(ChannelError::Protocol(
                            "short DONE_RESPONSE packet".to_string(),
                        ));
                    }
                    let status = u32_le(&done, 8);
                    // DONE_RESP.status: 0 = PENDING (el equipo
                    // espera más imágenes: se sigue el bucle),
                    // cualquier valor distinto de 0 = COMPLETE
                    // (qdl: done = status). Quirk MSM8916: una
                    // sola imagen id 13 con status 0 es completa.
                    if status != 0 || msm8916_quirk {
                        return Ok(());
                    }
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

    /// Lee memoria cruda del equipo (primitivo de ramdump,
    /// compartido por la tabla de regiones y por cada región):
    /// envía MEM_READ64 (0x11, 0x18) o MEM_READ (0x0a, 0x10)
    /// en chunks de como máximo 512 KiB y lee exactamente los
    /// bytes pedidos, sin framing de paquete (el equipo
    /// responde con bytes crudos). Timeout de 30 s por chunk.
    fn read_memory_raw(
        &mut self,
        addr: u64,
        length: u64,
        bit64: bool,
    ) -> Result<Vec<u8>, ChannelError> {
        // La capacidad inicial se capa a 1 MiB: `length` viene del
        // equipo y un valor corrupto no debe intentar reservar
        // gigas de RAM de una vez (el vector crece por demanda).
        let mut out = Vec::with_capacity((length as usize).min(1 << 20));
        let mut offset = 0u64;
        while offset < length {
            let chunk_len = (length - offset).min(SAHARA_DEBUG_BLOCK_SIZE as u64);
            let chunk_addr = addr.checked_add(offset).ok_or_else(|| {
                ChannelError::Protocol("memory read address overflow".to_string())
            })?;
            if bit64 {
                let mut payload = Vec::with_capacity(16);
                payload.extend_from_slice(&chunk_addr.to_le_bytes());
                payload.extend_from_slice(&chunk_len.to_le_bytes());
                self.send_packet(SAHARA_MEM_READ64_CMD, &payload)?;
            } else {
                let chunk_addr32 = u32::try_from(chunk_addr).map_err(|_| {
                    ChannelError::Protocol(format!(
                        "memory read address 0x{:x} does not fit in 32 bits",
                        chunk_addr
                    ))
                })?;
                let chunk_len32 = u32::try_from(chunk_len).map_err(|_| {
                    ChannelError::Protocol(format!(
                        "memory read length {} does not fit in 32 bits",
                        chunk_len
                    ))
                })?;
                let mut payload = Vec::with_capacity(8);
                payload.extend_from_slice(&chunk_addr32.to_le_bytes());
                payload.extend_from_slice(&chunk_len32.to_le_bytes());
                self.send_packet(SAHARA_MEM_READ_CMD, &payload)?;
            }
            let chunk = self
                .transport
                .read_exact(chunk_len as usize, SAHARA_RAMDUMP_READ_TIMEOUT)?;
            out.extend_from_slice(&chunk);
            // Cada chunk es como máximo 512 KiB, múltiplo exacto
            // del MPS 512: el equipo envía un ZLP tras él y hay
            // que drenarlo, o envenena la siguiente lectura (qdl
            // sahara.c sahara_debug64_one: lectura extra de 10 ms
            // tras cada chunk).
            self.transport.drain_zlp()?;
            offset += chunk_len;
        }
        Ok(out)
    }

    /// Ramdump (Memory Debug, PID 0x900e): tras un HELLO en
    /// modo 2, lee el paquete MEM_DEBUG64 (0x10) o MEM_DEBUG
    /// (0x09) del equipo, que da la dirección y longitud de la
    /// tabla de regiones en memoria del equipo; lee la tabla
    /// con read_memory_raw(), la parsea, y vuelca cada región
    /// en chunks de 512 KiB invocando on_chunk(región, bytes)
    /// por chunk, sin acumular el volcado entero en RAM. Al
    /// final envía RESET. La elección 32/64 bits sale del
    /// comando que envíe el equipo (MEM_DEBUG vs MEM_DEBUG64),
    /// nunca del HELLO. NO se espera CMD_READY en este flujo
    /// (solo aparece al entrar en modo comando) y NO se
    /// ensambla minidump.elf (seguimiento aparte).
    /// Antes hay que haber hecho hello_handshake() en modo 2.
    pub fn dump_memory<F>(&mut self, mut on_chunk: F) -> Result<Vec<SaharaDebugRegion>, ChannelError>
    where
        F: FnMut(&SaharaDebugRegion, &[u8]) -> Result<(), ChannelError>,
    {
        let hello = self
            .hello
            .ok_or_else(|| ChannelError::Protocol("hello_handshake() first".to_string()))?;
        if hello.mode != SaharaMode::MemoryDebug {
            return Err(ChannelError::Protocol(
                "dump_memory needs Memory Debug mode (HELLO mode 2)".to_string(),
            ));
        }
        let packet = self.read_packet()?;
        let cmd = u32_le(&packet, 0);
        let bit64 = match cmd {
            SAHARA_MEM_DEBUG64_CMD => true,
            SAHARA_MEM_DEBUG_CMD => false,
            _ => {
                return Err(ChannelError::Protocol(format!(
                    "expected MEM_DEBUG (0x09) or MEM_DEBUG64 (0x10), got command 0x{:02x}",
                    cmd
                )));
            }
        };
        let expected_len = if bit64 {
            SAHARA_MEM_DEBUG64_LENGTH
        } else {
            SAHARA_MEM_DEBUG_LENGTH
        };
        if packet.len() != expected_len {
            let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
            return Err(ChannelError::Protocol(format!(
                "malformed MEM_DEBUG{} packet: length {} (expected 0x{:02x})",
                if bit64 { "64" } else { "" },
                packet.len(),
                expected_len
            )));
        }
        let (table_addr, table_length) = if bit64 {
            (u64_le(&packet, 8), u64_le(&packet, 16))
        } else {
            (u32_le(&packet, 8) as u64, u32_le(&packet, 12) as u64)
        };
        if table_length > SAHARA_DEBUG_TABLE_MAX_SIZE as u64 {
            let _ = self.send_packet(SAHARA_RESET_CMD, &[]);
            return Err(ChannelError::Protocol(format!(
                "memory debug table too large: {} bytes (max 64 KiB)",
                table_length
            )));
        }
        // A partir de aquí, cualquier fallo aborta el volcado
        // con RESET (qdl: tras un fallo de lectura de región
        // sigue enviando RESET; tabla mal formada, igual).
        let result = (|| -> Result<Vec<SaharaDebugRegion>, ChannelError> {
            let table = self.read_memory_raw(table_addr, table_length, bit64)?;
            let entry_size = if bit64 {
                SAHARA_DEBUG_REGION64_SIZE
            } else {
                SAHARA_DEBUG_REGION32_SIZE
            };
            if table.len() % entry_size != 0 {
                return Err(ChannelError::Protocol(format!(
                    "memory debug table length {} is not a multiple of the {}-byte entry size",
                    table.len(),
                    entry_size
                )));
            }
            let mut regions = Vec::with_capacity(table.len() / entry_size);
            for chunk in table.chunks_exact(entry_size) {
                let region = if bit64 {
                    parse_debug_region64(chunk)
                } else {
                    parse_debug_region32(chunk)
                };
                validate_debug_filename(&region.filename)?;
                regions.push(region);
            }
            for region in &regions {
                let mut offset = 0u64;
                while offset < region.length {
                    let chunk_len =
                        (region.length - offset).min(SAHARA_DEBUG_BLOCK_SIZE as u64);
                    let data = self.read_memory_raw(
                        region.addr.checked_add(offset).ok_or_else(|| {
                            ChannelError::Protocol("memory read address overflow".to_string())
                        })?,
                        chunk_len,
                        bit64,
                    )?;
                    on_chunk(region, &data)?;
                    offset += chunk_len;
                }
            }
            Ok(regions)
        })();
        match result {
            Ok(regions) => {
                self.reset()?;
                Ok(regions)
            }
            Err(error) => {
                let _ = self.reset();
                Err(error)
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
        if data_length > SAHARA_EXECUTE_MAX_DATA {
            return Err(ChannelError::Protocol(format!(
                "EXECUTE_RESPONSE data_length {} exceeds max {} (device response corrupt?)",
                data_length, SAHARA_EXECUTE_MAX_DATA
            )));
        }
        self.send_packet(SAHARA_EXECUTE_DATA_CMD, &client_cmd.to_le_bytes())?;
        let data = self
            .transport
            .read_exact(data_length, SAHARA_TIMEOUT)?;
        // Si el payload es múltiplo del MPS, el ZLP que sigue
        // envenenaría la próxima lectura Sahara: drenarlo.
        self.transport.drain_zlp()?;
        Ok(data)
    }

    /// Variante de execute() para comandos de cambio de modo
    /// (SWITCH_TO_*): algunos PBL responden EXECUTE_RESPONSE con
    /// data_length 0 (no hay payload que pedir). En ese caso no se
    /// envía EXECUTE_DATA ni se leen datos; si sí hay payload, se
    /// lee igual que en execute(). La referencia solo da los ids de
    /// comando, no la forma de sus respuestas: verificar en hardware.
    fn execute_maybe_data(&mut self, client_cmd: u32) -> Result<Vec<u8>, ChannelError> {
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
            return Ok(Vec::new());
        }
        if data_length > SAHARA_EXECUTE_MAX_DATA {
            return Err(ChannelError::Protocol(format!(
                "EXECUTE_RESPONSE data_length {} exceeds max {} (device response corrupt?)",
                data_length, SAHARA_EXECUTE_MAX_DATA
            )));
        }
        self.send_packet(SAHARA_EXECUTE_DATA_CMD, &client_cmd.to_le_bytes())?;
        let data = self
            .transport
            .read_exact(data_length, SAHARA_TIMEOUT)?;
        self.transport.drain_zlp()?;
        Ok(data)
    }

    /// Versión de software del SBL (modo comando, EXECUTE 0x07):
    /// devuelve los bytes crudos de la respuesta como texto.
    pub fn sbl_software_version(&mut self) -> Result<String, ChannelError> {
        let hello = self
            .hello
            .ok_or_else(|| ChannelError::Protocol("hello_handshake() first".to_string()))?;
        if hello.mode != SaharaMode::Command {
            return Err(ChannelError::Protocol(
                "sbl_software_version needs Command mode (HELLO mode 3)".to_string(),
            ));
        }
        let data = self.execute(SAHARA_CMD_GET_SOFTWARE_VERSION_SBL)?;
        Ok(String::from_utf8_lossy(&data)
            .trim_end_matches('\0')
            .to_string())
    }

    /// Datos de depuración del PBL (modo comando, EXECUTE 0x06):
    /// bytes crudos, sin interpretar (la referencia no documenta
    /// su formato).
    pub fn read_debug_data(&mut self) -> Result<Vec<u8>, ChannelError> {
        let hello = self
            .hello
            .ok_or_else(|| ChannelError::Protocol("hello_handshake() first".to_string()))?;
        if hello.mode != SaharaMode::Command {
            return Err(ChannelError::Protocol(
                "read_debug_data needs Command mode (HELLO mode 3)".to_string(),
            ));
        }
        self.execute(SAHARA_CMD_READ_DEBUG_DATA)
    }

    /// Pide al PBL cambiar a descarga DMSS (modo comando, EXECUTE
    /// 0x04). Tras esto, la sesión Sahara ya no sirve para más
    /// EXECUTE: el equipo deja el modo comando.
    pub fn switch_to_dmss_dload(&mut self) -> Result<(), ChannelError> {
        let hello = self
            .hello
            .ok_or_else(|| ChannelError::Protocol("hello_handshake() first".to_string()))?;
        if hello.mode != SaharaMode::Command {
            return Err(ChannelError::Protocol(
                "switch_to_dmss_dload needs Command mode (HELLO mode 3)".to_string(),
            ));
        }
        self.execute_maybe_data(SAHARA_CMD_SWITCH_TO_DMSS_DLOAD)?;
        Ok(())
    }

    /// Pide al PBL cambiar a descarga por streaming (modo comando,
    /// EXECUTE 0x05). Tras esto, la sesión Sahara ya no sirve para
    /// más EXECUTE: el equipo deja el modo comando.
    pub fn switch_to_stream_dload(&mut self) -> Result<(), ChannelError> {
        let hello = self
            .hello
            .ok_or_else(|| ChannelError::Protocol("hello_handshake() first".to_string()))?;
        if hello.mode != SaharaMode::Command {
            return Err(ChannelError::Protocol(
                "switch_to_stream_dload needs Command mode (HELLO mode 3)".to_string(),
            ));
        }
        self.execute_maybe_data(SAHARA_CMD_SWITCH_TO_STREAM_DLOAD)?;
        Ok(())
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

/// Parsea un mapa de imágenes Sahara en texto ("id:ruta,
/// id:ruta", p. ej. "42:second.bin"): ids decimales, rutas no
/// vacías, sin ids repetidos. Vacío (o solo espacios y comas) =
/// sin imágenes extra. El ':' de la ruta Windows (C:\...) no
/// molesta: se parte solo por el primer ':'.
pub fn parse_image_map(text: &str) -> Result<Vec<(u32, String)>, String> {
    let mut out: Vec<(u32, String)> = Vec::new();
    for item in text.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let Some((id_text, path)) = item.split_once(':') else {
            return Err(format!(
                "\"{item}\": falta \"id:ruta\" (p. ej. 42:second.bin)"
            ));
        };
        let id: u32 = id_text
            .trim()
            .parse()
            .map_err(|_| format!("\"{item}\": el id no es un número"))?;
        let path = path.trim();
        if path.is_empty() {
            return Err(format!("\"{item}\": la ruta está vacía"));
        }
        if out.iter().any(|(seen, _)| *seen == id) {
            return Err(format!("id {id} repetido en el mapa de imágenes"));
        }
        out.push((id, path.to_string()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::transport::FakeEdlTransport;
    use super::*;

    /// Payload de 40 bytes de un HELLO (versión, compatible,
    /// max_length, modo, 24 ceros), como lo manda el equipo.
    fn hello_payload(version: u32, compatible: u32, max_length: u32, mode: u32) -> Vec<u8> {
        let mut payload = Vec::with_capacity(40);
        payload.extend_from_slice(&version.to_le_bytes());
        payload.extend_from_slice(&compatible.to_le_bytes());
        payload.extend_from_slice(&max_length.to_le_bytes());
        payload.extend_from_slice(&mode.to_le_bytes());
        payload.extend_from_slice(&[0u8; 24]);
        payload
    }

    fn hello_packet(mode: u32) -> Vec<u8> {
        build_sahara_packet(
            SAHARA_HELLO_CMD,
            &hello_payload(2, 1, 0x4000, mode),
        )
    }

    /// Sesión con el handshake ya hecho (modo dado, versión 2),
    /// sobre un transporte falso con estos bytes enlatados.
    fn session_with_hello(
        mode: SaharaMode,
        packet_replies: Vec<Vec<u8>>,
        exact_bytes: Vec<u8>,
    ) -> (SaharaSession, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
        let fake = FakeEdlTransport::new(packet_replies, exact_bytes);
        let written = fake.written_handle();
        let mut session = SaharaSession::from_transport(Box::new(fake));
        session.hello = Some(SaharaHello {
            version: 2,
            compatible: 1,
            max_length: 0x4000,
            mode,
        });
        (session, written)
    }

    #[test]
    fn build_sahara_packet_encodes_cmd_length_and_payload() {
        let packet = build_sahara_packet(0x03, &[0x11, 0x22, 0x33]);
        assert_eq!(&packet[0..4], &0x03u32.to_le_bytes());
        assert_eq!(&packet[4..8], &11u32.to_le_bytes());
        assert_eq!(&packet[8..], &[0x11, 0x22, 0x33]);
        // Sin payload, la longitud es solo la cabecera (8).
        let empty = build_sahara_packet(SAHARA_RESET_CMD, &[]);
        assert_eq!(&empty[4..8], &8u32.to_le_bytes());
        assert_eq!(empty.len(), 8);
    }

    #[test]
    fn sahara_mode_from_u32_round_trips() {
        for (value, mode) in [
            (0, SaharaMode::ImageTxPending),
            (1, SaharaMode::ImageTxComplete),
            (2, SaharaMode::MemoryDebug),
            (3, SaharaMode::Command),
        ] {
            assert_eq!(SaharaMode::from_u32(value), Some(mode));
            assert_eq!(mode as u32, value);
        }
        assert_eq!(SaharaMode::from_u32(4), None);
        assert_eq!(SaharaMode::from_u32(u32::MAX), None);
    }

    #[test]
    fn hello_handshake_parses_hello_and_replies_hello_resp() {
        let fake = FakeEdlTransport::new(vec![], hello_packet(0));
        let written = fake.written_handle();
        let mut session = SaharaSession::from_transport(Box::new(fake));
        let hello = session.hello_handshake().expect("handshake");
        assert_eq!(hello.version, 2);
        assert_eq!(hello.compatible, 1);
        assert_eq!(hello.max_length, 0x4000);
        assert_eq!(hello.mode, SaharaMode::ImageTxPending);
        assert!(session.hello.is_some());
        // HELLO_RESP: versión 2, compatible 1, status 0, mismo
        // modo, 24 ceros — construido con el propio builder
        // (round-trip, no un literal a mano).
        let expected = build_sahara_packet(
            SAHARA_HELLO_RESP_CMD,
            &hello_payload(2, 1, 0, 0),
        );
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn hello_handshake_rejects_wrong_command() {
        let packet = build_sahara_packet(SAHARA_READ_DATA_CMD, &[0u8; 12]);
        let fake = FakeEdlTransport::new(vec![], packet);
        let mut session = SaharaSession::from_transport(Box::new(fake));
        let error = session
            .hello_handshake()
            .expect_err("a non-HELLO command must fail");
        assert!(error.to_string().contains("expected Sahara HELLO"), "{error}");
    }

    #[test]
    fn hello_handshake_rejects_wrong_length() {
        let packet = build_sahara_packet(SAHARA_HELLO_CMD, &[0u8; 24]);
        let fake = FakeEdlTransport::new(vec![], packet);
        let mut session = SaharaSession::from_transport(Box::new(fake));
        let error = session
            .hello_handshake()
            .expect_err("a short HELLO must fail");
        assert!(error.to_string().contains("malformed HELLO"), "{error}");
    }

    #[test]
    fn hello_handshake_rejects_unknown_mode() {
        let fake = FakeEdlTransport::new(vec![], hello_packet(7));
        let mut session = SaharaSession::from_transport(Box::new(fake));
        let error = session
            .hello_handshake()
            .expect_err("an unknown mode must fail");
        assert!(error.to_string().contains("unknown Sahara mode 7"), "{error}");
    }

    #[test]
    fn hello_handshake_detects_firehose_greeting_and_pushes_back() {
        let greeting = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><data>".to_vec();
        let fake = FakeEdlTransport::new(vec![], greeting.clone());
        let pending = fake.pending_handle();
        let mut session = SaharaSession::from_transport(Box::new(fake));
        let error = session
            .hello_handshake()
            .expect_err("a Firehose greeting is not a HELLO");
        assert!(
            error.to_string().contains("already running a Firehose programmer"),
            "{error}"
        );
        // Los 8 bytes leídos vuelven a pending para que
        // FirehoseSession::start() los lea.
        let pending: Vec<u8> = pending
            .lock()
            .expect("pending")
            .iter()
            .copied()
            .collect();
        assert_eq!(pending, greeting[..8].to_vec());
    }

    #[test]
    fn upload_loader_serves_read_data_until_end_of_image() {
        let loader: Vec<u8> = (0..8).collect();
        let mut exact = Vec::new();
        // READ_DATA offset 0 len 4, READ_DATA offset 4 len 4.
        for (offset, length) in [(0u32, 4u32), (4u32, 4u32)] {
            let mut payload = Vec::new();
            payload.extend_from_slice(&0u32.to_le_bytes()); // image_id
            payload.extend_from_slice(&offset.to_le_bytes());
            payload.extend_from_slice(&length.to_le_bytes());
            exact.extend_from_slice(&build_sahara_packet(SAHARA_READ_DATA_CMD, &payload));
        }
        // END_OF_IMAGE status 0, DONE_RESP status 1.
        let mut eoi = Vec::new();
        eoi.extend_from_slice(&0u32.to_le_bytes());
        eoi.extend_from_slice(&0u32.to_le_bytes());
        exact.extend_from_slice(&build_sahara_packet(SAHARA_END_OF_IMAGE_CMD, &eoi));
        exact.extend_from_slice(&build_sahara_packet(
            SAHARA_DONE_RESP_CMD,
            &1u32.to_le_bytes(),
        ));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session.upload_loader(&loader).expect("upload");
        // Los datos del loader van crudos, sin framing; al final
        // el DONE (0x05) sin payload.
        let mut expected = loader.clone();
        expected.extend_from_slice(&build_sahara_packet(SAHARA_DONE_CMD, &[]));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn upload_loader_serves_read_data64() {
        let loader: Vec<u8> = (0..16).collect();
        let mut payload = Vec::new();
        payload.extend_from_slice(&0u32.to_le_bytes()); // image_id
        payload.extend_from_slice(&[0u8; 4]); // reservado
        payload.extend_from_slice(&4u64.to_le_bytes()); // offset
        payload.extend_from_slice(&8u64.to_le_bytes()); // length
        let mut exact = build_sahara_packet(SAHARA_READ_DATA64_CMD, &payload);
        let mut eoi = Vec::new();
        eoi.extend_from_slice(&0u32.to_le_bytes());
        eoi.extend_from_slice(&0u32.to_le_bytes());
        exact.extend_from_slice(&build_sahara_packet(SAHARA_END_OF_IMAGE_CMD, &eoi));
        exact.extend_from_slice(&build_sahara_packet(
            SAHARA_DONE_RESP_CMD,
            &1u32.to_le_bytes(),
        ));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session.upload_loader(&loader).expect("upload");
        let mut expected = loader[4..12].to_vec();
        expected.extend_from_slice(&build_sahara_packet(SAHARA_DONE_CMD, &[]));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn upload_loader_rejects_out_of_range_read_data() {
        let loader: Vec<u8> = (0..8).collect();
        let mut payload = Vec::new();
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&6u32.to_le_bytes());
        payload.extend_from_slice(&4u32.to_le_bytes());
        let exact = build_sahara_packet(SAHARA_READ_DATA_CMD, &payload);
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        let error = session
            .upload_loader(&loader)
            .expect_err("offset 6 + len 4 overflows an 8-byte loader");
        assert!(error.to_string().contains("out of range"), "{error}");
        // Antes de fallar manda RESET (0x07) al equipo.
        assert_eq!(
            *written.lock().expect("written"),
            build_sahara_packet(SAHARA_RESET_CMD, &[])
        );
    }

    #[test]
    fn upload_loader_rejects_nonzero_end_of_image_status() {
        let mut eoi = Vec::new();
        eoi.extend_from_slice(&0u32.to_le_bytes());
        eoi.extend_from_slice(&3u32.to_le_bytes());
        let exact = build_sahara_packet(SAHARA_END_OF_IMAGE_CMD, &eoi);
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        let error = session
            .upload_loader(&[0u8; 8])
            .expect_err("END_OF_IMAGE with status 3 must fail");
        assert!(
            error.to_string().contains("END_OF_IMAGE failed with status 3"),
            "{error}"
        );
        assert!(written.lock().expect("written").is_empty());
    }

    #[test]
    fn upload_loader_returns_ok_when_image_already_complete() {
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxComplete, vec![], vec![]);
        session.upload_loader(&[0u8; 8]).expect("nothing to upload");
        assert!(written.lock().expect("written").is_empty());
    }

    #[test]
    fn upload_loader_rejects_command_and_memory_debug_modes() {
        for mode in [SaharaMode::Command, SaharaMode::MemoryDebug] {
            let (mut session, _) = session_with_hello(mode, vec![], vec![]);
            let error = session
                .upload_loader(&[0u8; 8])
                .expect_err("these modes have no image to upload");
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn upload_loader_requires_hello_first() {
        let fake = FakeEdlTransport::new(vec![], vec![]);
        let mut session = SaharaSession::from_transport(Box::new(fake));
        let error = session
            .upload_loader(&[0u8; 8])
            .expect_err("no HELLO yet");
        assert!(error.to_string().contains("hello_handshake() first"), "{error}");
    }

    #[test]
    fn upload_loader_rejects_bad_packet_length() {
        // Cabecera con length 0x10000 (> SAHARA_PACKET_MAX_SIZE).
        let mut header = Vec::new();
        header.extend_from_slice(&SAHARA_READ_DATA_CMD.to_le_bytes());
        header.extend_from_slice(&0x10000u32.to_le_bytes());
        let (mut session, _) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], header);
        let error = session
            .upload_loader(&[0u8; 8])
            .expect_err("a 64 KiB packet length must fail");
        assert!(
            error.to_string().contains("invalid Sahara packet length 65536"),
            "{error}"
        );
    }

    // --- Helpers multi-imagen / ramdump ---

    fn read_data_packet(image_id: u32, offset: u32, length: u32) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&image_id.to_le_bytes());
        payload.extend_from_slice(&offset.to_le_bytes());
        payload.extend_from_slice(&length.to_le_bytes());
        build_sahara_packet(SAHARA_READ_DATA_CMD, &payload)
    }

    fn eoi_packet(image_id: u32, status: u32) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&image_id.to_le_bytes());
        payload.extend_from_slice(&status.to_le_bytes());
        build_sahara_packet(SAHARA_END_OF_IMAGE_CMD, &payload)
    }

    fn done_resp_packet(status: u32) -> Vec<u8> {
        build_sahara_packet(SAHARA_DONE_RESP_CMD, &status.to_le_bytes())
    }

    fn mem_debug64_packet(table_addr: u64, table_length: u64) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&table_addr.to_le_bytes());
        payload.extend_from_slice(&table_length.to_le_bytes());
        build_sahara_packet(SAHARA_MEM_DEBUG64_CMD, &payload)
    }

    fn mem_debug_packet(table_addr: u32, table_length: u32) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&table_addr.to_le_bytes());
        payload.extend_from_slice(&table_length.to_le_bytes());
        build_sahara_packet(SAHARA_MEM_DEBUG_CMD, &payload)
    }

    fn region64_entry(
        region_type: u64,
        addr: u64,
        length: u64,
        region: &str,
        filename: &str,
    ) -> Vec<u8> {
        let mut entry = vec![0u8; SAHARA_DEBUG_REGION64_SIZE];
        entry[0..8].copy_from_slice(&region_type.to_le_bytes());
        entry[8..16].copy_from_slice(&addr.to_le_bytes());
        entry[16..24].copy_from_slice(&length.to_le_bytes());
        entry[24..24 + region.len()].copy_from_slice(region.as_bytes());
        entry[44..44 + filename.len()].copy_from_slice(filename.as_bytes());
        entry
    }

    fn region32_entry(
        region_type: u32,
        addr: u32,
        length: u32,
        region: &str,
        filename: &str,
    ) -> Vec<u8> {
        let mut entry = vec![0u8; SAHARA_DEBUG_REGION32_SIZE];
        entry[0..4].copy_from_slice(&region_type.to_le_bytes());
        entry[4..8].copy_from_slice(&addr.to_le_bytes());
        entry[8..12].copy_from_slice(&length.to_le_bytes());
        entry[12..12 + region.len()].copy_from_slice(region.as_bytes());
        entry[32..32 + filename.len()].copy_from_slice(filename.as_bytes());
        entry
    }

    #[test]
    fn upload_loader_multi_serves_two_images_until_done_resp_complete() {
        let img13: Vec<u8> = (0..8).collect();
        let img42: Vec<u8> = (10..18).collect();
        let mut exact = Vec::new();
        exact.extend_from_slice(&read_data_packet(13, 0, 4));
        exact.extend_from_slice(&eoi_packet(13, 0));
        // DONE_RESP status 0 = PENDING: hay más imágenes.
        exact.extend_from_slice(&done_resp_packet(0));
        exact.extend_from_slice(&read_data_packet(42, 0, 8));
        exact.extend_from_slice(&eoi_packet(42, 0));
        // DONE_RESP status 1 = COMPLETE.
        exact.extend_from_slice(&done_resp_packet(1));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session
            .upload_loader_multi(&[(13, &img13), (42, &img42)])
            .expect("multi-image upload");
        let done = build_sahara_packet(SAHARA_DONE_CMD, &[]);
        let mut expected = img13[0..4].to_vec();
        expected.extend_from_slice(&done);
        expected.extend_from_slice(&img42);
        expected.extend_from_slice(&done);
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn upload_loader_msm8916_quirk_treats_pending_as_complete_single_file() {
        // Quirk MSM8916 también en modo single-file: el único
        // fichero es el programmer, así que DONE_RESP 0 tras la
        // única imagen termina la subida (antes el quirk exigía
        // !single_file y era inalcanzable aquí: la subida seguía
        // leyendo y el saludo Firehose se interpretaba como
        // paquete Sahara o se agotaba el timeout).
        let loader: Vec<u8> = (0..8).collect();
        let mut exact = Vec::new();
        exact.extend_from_slice(&read_data_packet(7, 0, 4));
        exact.extend_from_slice(&eoi_packet(7, 0));
        exact.extend_from_slice(&done_resp_packet(0));
        // Sin el quirk, el equipo pediría el resto del loader
        // aquí; con el quirk, la subida ya terminó y estos bytes
        // no se leen.
        exact.extend_from_slice(&read_data_packet(7, 4, 4));
        exact.extend_from_slice(&eoi_packet(7, 0));
        exact.extend_from_slice(&done_resp_packet(1));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session.upload_loader(&loader).expect("upload");
        let done = build_sahara_packet(SAHARA_DONE_CMD, &[]);
        let mut ordered = loader[0..4].to_vec();
        ordered.extend_from_slice(&done);
        assert_eq!(*written.lock().expect("written"), ordered);
    }

    #[test]
    fn upload_loader_zero_length_read_data_fails() {
        let loader: Vec<u8> = (0..8).collect();
        let exact = read_data_packet(7, 0, 0);
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        let error = session
            .upload_loader(&loader)
            .expect_err("zero-length READ_DATA must fail, not loop");
        assert!(error.to_string().contains("zero length"), "{error}");
        assert_eq!(
            *written.lock().expect("written"),
            build_sahara_packet(SAHARA_RESET_CMD, &[])
        );
    }

    #[test]
    fn upload_loader_multi_answers_rehello_between_images() {
        let img13: Vec<u8> = (0..8).collect();
        let img42: Vec<u8> = (10..18).collect();
        let mut exact = Vec::new();
        exact.extend_from_slice(&read_data_packet(13, 0, 8));
        exact.extend_from_slice(&eoi_packet(13, 0));
        exact.extend_from_slice(&done_resp_packet(0));
        // El equipo re-hace el handshake antes de la 2ª imagen.
        exact.extend_from_slice(&hello_packet(0));
        exact.extend_from_slice(&read_data_packet(42, 0, 8));
        exact.extend_from_slice(&eoi_packet(42, 0));
        exact.extend_from_slice(&done_resp_packet(1));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session
            .upload_loader_multi(&[(13, &img13), (42, &img42)])
            .expect("multi-image upload with re-HELLO");
        let done = build_sahara_packet(SAHARA_DONE_CMD, &[]);
        let hello_resp = build_sahara_packet(
            SAHARA_HELLO_RESP_CMD,
            &hello_payload(2, 1, 0, 0),
        );
        let mut expected = img13.clone();
        expected.extend_from_slice(&done);
        expected.extend_from_slice(&hello_resp);
        expected.extend_from_slice(&img42);
        expected.extend_from_slice(&done);
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn upload_loader_multi_unknown_id_sends_reset_and_fails() {
        let img13: Vec<u8> = (0..8).collect();
        let exact = read_data_packet(99, 0, 4);
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        let error = session
            .upload_loader_multi(&[(13, &img13)])
            .expect_err("unknown image id 99 must fail");
        assert!(
            error.to_string().contains("unknown image id 99"),
            "{error}"
        );
        assert_eq!(
            *written.lock().expect("written"),
            build_sahara_packet(SAHARA_RESET_CMD, &[])
        );
    }

    #[test]
    fn upload_loader_single_file_serves_any_image_id() {
        let loader: Vec<u8> = (0..8).collect();
        let mut exact = Vec::new();
        exact.extend_from_slice(&read_data_packet(42, 2, 4));
        exact.extend_from_slice(&eoi_packet(42, 0));
        exact.extend_from_slice(&done_resp_packet(1));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session.upload_loader(&loader).expect("upload");
        let mut expected = loader[2..6].to_vec();
        expected.extend_from_slice(&build_sahara_packet(SAHARA_DONE_CMD, &[]));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn upload_loader_multi_msm8916_quirk_treats_pending_as_complete() {
        let img13: Vec<u8> = (0..8).collect();
        let mut exact = Vec::new();
        exact.extend_from_slice(&read_data_packet(13, 0, 8));
        exact.extend_from_slice(&eoi_packet(13, 0));
        // DONE_RESP status 0, pero una sola imagen id 13: completa.
        exact.extend_from_slice(&done_resp_packet(0));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session
            .upload_loader_multi(&[(13, &img13)])
            .expect("MSM8916 quirk: single image 13 with DONE_RESP 0 is complete");
        let mut expected = img13.clone();
        expected.extend_from_slice(&build_sahara_packet(SAHARA_DONE_CMD, &[]));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn upload_loader_done_resp_nonzero_status_is_complete() {
        // qdl: done = status, cualquier valor distinto de 0 es completo.
        let loader: Vec<u8> = (0..8).collect();
        let mut exact = Vec::new();
        exact.extend_from_slice(&read_data_packet(0, 0, 8));
        exact.extend_from_slice(&eoi_packet(0, 0));
        exact.extend_from_slice(&done_resp_packet(2));
        let (mut session, _) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session.upload_loader(&loader).expect("status 2 is complete");
    }

    #[test]
    fn end_of_image_auth_statuses_report_signature_rejection() {
        for status in [
            SAHARA_STATUS_AUTH_HASH_TABLE,
            SAHARA_STATUS_AUTH_SEGMENT_HASH,
            SAHARA_STATUS_AUTH_NO_HASH_TABLE,
            SAHARA_STATUS_AUTH_INIT_FAILED,
        ] {
            let exact = eoi_packet(0, status);
            let (mut session, _) =
                session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
            let error = session
                .upload_loader(&[0u8; 8])
                .expect_err("auth failure must fail");
            assert!(
                error
                    .to_string()
                    .contains("programmer rejected by secure boot"),
                "status 0x{:02x}: {error}",
                status
            );
            assert!(
                error.to_string().contains("not signed for this device"),
                "status 0x{:02x}: {error}",
                status
            );
        }
    }

    #[test]
    fn end_of_image_status_0x25_is_elf_entry_error_not_auth() {
        let exact = eoi_packet(0, SAHARA_STATUS_NO_ELF_ENTRY);
        let (mut session, _) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        let error = session
            .upload_loader(&[0u8; 8])
            .expect_err("status 0x25 must fail");
        assert!(
            error
                .to_string()
                .contains("failed to find valid ELF image entry address"),
            "{error}"
        );
        assert!(
            !error.to_string().contains("secure boot"),
            "0x25 is not an auth failure: {error}"
        );
    }

    #[test]
    fn dump_memory_64bit_reads_table_and_regions_then_resets() {
        let table = [
            region64_entry(1, 0x2000, 16, "DDR", "ddr.bin"),
            region64_entry(2, 0x3000, 8, "OCMEM", "ocmem.bin"),
        ]
        .concat();
        let region0: Vec<u8> = (0x20..0x30).collect();
        let region1: Vec<u8> = (0x40..0x48).collect();
        let mut exact = mem_debug64_packet(0x1000, table.len() as u64);
        exact.extend_from_slice(&table);
        exact.extend_from_slice(&region0);
        exact.extend_from_slice(&region1);
        let (mut session, written) =
            session_with_hello(SaharaMode::MemoryDebug, vec![], exact);
        let mut chunks: Vec<(String, Vec<u8>)> = Vec::new();
        let regions = session
            .dump_memory(|region, data| {
                chunks.push((region.filename.clone(), data.to_vec()));
                Ok(())
            })
            .expect("ramdump 64-bit");
        assert_eq!(
            regions,
            vec![
                SaharaDebugRegion {
                    region_type: 1,
                    addr: 0x2000,
                    length: 16,
                    region: "DDR".to_string(),
                    filename: "ddr.bin".to_string(),
                },
                SaharaDebugRegion {
                    region_type: 2,
                    addr: 0x3000,
                    length: 8,
                    region: "OCMEM".to_string(),
                    filename: "ocmem.bin".to_string(),
                },
            ]
        );
        assert_eq!(
            chunks,
            vec![
                ("ddr.bin".to_string(), region0),
                ("ocmem.bin".to_string(), region1),
            ]
        );
        // MEM_READ64(tabla) + MEM_READ64(región 0) +
        // MEM_READ64(región 1) + RESET final.
        let mut expected = Vec::new();
        for (addr, len) in [(0x1000u64, 128u64), (0x2000, 16), (0x3000, 8)] {
            let mut payload = Vec::new();
            payload.extend_from_slice(&addr.to_le_bytes());
            payload.extend_from_slice(&len.to_le_bytes());
            expected.extend_from_slice(&build_sahara_packet(
                SAHARA_MEM_READ64_CMD,
                &payload,
            ));
        }
        expected.extend_from_slice(&build_sahara_packet(SAHARA_RESET_CMD, &[]));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn dump_memory_32bit_reads_table_and_regions_then_resets() {
        let table = [
            region32_entry(1, 0x2000, 16, "DDR", "ddr.bin"),
            region32_entry(2, 0x3000, 8, "OCMEM", "ocmem.bin"),
        ]
        .concat();
        let region0: Vec<u8> = (0x20..0x30).collect();
        let region1: Vec<u8> = (0x40..0x48).collect();
        let mut exact = mem_debug_packet(0x1000, table.len() as u32);
        exact.extend_from_slice(&table);
        exact.extend_from_slice(&region0);
        exact.extend_from_slice(&region1);
        let (mut session, written) =
            session_with_hello(SaharaMode::MemoryDebug, vec![], exact);
        let mut chunks: Vec<(String, Vec<u8>)> = Vec::new();
        let regions = session
            .dump_memory(|region, data| {
                chunks.push((region.filename.clone(), data.to_vec()));
                Ok(())
            })
            .expect("ramdump 32-bit");
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].addr, 0x2000);
        assert_eq!(regions[0].filename, "ddr.bin");
        assert_eq!(regions[1].addr, 0x3000);
        assert_eq!(regions[1].filename, "ocmem.bin");
        assert_eq!(
            chunks,
            vec![
                ("ddr.bin".to_string(), region0),
                ("ocmem.bin".to_string(), region1),
            ]
        );
        let mut expected = Vec::new();
        for (addr, len) in [(0x1000u32, 104u32), (0x2000, 16), (0x3000, 8)] {
            let mut payload = Vec::new();
            payload.extend_from_slice(&addr.to_le_bytes());
            payload.extend_from_slice(&len.to_le_bytes());
            expected.extend_from_slice(&build_sahara_packet(
                SAHARA_MEM_READ_CMD,
                &payload,
            ));
        }
        expected.extend_from_slice(&build_sahara_packet(SAHARA_RESET_CMD, &[]));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn dump_memory_rejects_unsafe_filename() {
        let table = region64_entry(1, 0x2000, 16, "DDR", "a/b.bin");
        let mut exact = mem_debug64_packet(0x1000, table.len() as u64);
        exact.extend_from_slice(&table);
        let (mut session, written) =
            session_with_hello(SaharaMode::MemoryDebug, vec![], exact);
        let error = session
            .dump_memory(|_, _| Ok(()))
            .expect_err("a filename with '/' must fail");
        assert!(error.to_string().contains("unsafe memory debug filename"), "{error}");
        // Al abortar se envía RESET (además del MEM_READ64 de la tabla).
        let written = written.lock().expect("written");
        assert!(
            written.ends_with(&build_sahara_packet(SAHARA_RESET_CMD, &[])),
            "written: {written:?}"
        );
    }

    #[test]
    fn dump_memory_requires_memory_debug_mode() {
        let (mut session, _) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], vec![]);
        let error = session
            .dump_memory(|_, _| Ok(()))
            .expect_err("dump_memory needs mode 2");
        assert!(
            error.to_string().contains("Memory Debug mode"),
            "{error}"
        );
    }

    #[test]
    fn dump_memory_rejects_wrong_mem_debug_length() {
        // MEM_DEBUG64 con longitud 0x10 en vez de 0x18.
        let packet = build_sahara_packet(SAHARA_MEM_DEBUG64_CMD, &[0u8; 8]);
        let (mut session, written) =
            session_with_hello(SaharaMode::MemoryDebug, vec![], packet);
        let error = session
            .dump_memory(|_, _| Ok(()))
            .expect_err("a short MEM_DEBUG64 must fail");
        assert!(error.to_string().contains("malformed MEM_DEBUG64"), "{error}");
        assert_eq!(
            *written.lock().expect("written"),
            build_sahara_packet(SAHARA_RESET_CMD, &[])
        );
    }

    #[test]
    fn chip_id_v3_parses_msm_oem_and_model() {
        let mut data = vec![0u8; 44];
        data[36..40].copy_from_slice(&0x0011_2233u32.to_le_bytes()); // msm_id
        data[40..42].copy_from_slice(&0x0044u16.to_le_bytes()); // oem_id
        data[42..44].copy_from_slice(&0x0055u16.to_le_bytes()); // model_id
        let mut resp = Vec::new();
        resp.extend_from_slice(&SAHARA_CMD_READ_CHIP_ID_V3.to_le_bytes());
        resp.extend_from_slice(&44u32.to_le_bytes());
        let mut exact = build_sahara_packet(SAHARA_EXECUTE_RESP_CMD, &resp);
        exact.extend_from_slice(&data);
        let fake = FakeEdlTransport::new(vec![], exact);
        let written = fake.written_handle();
        let mut session = SaharaSession::from_transport(Box::new(fake));
        session.hello = Some(SaharaHello {
            version: 3,
            compatible: 1,
            max_length: 0x4000,
            mode: SaharaMode::Command,
        });
        let chip = session.chip_id().expect("chip id");
        assert_eq!(chip.msm_id, 0x0011_2233);
        assert_eq!(chip.oem_id, 0x0044);
        assert_eq!(chip.model_id, 0x0055);
        // EXECUTE (0x0d) con 0x0a y EXECUTE_DATA (0x0f) con 0x0a.
        let mut expected = build_sahara_packet(
            SAHARA_EXECUTE_CMD,
            &SAHARA_CMD_READ_CHIP_ID_V3.to_le_bytes(),
        );
        expected.extend_from_slice(&build_sahara_packet(
            SAHARA_EXECUTE_DATA_CMD,
            &SAHARA_CMD_READ_CHIP_ID_V3.to_le_bytes(),
        ));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn chip_id_v2_reads_hw_id() {
        let mut data = vec![0u8; 8];
        data[0..4].copy_from_slice(&0xaabb_ccddu32.to_le_bytes()); // oem/model
        data[4..8].copy_from_slice(&0x1122_3344u32.to_le_bytes()); // msm_id
        let mut resp = Vec::new();
        resp.extend_from_slice(&SAHARA_CMD_MSM_HW_ID_READ.to_le_bytes());
        resp.extend_from_slice(&8u32.to_le_bytes());
        let mut exact = build_sahara_packet(SAHARA_EXECUTE_RESP_CMD, &resp);
        exact.extend_from_slice(&data);
        let fake = FakeEdlTransport::new(vec![], exact);
        let mut session = SaharaSession::from_transport(Box::new(fake));
        session.hello = Some(SaharaHello {
            version: 2,
            compatible: 1,
            max_length: 0x4000,
            mode: SaharaMode::Command,
        });
        let chip = session.chip_id().expect("chip id");
        assert_eq!(chip.msm_id, 0x1122_3344);
        assert_eq!(chip.oem_id, 0xaabb_ccdd);
        assert_eq!(chip.model_id, 0);
    }

    #[test]
    fn chip_id_requires_command_mode() {
        let (mut session, _) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], vec![]);
        let error = session.chip_id().expect_err("not Command mode");
        assert!(error.to_string().contains("chip_id needs Command mode"), "{error}");
    }

    /// Respuesta EXECUTE enlatada: EXECUTE_RESP (0x0e) con
    /// (client_cmd, data_length) + data_length bytes de datos.
    fn execute_resp_packet(client_cmd: u32, data: &[u8]) -> Vec<u8> {
        let mut resp = Vec::new();
        resp.extend_from_slice(&client_cmd.to_le_bytes());
        resp.extend_from_slice(&(data.len() as u32).to_le_bytes());
        let mut packet = build_sahara_packet(SAHARA_EXECUTE_RESP_CMD, &resp);
        packet.extend_from_slice(data);
        packet
    }

    #[test]
    fn sbl_software_version_returns_payload_as_text() {
        let (mut session, written) = session_with_hello(
            SaharaMode::Command,
            vec![],
            execute_resp_packet(SAHARA_CMD_GET_SOFTWARE_VERSION_SBL, b"v1.2.3\0"),
        );
        let version = session.sbl_software_version().expect("version");
        assert_eq!(version, "v1.2.3");
        // EXECUTE (0x0d) con 0x07 y EXECUTE_DATA (0x0f) con 0x07.
        let mut expected = build_sahara_packet(
            SAHARA_EXECUTE_CMD,
            &SAHARA_CMD_GET_SOFTWARE_VERSION_SBL.to_le_bytes(),
        );
        expected.extend_from_slice(&build_sahara_packet(
            SAHARA_EXECUTE_DATA_CMD,
            &SAHARA_CMD_GET_SOFTWARE_VERSION_SBL.to_le_bytes(),
        ));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn read_debug_data_returns_raw_bytes() {
        let (mut session, _) = session_with_hello(
            SaharaMode::Command,
            vec![],
            execute_resp_packet(SAHARA_CMD_READ_DEBUG_DATA, &[1, 2, 3]),
        );
        let data = session.read_debug_data().expect("debug data");
        assert_eq!(data, vec![1, 2, 3]);
    }

    #[test]
    fn execute_rejects_huge_data_length_before_reading() {
        // EXECUTE_RESP que anuncia 2 MiB (más que el tope de 1 MiB):
        // debe fallar antes de mandar EXECUTE_DATA y sin intentar
        // reservar/leer esos bytes.
        let mut resp = Vec::new();
        resp.extend_from_slice(&SAHARA_CMD_READ_DEBUG_DATA.to_le_bytes());
        resp.extend_from_slice(&(2 * 1024 * 1024u32).to_le_bytes());
        let packet = build_sahara_packet(SAHARA_EXECUTE_RESP_CMD, &resp);
        let (mut session, written) =
            session_with_hello(SaharaMode::Command, vec![], packet);
        let error = session
            .read_debug_data()
            .expect_err("data_length over 1 MiB must fail");
        assert!(error.to_string().contains("exceeds max"), "{error}");
        // Solo el EXECUTE: no se envió EXECUTE_DATA.
        let expected = build_sahara_packet(
            SAHARA_EXECUTE_CMD,
            &SAHARA_CMD_READ_DEBUG_DATA.to_le_bytes(),
        );
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn switch_to_dmss_dload_with_empty_response_sends_no_execute_data() {
        let (mut session, written) = session_with_hello(
            SaharaMode::Command,
            vec![],
            execute_resp_packet(SAHARA_CMD_SWITCH_TO_DMSS_DLOAD, &[]),
        );
        session.switch_to_dmss_dload().expect("switch");
        // Solo el EXECUTE (0x0d) con 0x04: sin EXECUTE_DATA.
        let expected = build_sahara_packet(
            SAHARA_EXECUTE_CMD,
            &SAHARA_CMD_SWITCH_TO_DMSS_DLOAD.to_le_bytes(),
        );
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn switch_to_stream_dload_reads_payload_when_present() {
        let (mut session, written) = session_with_hello(
            SaharaMode::Command,
            vec![],
            execute_resp_packet(SAHARA_CMD_SWITCH_TO_STREAM_DLOAD, &[0xAA, 0xBB]),
        );
        session.switch_to_stream_dload().expect("switch");
        let mut expected = build_sahara_packet(
            SAHARA_EXECUTE_CMD,
            &SAHARA_CMD_SWITCH_TO_STREAM_DLOAD.to_le_bytes(),
        );
        expected.extend_from_slice(&build_sahara_packet(
            SAHARA_EXECUTE_DATA_CMD,
            &SAHARA_CMD_SWITCH_TO_STREAM_DLOAD.to_le_bytes(),
        ));
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn execute_methods_require_command_mode() {
        let (mut session, _) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], vec![]);
        let error = session
            .sbl_software_version()
            .expect_err("not Command mode");
        assert!(error.to_string().contains("needs Command mode"), "{error}");
        let error = session.read_debug_data().expect_err("not Command mode");
        assert!(error.to_string().contains("needs Command mode"), "{error}");
        let error = session
            .switch_to_dmss_dload()
            .expect_err("not Command mode");
        assert!(error.to_string().contains("needs Command mode"), "{error}");
        let error = session
            .switch_to_stream_dload()
            .expect_err("not Command mode");
        assert!(error.to_string().contains("needs Command mode"), "{error}");
    }

    #[test]
    fn parse_image_map_accepts_empty_and_pairs() {
        assert!(parse_image_map("").expect("vacío").is_empty());
        assert!(parse_image_map("  , ").expect("comas").is_empty());
        let map = parse_image_map("42:second.bin").expect("un par");
        assert_eq!(map, vec![(42, "second.bin".to_string())]);
        let map = parse_image_map("13:prog.elf, 42:C:\\firm\\second.bin").expect("dos pares");
        assert_eq!(
            map,
            vec![
                (13, "prog.elf".to_string()),
                (42, "C:\\firm\\second.bin".to_string())
            ]
        );
    }

    #[test]
    fn parse_image_map_rejects_bad_items() {
        assert!(parse_image_map("second.bin").is_err(), "sin id");
        assert!(parse_image_map("xx:second.bin").is_err(), "id no numérico");
        assert!(parse_image_map("42:").is_err(), "ruta vacía");
        assert!(parse_image_map("42:a.bin,42:b.bin").is_err(), "id repetido");
    }

    #[test]
    fn upload_loader_with_extras_serves_loader_as_id_13_and_extra_as_42() {
        let loader: Vec<u8> = (0..4).collect();
        let extra: Vec<u8> = (10..14).collect();
        let mut exact = Vec::new();
        exact.extend_from_slice(&read_data_packet(13, 0, 4));
        exact.extend_from_slice(&eoi_packet(13, 0));
        exact.extend_from_slice(&done_resp_packet(0));
        exact.extend_from_slice(&read_data_packet(42, 0, 4));
        exact.extend_from_slice(&eoi_packet(42, 0));
        exact.extend_from_slice(&done_resp_packet(1));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session
            .upload_loader_with_extras(&loader, &[(42, &extra)])
            .expect("upload with extras");
        let done = build_sahara_packet(SAHARA_DONE_CMD, &[]);
        let mut expected = loader.clone();
        expected.extend_from_slice(&done);
        expected.extend_from_slice(&extra);
        expected.extend_from_slice(&done);
        assert_eq!(*written.lock().expect("written"), expected);
    }

    #[test]
    fn upload_loader_with_extras_without_extras_behaves_like_single_loader() {
        let loader: Vec<u8> = (0..8).collect();
        let mut exact = Vec::new();
        exact.extend_from_slice(&read_data_packet(7, 0, 4));
        exact.extend_from_slice(&eoi_packet(7, 0));
        exact.extend_from_slice(&done_resp_packet(1));
        let (mut session, written) =
            session_with_hello(SaharaMode::ImageTxPending, vec![], exact);
        session
            .upload_loader_with_extras(&loader, &[])
            .expect("upload sin extras");
        let done = build_sahara_packet(SAHARA_DONE_CMD, &[]);
        let mut expected = loader[0..4].to_vec();
        expected.extend_from_slice(&done);
        assert_eq!(*written.lock().expect("written"), expected);
    }
}
