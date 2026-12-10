#![allow(dead_code)]
// Fases 0-1: superficie pública sin cablear todavía a la
// GUI/consola (fase 4); los tests de cada módulo la ejercitan.
// xiaomi/miassistant/adb.rs — Protocolo ADB por cable, sin
// demonio adb.
//
// Protocolo, endpoint y claves: MiForge / MiAssistantTool
// (Apache 2.0, https://github.com/MiForge/MiAssistantTool).
// Implementación propia en Rust, escrita desde cero a partir
// del protocolo; no se copió código ni comentarios de Python.
//
// El teléfono en modo Mi Assistant habla el mismo protocolo
// que `adb sideload`, pero directo sobre los endpoints bulk:
// sin `adb.exe` de por medio (por eso funciona donde `adb
// sideload` fallaba con `failed to read command: No error`).
//
// Paquete de 24 bytes, little-endian, 6 × u32:
// `cmd, arg0, arg1, data_length, data_checksum (= 0),
// magic (= cmd ^ 0xFFFFFFFF)`. Comandos: CNXN, OPEN, OKAY,
// WRTE, CLSE (los literales ASCII en little-endian).
// Handshake CNXN con versión 0x01000001, maxdata 1 MiB y
// datos `host::\0`; el teléfono responde con su banner, que
// debe empezar por `sideload::` (si no, no es Mi Assistant).
// El maxdata del CNXN de respuesta fija el chunk size del
// sideload (desde miasst v1.5.1; antes era fijo 64 KiB).
// Timeout: 10 s por operación USB.

use std::collections::HashMap;

use crate::core::bulk_channel::{BulkChannel, ChannelError};
use crate::core::cancel::cancel_requested;

use super::types::MiAssistantError;

/// Timeout por operación USB (10 s, como miasst).
pub const USB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Versión ADB que se anuncia en el CNXN.
pub const ADB_VERSION: u32 = 0x01000001;
/// Maxdata que se anuncia en el CNXN (1 MiB).
pub const ADB_MAX_DATA: u32 = 1024 * 1024;
/// Chunk size de reserva si el teléfono no anuncia maxdata.
pub const DEFAULT_CHUNK_SIZE: usize = 64 * 1024;
/// Intentos de lectura del banner tras el CNXN.
const BANNER_ATTEMPTS: usize = 10;
/// Intentos de lectura en `adb_cmd` (como miasst: 12).
const ADB_CMD_ATTEMPTS: usize = 12;
/// Tope de seguridad para el cuerpo de un paquete: las
/// respuestas de `get*:` son texto corto; un length mayor
/// es un equipo hablando de otra cosa.
const MAX_PACKET_DATA: usize = 16 * 1024 * 1024;

/// `CNXN` como u32 little-endian.
pub const CMD_CNXN: u32 = u32::from_le_bytes(*b"CNXN");
/// `OPEN` como u32 little-endian.
pub const CMD_OPEN: u32 = u32::from_le_bytes(*b"OPEN");
/// `OKAY` como u32 little-endian.
pub const CMD_OKAY: u32 = u32::from_le_bytes(*b"OKAY");
/// `WRTE` como u32 little-endian.
pub const CMD_WRTE: u32 = u32::from_le_bytes(*b"WRTE");
/// `CLSE` como u32 little-endian.
pub const CMD_CLSE: u32 = u32::from_le_bytes(*b"CLSE");

/// Un paquete ADB: cabecera de 24 bytes + cuerpo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdbPacket {
    pub cmd: u32,
    pub arg0: u32,
    pub arg1: u32,
    pub data: Vec<u8>,
}

