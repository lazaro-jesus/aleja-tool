// huawei/vcom.rs — Protocolo DOWNLOAD_VCOM de HiSilicon (modo
// "HUAWEI USB COM 1.0"), por puerto serie.
//
// Port a Rust desde cero, a nivel de protocolo, de las fuentes
// abiertas (sin copiar código):
// - Potato.ImageFlasher (GPLv3, mashed-potatoes), basado en
//   penn5/hisi-idt (MIT): tramas head/data/tail, ACK 0xAA,
//   CRC-16/XMODEM, 115200 baudios, trozos de 1024 bytes.
// - hisi-idt/imageflasher.py: mismo protocolo; confirma el
//   CRC con binascii.crc_hqx (XMODEM) y el VID/PID 12D1:3609.
//   Su trama de inicio ("start frame", FE 00 FF 01 + len 4 +
//   addr 0x201) NO se envía aquí: PotatoNV no la manda y
//   funciona; queda documentada en docs/huawei.md.
//
// El protocolo sube imágenes de bootloader a RAM (no escribe
// flash): cada imagen va con su dirección de carga, en tramas
// de hasta 1024 bytes, cada trama con su CRC y su ACK. Si una
// trama no recibe 0xAA, la subida falla: no se reintenta a
// ciegas (un bootloader a medias en RAM no arranca).
//
// Las imágenes en sí (xloader, fastboot) son propiedad de
// Huawei y NO se embeben: las aporta el usuario en
// huawei-bootloaders/ (ver assets.rs y manifest.rs).

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use crate::core::bulk_channel::{io_err, serial_err, ChannelError};
use crate::core::cancel::cancel_requested;

/// VID/PID del modo descarga HiSilicon (HUAWEI USB COM 1.0).
pub const VCOM_VENDOR_ID: u16 = 0x12D1;
pub const VCOM_PRODUCT_ID: u16 = 0x3609;
/// Baudios del puerto serie DOWNLOAD_VCOM.
pub const VCOM_BAUD_RATE: u32 = 115_200;
/// Timeout por trama (lectura del ACK y escrituras).
pub const VCOM_FRAME_TIMEOUT: Duration = Duration::from_millis(1000);
/// Tamaño máximo de datos por trama (Potato.ImageFlasher:
/// MAX_DATA_LEN = 0x400).
pub const VCOM_MAX_DATA_LEN: usize = 0x400;
/// ACK que el equipo devuelve tras cada trama.
pub const VCOM_ACK: u8 = 0xAA;

/// Cabecera de la trama head: FE 00 FF 01.
const HEAD_MAGIC: [u8; 4] = [0xFE, 0x00, 0xFF, 0x01];
/// Cabecera de las tramas de datos: DA.
const DATA_MAGIC: [u8; 1] = [0xDA];
/// Cabecera de la trama tail: ED.
const TAIL_MAGIC: [u8; 1] = [0xED];

/// Tabla CRC-16/XMODEM (polinomio 0x1021, init 0), generada
/// en tiempo de compilación desde el polinomio: es el mismo
/// algoritmo que binascii.crc_hqx y que la tabla de CRC.cs
/// (el estándar, no una tabla copiada).
const CRC_TABLE: [u16; 256] = build_crc_table();

const fn build_crc_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

/// CRC-16/XMODEM de `data`: init 0, polinomio 0x1021, sin
/// reflejo ni XOR final, con dos bytes cero añadidos al final
/// (el algoritmo de crc_hqx / de CRC.cs: el bucle principal
/// y luego dos iteraciones con byte 0).
pub fn crc16_xmodem(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc = ((crc << 8) | u16::from(byte)) ^ CRC_TABLE[((crc >> 8) & 0xFF) as usize];
    }
    for _ in 0..2 {
        crc = (crc << 8) ^ CRC_TABLE[((crc >> 8) & 0xFF) as usize];
    }
    crc
}

/// Trama head: magic + longitud (BE) + dirección (BE) + CRC16
/// (BE). La longitud es el tamaño total de la imagen.
pub fn head_frame(length: u32, address: u32) -> Vec<u8> {
    let mut frame = Vec::with_capacity(14);
    frame.extend_from_slice(&HEAD_MAGIC);
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(&address.to_be_bytes());
    append_crc(&mut frame);
    frame
}

/// Trama de datos: DA + nº de secuencia + su complemento +
/// datos + CRC16 (BE). La secuencia empieza en 1.
pub fn data_frame(sequence: u8, data: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(data.len() + 5);
    frame.extend_from_slice(&DATA_MAGIC);
    frame.push(sequence);
    frame.push(!sequence);
    frame.extend_from_slice(data);
    append_crc(&mut frame);
    frame
}

