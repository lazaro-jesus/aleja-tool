// protocol.rs — Tramas HDLC, checksums, paquetes BSL y SpdError.
//
// Parte de spreadtrum/ (ver mod.rs): framing y errores del protocolo
// de descarga Unisoc / Spreadtrum, sin tocar el USB.

use std::fmt;

use nusb::transfer::TransferError;

use crate::core::bulk_channel::ChannelError;

/// Delimitador de trama HDLC (0x7E al principio y al final).
pub(crate) const HDLC_FLAG: u8 = 0x7e;
/// Byte de escape HDLC.
const HDLC_ESCAPE: u8 = 0x7d;
/// XOR que se aplica al byte escapado (0x7d -> 0x7d 0x5d, 0x7e -> 0x7d 0x5e).
const HDLC_ESCAPE_XOR: u8 = 0x20;

/// Comandos BSL (host -> dispositivo). Todos en big-endian en el paquete.
pub(crate) const BSL_CMD_CONNECT: u16 = 0x0000;
pub(crate) const BSL_CMD_START_DATA: u16 = 0x0001;
pub(crate) const BSL_CMD_MIDST_DATA: u16 = 0x0002;
pub(crate) const BSL_CMD_END_DATA: u16 = 0x0003;
pub(crate) const BSL_CMD_EXEC_DATA: u16 = 0x0004;
// Comando BSL de reset normal (protocolo SPD).
#[allow(dead_code)]
pub(crate) const BSL_CMD_NORMAL_RESET: u16 = 0x0005;
pub(crate) const BSL_CMD_READ_FLASH: u16 = 0x0006;
pub(crate) const BSL_CMD_CHANGE_BAUD: u16 = 0x0009;
/// BSL_CMD_ERASE_FLASH = 0x0A (spd_cmd.h, "Erase an area of flash";
/// la cabecera de ese fichero lo documenta como
/// BSL_ERASE_FLASH(u32 addr, u32 size)). Verificado 2026-11-17.
pub(crate) const BSL_CMD_ERASE_FLASH: u16 = 0x000a;
/// BSL_CMD_READ_PARTITION = 0x2D (spd_cmd.h, "Partition list"; se
/// envía sin parámetros, ver el diff del commit 6ba15ed de
/// spreadtrum_flash). Verificado 2026-11-17.
pub(crate) const BSL_CMD_READ_PARTITION: u16 = 0x002d;
/// BSL_CMD_READ_CHIP_TYPE = 0x07 (spd_cmd.h, "Read chip type").
/// Sin uso todavía: la identificación del chip se hace con el ID que
/// trae la versión (ver chip.rs); el comando queda documentado para
/// cuando haga falta leerlo directamente.
#[allow(dead_code)]
pub(crate) const BSL_CMD_READ_CHIP_TYPE: u16 = 0x0007;
/// BSL_CMD_KEEP_CHARGE = 0x13 (spd_cmd.h, "Keep charge"): se manda
/// tras el CONNECT posterior a FDL1 si se quiere que el equipo siga
/// cargando mientras FDL está activo (spd_dump: opt-in).
pub(crate) const BSL_CMD_KEEP_CHARGE: u16 = 0x0013;
/// BSL_CMD_DISABLE_TRANSCODE = 0x21 (spd_cmd.h, "Use the non-escape
/// function"): desactiva el escape HDLC en el dispositivo. En el
/// ejemplo del Tiger T310 de spd_dump se manda tras subir FDL2.
pub(crate) const BSL_CMD_DISABLE_TRANSCODE: u16 = 0x0021;