impl AdbPacket {
    /// Serializa el paquete: cabecera de 24 bytes LE
    /// (cmd, arg0, arg1, longitud, checksum 0, magic) + datos.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24 + self.data.len());
        out.extend_from_slice(&self.cmd.to_le_bytes());
        out.extend_from_slice(&self.arg0.to_le_bytes());
        out.extend_from_slice(&self.arg1.to_le_bytes());
        out.extend_from_slice(&(self.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&self.magic().to_le_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    /// `magic = cmd ^ 0xFFFFFFFF`.
    pub fn magic(&self) -> u32 {
        self.cmd ^ 0xFFFF_FFFF
    }

    /// Parsea una cabecera de 24 bytes y su cuerpo. La magic
    /// se verifica: si no es `cmd ^ 0xFFFFFFFF`, no es un
    /// paquete ADB válido.
    pub fn parse(header: &[u8], data: Vec<u8>) -> Result<Self, MiAssistantError> {
        if header.len() < 24 {
            return Err(MiAssistantError::Protocol(format!(
                "short ADB header: {} bytes",
                header.len()
            )));
        }
        let cmd = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let arg0 = u32::from_le_bytes(header[4..8].try_into().unwrap());
        let arg1 = u32::from_le_bytes(header[8..12].try_into().unwrap());
        let length = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        let magic = u32::from_le_bytes(header[20..24].try_into().unwrap());
        if magic != cmd ^ 0xFFFF_FFFF {
            return Err(MiAssistantError::Protocol(format!(
                "invalid ADB packet magic (cmd={cmd:#x})"
            )));
        }
        if data.len() != length {
            return Err(MiAssistantError::Protocol(format!(
                "ADB packet body length mismatch: header says {length}, got {}",
                data.len()
            )));
        }
        Ok(Self {
            cmd,
            arg0,
            arg1,
            data,
        })
    }
}

/// Parsea el banner del CNXN: debe empezar por `sideload::`
/// y trae propiedades `clave=valor` separadas por `;`.
/// Un banner que no es `sideload::` es error: el equipo no
/// está en modo Mi Assistant.
pub fn parse_banner(data: &[u8]) -> Result<HashMap<String, String>, MiAssistantError> {
    let text = String::from_utf8_lossy(data);
    let text = text.trim_end_matches('\0');
    let Some(props) = text.strip_prefix("sideload::") else {
        return Err(MiAssistantError::Protocol(
            "device did not send a valid sideload banner".to_string(),
        ));
    };
    let mut out = HashMap::new();
    for item in props.split(';') {
        if let Some((key, value)) = item.split_once('=') {
            out.insert(key.to_string(), value.to_string());
        }
    }
    Ok(out)
}

/// Valida la respuesta al CNXN: debe ser un paquete
/// CNXN (un WRTE con datos `sideload::` no es un
/// handshake) y su arg1 (maxdata) fija el chunk size: ni
/// cero ni mayor que el maxdata anunciado en el CNXN (1
/// MiB). Devuelve el chunk size y las propiedades del
/// banner `sideload::`.
fn accept_cnxn(packet: &AdbPacket) -> Result<(usize, HashMap<String, String>), MiAssistantError> {
    if packet.cmd != CMD_CNXN {
        return Err(MiAssistantError::Protocol(format!(
            "expected a CNXN packet during the handshake, got cmd={:#x}",
            packet.cmd
        )));
    }
    if packet.arg1 == 0 {
        return Err(MiAssistantError::Protocol(
            "device announced a maxdata of 0 in the CNXN response".to_string(),
        ));
    }
    if packet.arg1 > ADB_MAX_DATA {
        return Err(MiAssistantError::Protocol(format!(
            "device announced a maxdata of {} bytes in the CNXN response, larger than the 1 MiB handshake maximum",
            packet.arg1
        )));
    }
    let banner = parse_banner(&packet.data)?;
    Ok((packet.arg1 as usize, banner))
}

/// Datos de respuesta que aporta un paquete en `adb_cmd`,
/// si los trae: un WRTE con datos, o cualquier otro
/// paquete con datos que no sea OKAY ni CLSE. Las
/// respuestas multi-paquete se concatenan en orden: cada
/// trozo se añade a lo ya recibido, nunca lo sobrescribe.
fn adb_cmd_response_data(packet: &AdbPacket) -> &[u8] {
    match packet.cmd {
        CMD_OKAY | CMD_CLSE => &[],
        _ => packet.data.as_slice(),
    }
}

/// Conexión ADB por cable con un teléfono en Mi Assistant:
/// canal bulk + handshake CNXN + banner + chunk size.
pub struct AdbConnection {
    channel: BulkChannel,
    next_local_id: u32,
    chunk_size: usize,
    banner: HashMap<String, String>,
}

impl AdbConnection {
    /// Handshake sobre un canal bulk ya abierto: envía CNXN
    /// (`host::\0`) y espera el banner `sideload::` (hasta
    /// 10 intentos; los timeouts se reintentan). El maxdata
    /// del CNXN de respuesta fija el chunk size.
    pub fn connect(channel: BulkChannel) -> Result<Self, MiAssistantError> {
        let mut conn = Self {
            channel,
            next_local_id: 1,
            chunk_size: DEFAULT_CHUNK_SIZE,
            banner: HashMap::new(),
        };
        conn.send_packet(CMD_CNXN, ADB_VERSION, ADB_MAX_DATA, b"host::\x00")?;
        let mut banner: Option<HashMap<String, String>> = None;
        for _ in 0..BANNER_ATTEMPTS {
            match conn.read_packet() {
                Ok(packet) => {
                    if packet.data.starts_with(b"sideload::") {
                        let (chunk_size, props) = accept_cnxn(&packet)?;
                        conn.chunk_size = chunk_size;
                        banner = Some(props);
                        break;
                    }
                    // Otro paquete (p. ej. un CNXN sin banner):
                    // se sigue esperando el sideload.
                }
                Err(MiAssistantError::Channel(error)) if error.is_timeout() => continue,
                Err(error) => return Err(error),
            }
            if cancel_requested() {
                return Err(MiAssistantError::Channel(ChannelError::Cancelled));
            }
        }
        let Some(banner) = banner else {
            return Err(MiAssistantError::Protocol(
                "device did not send a valid sideload banner".to_string(),
            ));
        };
        conn.banner = banner;
        Ok(conn)
    }

    /// Tamaño de bloque que fija el teléfono (maxdata del
    /// CNXN de respuesta); lo usa el sideload de la fase 2.
    pub fn chunk_size(&self) -> usize {
        self.chunk_size
    }

    /// Propiedades del banner `sideload::` (`ro.product.*`).
    pub fn banner(&self) -> &HashMap<String, String> {
        &self.banner
    }

    /// Envía un paquete: cabecera de 24 bytes + cuerpo.
    pub fn send_packet(
        &mut self,
        cmd: u32,
        arg0: u32,
        arg1: u32,
        data: &[u8],
    ) -> Result<(), MiAssistantError> {
        let packet = AdbPacket {
            cmd,
            arg0,
            arg1,
            data: data.to_vec(),
        };
        let bytes = packet.to_bytes();
        self.channel
            .write_timeout(&bytes, USB_TIMEOUT)
            .map_err(MiAssistantError::Channel)
    }

    /// Lee un paquete: cabecera de 24 bytes + cuerpo
    /// (según el length de la cabecera). Un timeout es
    /// `ChannelError::Transfer(Cancelled)` (ver `is_timeout`).
    pub fn read_packet(&mut self) -> Result<AdbPacket, MiAssistantError> {
        let header = self
            .channel
            .read_exact_timeout(24, USB_TIMEOUT)
            .map_err(MiAssistantError::Channel)?;
        let length = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        if length > MAX_PACKET_DATA {
            return Err(MiAssistantError::Protocol(format!(
                "ADB packet data length too large: {length}"
            )));
        }
        let data = if length == 0 {
            Vec::new()
        } else {
            self.channel
                .read_exact_timeout(length, USB_TIMEOUT)
                .map_err(MiAssistantError::Channel)?
        };
        AdbPacket::parse(&header, data)
    }

    /// Abre un canal con el servicio dado (`OPEN` con el
    /// nombre + `\0`) y devuelve el id local asignado. Lo
    /// usa `adb_cmd` y el sideload de la fase 2, que habla
    /// por el canal directamente (el teléfono pide bloques
    /// por WRTE en vez de devolver una sola respuesta).
    pub fn open_service(&mut self, service: &str) -> Result<u32, MiAssistantError> {
        let local_id = self.next_local_id;
        self.next_local_id = self.next_local_id.wrapping_add(1).max(1);
        let mut name = service.as_bytes().to_vec();
        name.push(0);
        self.send_packet(CMD_OPEN, local_id, 0, &name)?;
        Ok(local_id)
    }

    /// Ejecuta un servicio ADB (`getsn:`, `reboot:`...):
    /// OPEN con el nombre + `\0`, y lee paquetes hasta 12
    /// intentos: OKAY se confirma, WRTE con datos es la
    /// respuesta, CLSE cierra. La respuesta se devuelve como
    /// texto, sin `\0` final ni `\n` final.
    pub fn adb_cmd(&mut self, service: &str) -> Result<String, MiAssistantError> {
        let local_id = self.open_service(service)?;

        let mut response: Vec<u8> = Vec::new();
        let mut closed = false;
        for _ in 0..ADB_CMD_ATTEMPTS {
            if cancel_requested() {
                return Err(MiAssistantError::Channel(ChannelError::Cancelled));
            }
            let packet = match self.read_packet() {
                Ok(packet) => packet,
                Err(MiAssistantError::Channel(error)) if error.is_timeout() => continue,
                Err(error) => return Err(error),
            };
            // Paquetes de otro canal: se ignoran.
            if packet.arg1 != local_id {
                continue;
            }
            match packet.cmd {
                CMD_CLSE => {
                    closed = true;
                    let _ = self.send_packet(CMD_CLSE, local_id, packet.arg0, &[]);
                    break;
                }
                CMD_OKAY => {
                    let _ = self.send_packet(CMD_OKAY, packet.arg1, packet.arg0, &[]);
                }
                _ => {
                    // WRTE (u otro paquete con datos): sus
                    // datos se añaden a la respuesta
                    // acumulada, en orden; un WRTE no
                    // sobrescribe los trozos anteriores.
                    let data = adb_cmd_response_data(&packet);
                    if !data.is_empty() {
                        response.extend_from_slice(data);
                        if packet.cmd == CMD_WRTE {
                            let _ = self.send_packet(CMD_OKAY, packet.arg1, packet.arg0, &[]);
                        }
                    }
                }
            }
        }

        if response.is_empty() {
            if closed {
                return Err(MiAssistantError::Protocol(format!(
                    "channel closed before receiving response for: {service}"
                )));
            }
            return Err(MiAssistantError::Protocol(format!(
                "no response received for command: {service}"
            )));
        }
        let text = String::from_utf8_lossy(&response);
        let text = text.trim_end_matches('\0');
        let text = text.strip_suffix('\n').unwrap_or(text);
        Ok(text.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_constants_are_ascii_little_endian() {
        assert_eq!(CMD_CNXN, 0x4e58_4e43);
        assert_eq!(CMD_OPEN, 0x4e45_504f);
        assert_eq!(CMD_OKAY, 0x5941_4b4f);
        assert_eq!(CMD_WRTE, 0x4554_5257);
        assert_eq!(CMD_CLSE, 0x4553_4c43);
        assert_eq!(u32::from_le_bytes(*b"CNXN"), CMD_CNXN);
    }

    #[test]
    fn packet_magic_is_cmd_xor_ffffffff() {
        for cmd in [CMD_CNXN, CMD_OPEN, CMD_OKAY, CMD_WRTE, CMD_CLSE] {
            let packet = AdbPacket {
                cmd,
                arg0: 1,
                arg1: 0,
                data: vec![],
            };
            assert_eq!(packet.magic(), cmd ^ 0xFFFF_FFFF);
        }
    }

    #[test]
    fn packet_serializes_to_24_byte_little_endian_header() {
        let packet = AdbPacket {
            cmd: CMD_CNXN,
            arg0: ADB_VERSION,
            arg1: ADB_MAX_DATA,
            data: b"host::\x00".to_vec(),
        };
        let bytes = packet.to_bytes();
        assert_eq!(bytes.len(), 24 + 7);
        assert_eq!(&bytes[0..4], b"CNXN");
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            ADB_VERSION
        );
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            ADB_MAX_DATA
        );
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
            CMD_CNXN ^ 0xFFFF_FFFF
        );
        assert_eq!(&bytes[24..], b"host::\x00");
    }

    #[test]
    fn packet_parse_roundtrips_and_rejects_bad_magic() {
        let packet = AdbPacket {
            cmd: CMD_OPEN,
            arg0: 1,
            arg1: 0,
            data: b"getsn:\x00".to_vec(),
        };
        let bytes = packet.to_bytes();
        let parsed = AdbPacket::parse(&bytes[..24], bytes[24..].to_vec()).unwrap();
        assert_eq!(parsed, packet);

        let mut bad = bytes.clone();
        bad[20] ^= 0xFF;
        assert!(AdbPacket::parse(&bad[..24], bad[24..].to_vec()).is_err());
    }

    #[test]
    fn cnxn_response_packet_parses() {
        // Respuesta CNXN típica: versión, maxdata 1 MiB,
        // banner sideload:: con propiedades.
        let banner = b"sideload::ro.product.model=Redmi Note 14;ro.product.device=tanzanite;ro.product.name=tanzanite_global\x00";
        let packet = AdbPacket {
            cmd: CMD_CNXN,
            arg0: ADB_VERSION,
            arg1: ADB_MAX_DATA,
            data: banner.to_vec(),
        };
        let bytes = packet.to_bytes();
        let parsed = AdbPacket::parse(&bytes[..24], bytes[24..].to_vec()).unwrap();
        assert_eq!(parsed.cmd, CMD_CNXN);
        assert_eq!(parsed.arg1, ADB_MAX_DATA);
        let props = parse_banner(&parsed.data).unwrap();
        assert_eq!(props["ro.product.model"], "Redmi Note 14");
        assert_eq!(props["ro.product.device"], "tanzanite");
        assert_eq!(props["ro.product.name"], "tanzanite_global");
    }

    #[test]
    fn parse_banner_accepts_sideload_and_rejects_other() {
        let props = parse_banner(b"sideload::ro.product.model=X;foo=bar;noequals;").unwrap();
        assert_eq!(props["ro.product.model"], "X");
        assert_eq!(props["foo"], "bar");
        assert_eq!(props.len(), 2);
        assert!(parse_banner(b"device::ro.product.model=X").is_err());
        assert!(parse_banner(b"").is_err());
        assert!(parse_banner(b"sideload::").unwrap().is_empty());
    }

    #[test]
    fn accept_cnxn_validates_command_and_maxdata() {
        let banner = b"sideload::ro.product.model=X\x00";
        // Caso bueno: CNXN con maxdata 64 KiB.
        let packet = AdbPacket {
            cmd: CMD_CNXN,
            arg0: ADB_VERSION,
            arg1: 64 * 1024,
            data: banner.to_vec(),
        };
        let (chunk_size, props) = accept_cnxn(&packet).unwrap();
        assert_eq!(chunk_size, 64 * 1024);
        assert_eq!(props["ro.product.model"], "X");
        // maxdata exacto de 1 MiB: válido.
        let packet = AdbPacket {
            cmd: CMD_CNXN,
            arg0: ADB_VERSION,
            arg1: ADB_MAX_DATA,
            data: banner.to_vec(),
        };
        assert_eq!(accept_cnxn(&packet).unwrap().0, ADB_MAX_DATA as usize);
        // maxdata 0: no es un chunk size válido.
        let packet = AdbPacket {
            cmd: CMD_CNXN,
            arg0: ADB_VERSION,
            arg1: 0,
            data: banner.to_vec(),
        };
        assert!(accept_cnxn(&packet).is_err());
        // maxdata mayor de 1 MiB: más de lo anunciado en
        // el CNXN que se envió.
        let packet = AdbPacket {
            cmd: CMD_CNXN,
            arg0: ADB_VERSION,
            arg1: 2 * 1024 * 1024,
            data: banner.to_vec(),
        };
        assert!(accept_cnxn(&packet).is_err());
        // Otro comando con datos `sideload::` no es un
        // handshake.
        let packet = AdbPacket {
            cmd: CMD_WRTE,
            arg0: 0,
            arg1: ADB_MAX_DATA,
            data: banner.to_vec(),
        };
        assert!(accept_cnxn(&packet).is_err());
        // CNXN sin banner válido: error del parseo.
        let packet = AdbPacket {
            cmd: CMD_CNXN,
            arg0: ADB_VERSION,
            arg1: 1024,
            data: b"device::ro.product.model=X".to_vec(),
        };
        assert!(accept_cnxn(&packet).is_err());
    }

    #[test]
    fn adb_cmd_response_data_accumulates_multi_packet_replies() {
        // Respuesta en 3 WRTE: el contenido completo es la
        // concatenación en orden, no solo el último trozo.
        let mut response = Vec::new();
        for data in [b"ABC".as_slice(), b"DEF".as_slice(), b"G".as_slice()] {
            let packet = AdbPacket {
                cmd: CMD_WRTE,
                arg0: 99,
                arg1: 1,
                data: data.to_vec(),
            };
            response.extend_from_slice(adb_cmd_response_data(&packet));
        }
        assert_eq!(response, b"ABCDEFG");
        // OKAY y CLSE no aportan datos a la respuesta.
        for cmd in [CMD_OKAY, CMD_CLSE] {
            let packet = AdbPacket {
                cmd,
                arg0: 0,
                arg1: 1,
                data: b"xx".to_vec(),
            };
            assert!(adb_cmd_response_data(&packet).is_empty());
        }
    }
}