/// Trama tail: ED + nº de secuencia + su complemento + CRC16
/// (BE). La secuencia es la última de datos + 1.
pub fn tail_frame(sequence: u8) -> Vec<u8> {
    let mut frame = Vec::with_capacity(5);
    frame.extend_from_slice(&TAIL_MAGIC);
    frame.push(sequence);
    frame.push(!sequence);
    append_crc(&mut frame);
    frame
}

/// Añade el CRC16 (BE) de lo acumulado hasta ahora.
fn append_crc(frame: &mut Vec<u8>) {
    let crc = crc16_xmodem(frame);
    frame.extend_from_slice(&crc.to_be_bytes());
}

/// Cualquier cosa que se pueda leer y escribir (el puerto
/// serie real o un doble de pruebas): la subida solo necesita
/// escribir tramas y leer el ACK de un byte.
pub trait SerialIo: Read + Write {}

impl<T: Read + Write + ?Sized> SerialIo for T {}

/// Envía una trama (ya con CRC) y exige el ACK 0xAA.
/// Descarta lo que quede en los búferes tras leer el ACK,
/// como hace ImageFlasher (DiscardInBuffer/DiscardOutBuffer).
fn send_frame(io: &mut (impl SerialIo + ?Sized), frame: &[u8]) -> Result<(), ChannelError> {
    io.write_all(frame).map_err(io_err)?;
    io.flush().map_err(io_err)?;
    let mut ack = [0u8; 1];
    io.read_exact(&mut ack).map_err(io_err)?;
    if ack[0] != VCOM_ACK {
        return Err(ChannelError::Protocol(format!(
            "invalid ACK from device: ACK={:02X}; expected={:02X}",
            ack[0], VCOM_ACK
        )));
    }
    Ok(())
}

/// Sube `data` a `address` por DOWNLOAD_VCOM: trama head,
/// tramas de datos de 1024 bytes (la última con lo que
/// quede) y trama tail. `on_progress` recibe el porcentaje
/// (0–100) tras cada trama de datos. Si el usuario pulsa
/// Stop, se aborta limpio entre tramas.
pub fn upload_bytes(
    io: &mut (impl SerialIo + ?Sized),
    data: &[u8],
    address: u32,
    on_progress: &mut dyn FnMut(u8),
) -> Result<(), ChannelError> {
    if data.is_empty() {
        return Err(ChannelError::Protocol(
            "cannot upload an empty image".to_string(),
        ));
    }
    let length = data.len();
    let total_frames = length.div_ceil(VCOM_MAX_DATA_LEN);
    send_frame(io, &head_frame(length as u32, address))?;
    let mut sent = 0usize;
    let mut sequence: u8 = 0;
    for chunk in data.chunks(VCOM_MAX_DATA_LEN) {
        if cancel_requested() {
            return Err(ChannelError::Cancelled);
        }
        sequence = sequence.wrapping_add(1);
        send_frame(io, &data_frame(sequence, chunk))?;
        sent += 1;
        on_progress(((sent * 100) / total_frames) as u8);
    }
    on_progress(100);
    send_frame(io, &tail_frame(sequence.wrapping_add(1)))?;
    Ok(())
}

/// Subida de un bootloader por COM 1.0: abre el puerto a
/// 115200, DTR/RTS activos (como PotatoNV: DtrEnable +
/// RtsEnable; hisi-idt usa dsrdtr/rtscts), y sube la imagen
/// del fichero a su dirección de carga.
pub struct VcomFlasher {
    port: Box<dyn serialport::SerialPort>,
}

impl VcomFlasher {
    /// Abre el puerto COM 1.0 por nombre (p. ej. "COM3").
    pub fn open(port_name: &str) -> Result<Self, ChannelError> {
        let mut port = serialport::new(port_name, VCOM_BAUD_RATE)
            .timeout(VCOM_FRAME_TIMEOUT)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .dtr_on_open(true)
            .open()
            .map_err(serial_err)?;
        // RTS activo, best-effort: si el driver no lo
        // permite, la subida lo dirá con el primer ACK.
        let _ = port.write_request_to_send(true);
        let _ = port.write_data_terminal_ready(true);
        Ok(Self { port })
    }