/// Respuestas BSL (dispositivo -> host).
pub(crate) const BSL_REP_ACK: u16 = 0x0080;
pub(crate) const BSL_REP_VER: u16 = 0x0081;
// BSL_REP_READ_FLASH = 0x93, verificado contra spd_cmd.h (rama main,
// commit 3d05825): ahí 0x82 es BSL_REP_INVALID_CMD, no la respuesta de
// lectura. Antes este fichero usaba 0x82 inferido de la secuencia
// 0x80/0x81; con ese valor read_flash() rechazaba cada respuesta válida
// y aceptaba como éxito un "comando inválido". Corregido 2026-11-17.
// Coherencia interna del esquema: las respuestas con datos son el
// comando + 0x8D (READ_FLASH 0x06 -> 0x93, READ_PARTITION 0x2D -> 0xBA,
// READ_CHIP_TYPE 0x07 -> 0x94). El gist ax630tool (otra familia de
// protocolo, solo como corroboración) también da 0x93 para el dato
// de lectura de flash.
pub(crate) const BSL_REP_READ_FLASH: u16 = 0x0093;
/// Respuesta a BSL_CMD_READ_PARTITION: su payload es la tabla de
/// particiones en crudo (ver parse_partition_table).
/// Verificado contra spd_cmd.h (0xBA), 2026-11-17.
pub(crate) const BSL_REP_READ_PARTITION: u16 = 0x00ba;
/// Respuesta que FDL2 devuelve siempre tras ejecutar (está cableada
/// en el propio FDL2): no es un error real; upload_fdl2 la tolera
/// (spd_dump: "Is it always bullshit?"). Verificado contra spd_cmd.h
/// (0x96). Sin uso en código: la lectura tolerante de upload_fdl2 no
/// clasifica la respuesta; queda documentada aquí.
#[allow(dead_code)]
pub(crate) const BSL_REP_INCOMPATIBLE_PARTITION: u16 = 0x0096;
/// Respuesta a BSL_CMD_READ_CHIP_UID (spd_cmd.h, 0xAB). Sin uso
/// todavía: queda documentada para cuando haga falta leer el UID.
#[allow(dead_code)]
pub(crate) const BSL_REP_READ_CHIP_UID: u16 = 0x00ab;
/// Error que devuelve FDL2 cuando rechaza una operación (observado en
/// campo; no siempre es un problema de tamaño, pese al nombre).
pub(crate) const BSL_REP_DOWN_SIZE_ERROR: u16 = 0x008a;
/// Error de configuración de flash tras END_DATA en FDLs de feature
/// phone (SC6531E): en esos FDL la escritura salió bien igualmente.
/// NO se ignora por defecto: sin confirmación de que el chip es ese
/// (ver SpdSession::set_ignore_flash_cfg_error), 0xA4 es un error —
/// la escritura puede no haber caído.
pub(crate) const BSL_FLASH_CFG_ERROR: u16 = 0x00a4;

/// Error del módulo Spreadtrum. Los mensajes van en inglés.
#[derive(Debug)]
pub enum SpdError {
    Usb(String),
    Transfer(TransferError),
    Protocol(String),
    Checksum,
    Timeout,
    // Error de comando no soportado: variante del protocolo SPD que se conserva.
    #[allow(dead_code)]
    Unsupported(String),
    WrongStage(String),
}

impl fmt::Display for SpdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpdError::Usb(message) => write!(f, "USB error: {message}"),
            SpdError::Transfer(error) => write!(f, "transfer error: {error}"),
            SpdError::Protocol(message) => write!(f, "protocol error: {message}"),
            SpdError::Checksum => write!(f, "checksum mismatch"),
            SpdError::Timeout => write!(f, "timeout waiting for device reply"),
            SpdError::Unsupported(message) => write!(f, "unsupported: {message}"),
            SpdError::WrongStage(message) => write!(f, "wrong stage: {message}"),
        }
    }
}

impl std::error::Error for SpdError {}

impl From<nusb::Error> for SpdError {
    fn from(error: nusb::Error) -> Self {
        SpdError::Usb(error.to_string())
    }
}

impl From<TransferError> for SpdError {
    fn from(error: TransferError) -> Self {
        SpdError::Transfer(error)
    }
}

impl From<ChannelError> for SpdError {
    /// Mapeo de los errores de apertura de BulkChannel a SpdError.
    /// Conserva el mensaje y el tipo de cada fallo: Usb y Transfer
    /// llegan tal cual, y NotFound ("no bulk endpoints found") es
    /// Protocol, como lo era en la apertura local anterior.
    /// WrongMode es un error de etapa, no de protocolo: va a
    /// WrongStage para que no se reintente como si fuera un fallo
    /// transitorio de protocolo. Auth y Cancelled no pueden salir
    /// de la apertura y caen también a Protocol por exhaustividad
    /// (SpdError no tiene variante de cancelación y los flujos SPD
    /// no usan el token de Stop).
    fn from(error: ChannelError) -> Self {
        match error {
            ChannelError::Usb(message) => SpdError::Usb(message),
            ChannelError::Transfer(error) => SpdError::Transfer(error),
            ChannelError::NotFound(message) => SpdError::Protocol(message),
            ChannelError::Protocol(message) => SpdError::Protocol(message),
            ChannelError::WrongMode(message) => SpdError::WrongStage(message),
            ChannelError::Auth(message) => SpdError::Protocol(message),
            ChannelError::Cancelled => SpdError::Protocol("cancelled by user".to_string()),
        }
    }
}

/// Fase del checksum: el BootROM usa CRC-16/XMODEM y FDL1/FDL2 usan una
/// suma simple de 16 bits con complemento a uno. Se cambia al ejecutar
/// FDL1 (ver reconnect_after_fdl1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChecksumMode {
    Xmodem,
    Fdl,
}

impl ChecksumMode {
    fn compute(self, data: &[u8]) -> u16 {
        match self {
            ChecksumMode::Xmodem => crc16_xmodem(data),
            ChecksumMode::Fdl => crc16_fdl(data),
        }
    }
}

/// CRC-16/XMODEM: polinomio 0x1021, valor inicial 0, sin reflexión ni
/// XOR final. Es el checksum del BootROM.
fn crc16_xmodem(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Checksum de FDL1/FDL2: suma de palabras de 16 bits en
/// little-endian (el último byte suelto se suma tal cual), se
/// pliegan los acarreos, se complementa a uno y, si la longitud
/// es par, se intercambian los bytes. Es spd_checksum(...,
/// CHK_FIXZERO) de spd_dump (spd_dump.c L537-568), portado tal
/// cual: la versión anterior sumaba palabras big-endian sin
/// byte-swap final, que solo coincide en longitudes pares (el
/// byte-swap es un homomorfismo de la suma en complemento a uno)
/// y fallaba en longitudes impares — justo el último trozo
/// MIDST_DATA de un FDL o de write_flash() cuando el tamaño es
/// impar.
fn crc16_fdl(data: &[u8]) -> u16 {
    let mut crc: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        crc += ((data[i + 1] as u32) << 8) | data[i] as u32;
        i += 2;
    }
    if i < data.len() {
        crc += data[i] as u32;
    }
    crc = (crc >> 16) + (crc & 0xffff);
    crc += crc >> 16;
    let mut crc = !(crc as u16);
    if data.len() % 2 == 0 {
        crc = crc.swap_bytes();
    }
    crc
}

/// Escapa un byte según HDLC (0x7d -> 0x7d 0x5d, 0x7e -> 0x7d 0x5e).
fn escape_byte(byte: u8, out: &mut Vec<u8>) {
    match byte {
        HDLC_FLAG | HDLC_ESCAPE => {
            out.push(HDLC_ESCAPE);
            out.push(byte ^ HDLC_ESCAPE_XOR);
        }
        _ => out.push(byte),
    }
}