    /// Sube el fichero `path` a `address` por DOWNLOAD_VCOM.
    pub fn write_image(
        &mut self,
        path: &Path,
        address: u32,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<(), ChannelError> {
        let data = fs::read(path).map_err(|error| {
            ChannelError::NotFound(format!(
                "cannot read bootloader image {}: {error}",
                path.display()
            ))
        })?;
        upload_bytes(&mut *self.port, &data, address, on_progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io;

    /// Vector de referencia CRC-16/XMODEM: "123456789" da
    /// 0x31C3 (el valor canónico del algoritmo; coincide con
    /// binascii.crc_hqx(b"123456789", 0)).
    #[test]
    fn crc16_xmodem_check_value() {
        assert_eq!(crc16_xmodem(b"123456789"), 0x31C3);
        assert_eq!(crc16_xmodem(b""), 0x0000);
    }

    #[test]
    fn head_frame_layout() {
        // length 0x1000, address 0x00020000.
        let frame = head_frame(0x1000, 0x0002_0000);
        assert_eq!(&frame[0..4], &[0xFE, 0x00, 0xFF, 0x01]);
        assert_eq!(&frame[4..8], &[0x00, 0x00, 0x10, 0x00]);
        assert_eq!(&frame[8..12], &[0x00, 0x02, 0x00, 0x00]);
        assert_eq!(frame.len(), 14);
        // El CRC cubre los 12 primeros bytes.
        let crc = u16::from_be_bytes([frame[12], frame[13]]);
        assert_eq!(crc, crc16_xmodem(&frame[0..12]));
    }

    #[test]
    fn data_frame_sequence_and_complement() {
        let frame = data_frame(1, b"AB");
        assert_eq!(&frame[0..3], &[0xDA, 0x01, 0xFE]);
        assert_eq!(&frame[3..5], b"AB");
        assert_eq!(frame.len(), 7);
        let frame = data_frame(0xFF, b"");
        assert_eq!(&frame[0..3], &[0xDA, 0xFF, 0x00]);
    }

    #[test]
    fn tail_frame_sequence() {
        let frame = tail_frame(3);
        assert_eq!(&frame[0..3], &[0xED, 0x03, 0xFC]);
        assert_eq!(frame.len(), 5);
    }

    /// Doble de puerto serie: devuelve 0xAA a cada ACK y
    /// guarda lo escrito, para probar la subida sin hardware.
    struct FakeSerial {
        written: Vec<u8>,
        acks: VecDeque<u8>,
    }

    impl FakeSerial {
        fn new(acks: usize) -> Self {
            Self {
                written: Vec::new(),
                acks: VecDeque::from(vec![VCOM_ACK; acks]),
            }
        }
    }

    impl Read for FakeSerial {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.acks.pop_front() {
                Some(byte) => {
                    buf[0] = byte;
                    Ok(1)
                }
                None => Err(io::Error::new(io::ErrorKind::TimedOut, "no ACK")),
            }
        }
    }

    impl Write for FakeSerial {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn upload_bytes_frames_and_acks() {
        // 2500 bytes = 3 tramas de datos (1024 + 1024 + 452)
        // + head + tail = 5 ACKs.
        let data = vec![0x5Au8; 2500];
        let mut fake = FakeSerial::new(5);
        let mut progress = Vec::new();
        upload_bytes(&mut fake, &data, 0x0002_0000, &mut |p| progress.push(p))
            .expect("upload succeeds with ACKs");
        assert_eq!(progress.last(), Some(&100));
        // Head (14) + 1024+5 + 1024+5 + 452+5 + tail (5).
        assert_eq!(
            fake.written.len(),
            14 + 1029 + 1029 + 457 + 5,
            "bytes written: {:?}",
            fake.written.len()
        );
        assert_eq!(&fake.written[0..4], &[0xFE, 0x00, 0xFF, 0x01]);
        // Primera trama de datos tras la head.
        assert_eq!(fake.written[14], 0xDA);
        assert_eq!(fake.written[15], 0x01);
        assert_eq!(fake.written[16], 0xFE);
        // Tail al final: ED + seq 4 + ~4.
        let tail = &fake.written[fake.written.len() - 5..];
        assert_eq!(&tail[0..3], &[0xED, 0x04, 0xFB]);
    }

    #[test]
    fn upload_bytes_rejects_bad_ack() {
        let data = vec![0x5Au8; 100];
        let mut fake = FakeSerial {
            written: Vec::new(),
            acks: VecDeque::from(vec![0x00]),
        };
        let error =
            upload_bytes(&mut fake, &data, 0x20000, &mut |_| {}).expect_err("bad ACK must fail");
        assert!(matches!(error, ChannelError::Protocol(_)));
    }

    #[test]
    fn upload_bytes_rejects_empty_image() {
        let mut fake = FakeSerial::new(1);
        let error =
            upload_bytes(&mut fake, &[], 0x20000, &mut |_| {}).expect_err("empty image must fail");
        assert!(matches!(error, ChannelError::Protocol(_)));
    }
}