/// Construye una trama HDLC completa: 0x7e + paquete escapado + CRC
/// escapado + 0x7e. Ojo: el CRC también se escapa, no solo el paquete;
/// ese es el detalle raro de Unisoc (ver artículo de Opus Spreadtrum).
/// Con transcode desactivado, el paquete y el CRC van en crudo.
pub(crate) fn encode_frame(packet: &[u8], checksum: ChecksumMode, transcode: bool) -> Vec<u8> {
    let crc = checksum.compute(packet);
    let mut out = Vec::with_capacity(packet.len() + 6);
    out.push(HDLC_FLAG);
    if transcode {
        for &byte in packet {
            escape_byte(byte, &mut out);
        }
        for byte in crc.to_be_bytes() {
            escape_byte(byte, &mut out);
        }
    } else {
        out.extend_from_slice(packet);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    out.push(HDLC_FLAG);
    out
}

/// Decodifica una trama HDLC completa (con sus 0x7e) y devuelve el
/// paquete, tras validar el checksum. Primero se des-escapa TODA la
/// trama y luego se separan los dos últimos bytes como CRC.
pub(crate) fn decode_frame(
    frame: &[u8],
    checksum: ChecksumMode,
    transcode: bool,
) -> Result<Vec<u8>, SpdError> {
    if frame.len() < 2 || frame[0] != HDLC_FLAG || frame[frame.len() - 1] != HDLC_FLAG {
        return Err(SpdError::Protocol(
            "frame without 0x7E delimiters".to_string(),
        ));
    }
    let body = &frame[1..frame.len() - 1];
    let unescaped: Vec<u8> = if transcode {
        let mut out = Vec::with_capacity(body.len());
        let mut i = 0;
        while i < body.len() {
            if body[i] == HDLC_ESCAPE {
                if i + 1 >= body.len() {
                    return Err(SpdError::Protocol(
                        "dangling escape byte at end of frame".to_string(),
                    ));
                }
                out.push(body[i + 1] ^ HDLC_ESCAPE_XOR);
                i += 2;
            } else {
                out.push(body[i]);
                i += 1;
            }
        }
        out
    } else {
        body.to_vec()
    };
    if unescaped.len() < 6 {
        return Err(SpdError::Protocol("frame too short".to_string()));
    }
    let (packet, crc_bytes) = unescaped.split_at(unescaped.len() - 2);
    let expected = u16::from_be_bytes([crc_bytes[0], crc_bytes[1]]);
    let actual = checksum.compute(packet);
    if expected != actual {
        return Err(SpdError::Checksum);
    }
    Ok(packet.to_vec())
}

/// Construye un paquete BSL: [tipo u16 BE] [longitud u16 BE] [payload].
/// La longitud es u16: un payload mayor de 64 KiB no cabe en el
/// formato y es error (antes se truncaba en silencio con `as u16`).
pub(crate) fn build_packet(command: u16, payload: &[u8]) -> Result<Vec<u8>, SpdError> {
    if payload.len() > u16::MAX as usize {
        return Err(SpdError::Protocol(format!(
            "BSL packet payload too large: {} bytes (max 65535)",
            payload.len()
        )));
    }
    let mut packet = Vec::with_capacity(4 + payload.len());
    packet.extend_from_slice(&command.to_be_bytes());
    packet.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    packet.extend_from_slice(payload);
    Ok(packet)
}

/// Desmonta un paquete BSL en (tipo, payload). La longitud declarada
/// tiene que coincidir EXACTAMENTE con lo recibido: si faltan bytes
/// o sobran, es un error de protocolo. Antes, los bytes de más se
/// recortaban en silencio y una trama desincronizada (o con la
/// longitud mal declarada) pasaba por válida.
pub(crate) fn parse_packet(packet: &[u8]) -> Result<(u16, Vec<u8>), SpdError> {
    if packet.len() < 4 {
        return Err(SpdError::Protocol("packet too short".to_string()));
    }
    let kind = u16::from_be_bytes([packet[0], packet[1]]);
    let length = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    let payload = &packet[4..];
    if length > payload.len() {
        return Err(SpdError::Protocol(format!(
            "packet length {length} exceeds payload {}",
            payload.len()
        )));
    }
    if length < payload.len() {
        return Err(SpdError::Protocol(format!(
            "packet length {length} is shorter than payload {} (trailing bytes)",
            payload.len()
        )));
    }
    Ok((kind, payload[..length].to_vec()))
}

/// Respuesta BSL ya desmontada: código + datos.
pub(crate) struct SpdReply {
    pub(crate) code: u16,
    pub(crate) data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_packet_accepts_exact_length() {
        let packet = [0x00, 0x80, 0x00, 0x02, 0xaa, 0xbb];
        let (kind, payload) = parse_packet(&packet).expect("exact length must parse");
        assert_eq!(kind, 0x80);
        assert_eq!(payload, vec![0xaa, 0xbb]);
    }

    #[test]
    fn parse_packet_rejects_short_payload() {
        // Declara 4 bytes de payload pero solo trae 2.
        let packet = [0x00, 0x80, 0x00, 0x04, 0xaa, 0xbb];
        let error = parse_packet(&packet).expect_err("short payload must fail");
        assert!(matches!(error, SpdError::Protocol(_)));
    }

    #[test]
    fn parse_packet_rejects_trailing_bytes() {
        // Declara 2 bytes de payload pero trae 4: antes se
        // recortaban en silencio y la trama pasaba por válida.
        let packet = [0x00, 0x80, 0x00, 0x02, 0xaa, 0xbb, 0xcc, 0xdd];
        let error = parse_packet(&packet).expect_err("trailing bytes must fail");
        match error {
            SpdError::Protocol(message) => assert!(message.contains("trailing bytes")),
            other => panic!("expected Protocol error, got {other:?}"),
        }
    }

    #[test]
    fn crc16_fdl_matches_spd_checksum_on_odd_length() {
        // spd_checksum(CHK_FIXZERO) de spd_dump para [01 02 03]:
        // palabra LE 0x0201 + byte suelto 0x03 = 0x0204, complemento
        // 0xFDFB, sin byte-swap (longitud impar). La fórmula vieja
        // (palabras BE, sin swap) daba 0xFEFA y el FDL rechazaba el
        // último trozo impar.
        assert_eq!(crc16_fdl(&[0x01, 0x02, 0x03]), 0xFDFB);
    }

    #[test]
    fn crc16_fdl_matches_old_formula_on_even_length() {
        // En longitudes pares ambas formulaciones coinciden (el
        // byte-swap es un homomorfismo de la suma en complemento
        // a uno): [01 02] da 0xFEFD en las dos.
        assert_eq!(crc16_fdl(&[0x01, 0x02]), 0xFEFD);
        assert_eq!(crc16_fdl(&[]), 0xFFFF);
    }

    #[test]
    fn build_packet_rejects_oversize_payload() {
        let big = vec![0u8; 65536];
        let error = build_packet(0x0000, &big).expect_err("payload over 64 KiB must fail");
        assert!(matches!(error, SpdError::Protocol(_)));
    }

    #[test]
    fn channel_error_wrong_mode_maps_to_wrong_stage() {
        let error = SpdError::from(ChannelError::WrongMode("not in download".to_string()));
        match error {
            SpdError::WrongStage(message) => assert_eq!(message, "not in download"),
            other => panic!("expected WrongStage, got {other:?}"),
        }
    }

    #[test]
    fn channel_error_cancelled_still_maps_to_protocol() {
        let error = SpdError::from(ChannelError::Cancelled);
        match error {
            SpdError::Protocol(message) => assert_eq!(message, "cancelled by user"),
            other => panic!("expected Protocol, got {other:?}"),
        }
    }
}
