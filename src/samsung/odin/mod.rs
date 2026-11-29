// Download Mode (Odin) de Samsung: flasheo de firmware con el
// protocolo propietario (el mismo de Odin/Heimdall). Handshake
// ODIN/LOKE, cajas de 1024 bytes, PIT y transferencia de archivos.
// (Fuentes: odin4 docs/THOR_PROTOCOL.md; samloader-rs; Heimdall.)
// Además: flasheo de .img.lz4 (frames LZ4, descompresión en el
// host con lz4_flex) y modo dry-run (core::dry_run): en dry-run
// flash()/flash_lz4()/send_pit()/erase_userdata() validan y
// anotan sin USB.
//
// La tabla PIT vive en odin/pit.rs, los frames LZ4 en odin/lz4.rs
// y los tests en odin/tests.rs; este fichero es la raíz del
// módulo (protocolo + sesión) y re-exporta los nombres públicos
// para no tocar los call-sites (samsung::odin::PitData, etc.).
//
// Alcance de lectura: hoy Odin implementa la descarga de tabla PIT
// (0x65/0x01-0x03) y el respaldo local de ese archivo. No se debe
// confundir el PIT con el contenido de las particiones: 0x66 es la
// familia de transferencia que este modulo usa para escribir/flash;
// no hay implementado aqui un comando 0x66 de lectura ni un backup
// de contenido de particion. No agregar esa operacion sin un protocolo
// verificado, limites de tamaño y pruebas solo de lectura.

use std::io::{Cursor, Read};
use std::thread;
use std::time::{Duration, Instant};

use nusb::DeviceInfo;

use crate::core::bulk_channel::{find_first_device_info, ChannelError};
use crate::core::dry_run::DryRun;
use crate::core::format::human_size;
use crate::core::usb_monitor::{find_device_info, list_devices, DeviceMode, UsbDevice};
use crate::core::partition_names::is_critical_partition_name;

use super::transport::{
    find_unique_samsung_serial_port, BulkTransport, OdinTransport, SerialTransport, TransportKind,
    ODIN_EMPTY_PACKET_TIMEOUT,
};

mod lz4;
mod pit;

#[cfg(test)]
mod tests;

// Re-exports: los nombres públicos de pit.rs y lz4.rs siguen
// viviendo en samsung::odin (firmware_tar, scatter, panels y
// menu los usan por esa ruta; samsung/mod.rs también re-exporta
// varios desde aquí).
// decompress_lz4_frame ya no está en el camino de flasheo
// (flash_lz4_from_reader descomprime por bloques sin acumular),
// pero se conserva como API pública del formato y los tests
// la usan: el re-export no tiene llamadores en producción.
#[allow(unused_imports)]
pub use self::lz4::{decompress_lz4_frame, lz4_frame_content_size};
// is_lz4_frame y LZ4_FRAME_MAGIC no tienen llamadores por la
// ruta odin:: hoy: se conservan como comprobación de entrada y
// magic públicos del formato.
#[allow(unused_imports)]
pub use self::lz4::{is_lz4_frame, LZ4_FRAME_MAGIC};
pub use self::pit::{
    is_userdata_partition, parse_partition_selection, parse_pit, save_pit_backup,
    validate_partition_zero_selection, zeroable_partitions, PitData, PitEntry,
};
// Internos del crate: los usan la sesión (mod.rs) y los tests.
pub(crate) use self::lz4::{
    lz4_compressed_slices, lz4_frame_info, parse_lz4_frame_header, Lz4CompressedSlice,
};
// Solo lo usan los tests (construyen Lz4FrameInfo a mano): en el
// binario sin tests no existe y no avisa.
#[cfg(test)]
pub(crate) use self::lz4::Lz4FrameInfo;
pub(crate) use self::pit::{
    PIT_DEVICE_TYPE_MMC, PIT_DEVICE_TYPE_UFS, PIT_MMC_BLOCK_SIZE_BYTES, PIT_UFS_BLOCK_SIZE_BYTES,
};
use self::pit::{le_u32, PIT_BLOCK_SIZE};

/// True si el texto es la respuesta LOKE del handshake:
/// "LOKE" solo, o un "FAIL" viejo seguido de LOKE (en la
/// misma lectura o acumulado de dos lecturas, samloader).
fn is_loke_reply(text: &str) -> bool {
    let text = text.trim();
    text == "LOKE" || (text.starts_with("FAIL") && text.ends_with("LOKE"))
}
const ODIN_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
/// Intentos del handshake ODIN/LOKE dentro de una apertura
/// (odin4 #284: algunos bootloaders 0x685d no contestan el
/// primer ODIN — NAKean el bulk OUT hasta re-armar el
/// endpoint — y el parche de OnigiriDeX reintenta 5 veces
/// con clear_halt antes de cada intento; en serie no hay
/// clear_halt, el equivalente es reescribir ODIN y dejar que
/// el teléfono complete el intercambio). Un solo intento
/// rendía el flasheo por un LOKE vacío transitorio.
const ODIN_HANDSHAKE_MAX_ATTEMPTS: u32 = 5;
/// Tiempo de espera del intento DVIF (500 ms): la cadena de
/// información llega enseguida si el teléfono la contesta; si
/// no contesta, no se espera más y se sigue con el handshake
/// ODIN normal.
const ODIN_DVIF_TIMEOUT: Duration = Duration::from_millis(500);
/// Tiempo de espera de la mayoría de comandos Odin (3 s, como samloader).
const ODIN_COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
/// Tiempo de espera SOLO para la lectura del ACK tras los datos
/// del PIT (5 s): el teléfono valida el PIT antes de contestar y
/// esa validación puede tardar más que un comando normal (Gemini,
/// revisión 2026-11-24). Acotado a ese read_response, no se toca
/// el timeout general de 3 s. No resuelve un cuelgue real del
/// bootloader, solo da margen a una validación lenta.
const ODIN_PIT_DATA_ACK_TIMEOUT: Duration = Duration::from_secs(5);
/// Tiempo de espera del borrado de userdata (60 s, como
/// samloader-rs: session.rs nand_erase usa 60 s; borrar toda
/// la partición de usuario tarda mucho más que un comando).
const ODIN_ERASE_TIMEOUT: Duration = Duration::from_secs(60);
/// Subcomando de sesión para borrar userdata (0x64/0x07).
/// Verificado en samloader-rs (odin/src/protocol.rs,
/// SessionCommand::NandErase, magic = 7) y en libmjolnir
/// (SessionRequest.EraseUserdata = 7). odin4 documenta la
/// familia 0x64 pero no este subcomando; brokkr-flash no lo
/// implementa.
const ODIN_SESSION_ERASE_USERDATA: u32 = 0x07;
/// Pausa tras iniciar la sesión Odin, antes de configurarla (samloader).
const ODIN_SESSION_SETUP_DELAY: Duration = Duration::from_secs(3);
/// Nº de intentos de apertura/handshake Odin antes de rendirse.
/// El handshake serie es INESTABLE en hardware real (logs del
/// A505G, 2026-11-20 03:37 y 04:18 UTC: "Odin handshake
/// mismatch: expected LOKE, got ''" en el primer intento de
/// PIT y en los 3 intentos de otra sesión, y el segundo
/// intento sí abrió la sesión): un solo intento rinde el flujo
/// por un fallo transitorio. 3 intentos con pausa corta.
pub const ODIN_OPEN_MAX_ATTEMPTS: u32 = 3;
/// Pausa entre intentos de apertura/handshake Odin.
pub const ODIN_OPEN_RETRY_DELAY: Duration = Duration::from_millis(500);
/// Tiempo máximo de espera a que el equipo reaparezca en
/// Download Mode tras reiniciar a Download (0x67/0x02): el
/// equipo desaparece y re-enumera con otro DeviceId.
pub const ODIN_REAPPEAR_TIMEOUT: Duration = Duration::from_secs(30);
/// Intervalo de sondeo de la reaparición en Download Mode.
const ODIN_REAPPEAR_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Tamaño máximo de una imagen de ceros para limpiar una
/// partición (256 MiB): una imagen mayor no tiene sentido
/// como "limpieza", aunque el flasheo ya es por streaming
/// (flash_zeros) y no la guarda en RAM. Las particiones
/// grandes (p. ej. super, cache) se rechazan con un error
/// claro en vez de intentar generarlas.
pub const MAX_ZERO_OVERWRITE_BYTES: u64 = 256 * 1024 * 1024;
/// Nota de honestidad: NO existe ningún comando Odin
/// verificado para borrar una partición arbitraria (por id,
/// nombre o rango). Verificado contra libmjolnir,
/// brokkr-flash, odin4 y samloader-rs: el único borrado real
/// del protocolo es el NandErase 0x64/0x07, SOLO userdata,
/// sin parámetros. Por eso este flujo NO borra: genera una
/// imagen llena de ceros del tamaño de la partición (según
/// el PIT) y la flashea por el camino normal de flasheo
/// (0x66), y se presenta siempre como "sobrescribir con
/// ceros" / "limpiar con ceros", nunca como borrado. Tampoco
/// existe ningún comando verificado de lectura por
/// partición, así que Odin NO puede leer el contenido
/// original antes: NO hay backup del contenido, solo del PIT.
pub const ZERO_OVERWRITE_NOT_AN_ERASE: &str = "This is NOT a real erase: there is no verified Odin command that erases an arbitrary partition. The selected partitions are overwritten with zeros (an all-zero image of the partition size, flashed with the normal 0x66 flash path). Odin cannot read the original content back, so there is no backup of it — only the PIT was backed up.";
/// Error cuando la selección incluye userdata: userdata NO se
/// limpia con ceros por este camino. Decisión documentada:
/// userdata se muestra deshabilitada / no seleccionable en la
/// lista, y se borra solo con su botón propio ("Download/Odin:
/// erase userdata", NandErase 0x64/0x07 con su warning propio
/// y reinicio al sistema). Nunca se le aplica una
/// sobrescritura con ceros distinta del NandErase.
pub const USERDATA_NOT_ZEROABLE_HERE: &str = "userdata cannot be overwritten with zeros from this panel: erase it only with its own button (\"Download/Odin: erase userdata\", NandErase 0x64/0x07), which factory-resets the device and reboots it to the system. Select other partitions here.";
/// Tamaño de paquete negociado con protocolo < 2 (128 KiB).
const ODIN_PACKET_SIZE_V1: usize = 0x20000;
/// Tamaño de paquete negociado con protocolo >= 2 (1 MiB).
const ODIN_PACKET_SIZE_V2: usize = 0x100000;
/// Tiempo máximo de espera por trozo con protocolo < 2 (30 s).
const ODIN_SLICE_TIMEOUT_V1: Duration = Duration::from_secs(30);
/// Tiempo máximo de espera por trozo con protocolo >= 2 (120 s).
const ODIN_SLICE_TIMEOUT_V2: Duration = Duration::from_secs(120);


// =====================================================================
// Download Mode: protocolo Odin (el mismo de Odin/Heimdall)
// =====================================================================
//
// Handshake: el host manda "ODIN" (4 bytes ASCII) y el equipo responde
// "LOKE". Después, todo son cajas de comando de 1024 bytes y respuestas
// de 8 bytes, salvo las transferencias de datos en bruto.
//   caja de comando (1024 bytes, todo little-endian):
//     offset 0x000: id u32 (0x64 sesión, 0x65 PIT, 0x66 fichero,
//       0x67 cierre)
//     offset 0x004: data u32 (subcomando)
//     offset 0x008: intData 9 x u32 (argumentos)
//     offset 0x02C: charData 128 bytes (no se usa aquí)
//     offset 0x0AC: md5 32 bytes (reservado)
//     resto: ceros hasta 1024.
//   caja de respuesta (8 bytes):
//     offset 0: id u32 (eco del comando, o 0xFFFFFFFF si falla)
//     offset 4: ack u32 (0 = éxito; negativo = error o progreso).
// Un ack con valor INT32_MIN también es fallo.
//
// Dónde manda el código real y dónde el documento:
// - samloader-rs (topjohnwu) es código Rust probado en equipos reales
//   y es la referencia principal de este módulo.
// - odin4 THOR_PROTOCOL.md documenta lo mismo, pero su §5.2 numera mal
//   los subcomandos de flasheo del PIT (dice 0x01/0x02; el código y el
//   log real dicen 0x02/0x03) y se contradice sobre 0x64/0x01: su
//   §4.1.2 dice que pregunta el modelo mientras su §6.7 dice que
//   resetea el contador de flasheos. samloader-rs tampoco reconoce
//   ese subcomando (su SessionCommand es exhaustivo y no tiene el 1).
//   Por eso 0x64/0x01 NO se manda nunca: el modelo se obtiene por
//   DVIF (campo MODEL, ver probe_download_info) o por el PIT, y el
//   "reset" de §6.7 no se implementa.

/// Tamaño de la caja de comando Odin.
const ODIN_REQUEST_SIZE: usize = 1024;
/// Tamaño de la caja de respuesta Odin.
const ODIN_RESPONSE_SIZE: usize = 8;

/// Comandos Odin (id de la caja).
const ODIN_CMD_SESSION: u32 = 0x64;
const ODIN_CMD_PIT: u32 = 0x65;
const ODIN_CMD_TRANSMIT: u32 = 0x66;
const ODIN_CMD_CLOSE: u32 = 0x67;

/// Subcomandos de transferencia LZ4 (0x66): iniciar, anunciar y
/// confirmar un slice comprimido (LOKE descomprime en el equipo).
const ODIN_TRANSMIT_LZ4_FLASH: u32 = 0x05;
const ODIN_TRANSMIT_LZ4_SLICE: u32 = 0x06;
const ODIN_TRANSMIT_LZ4_END: u32 = 0x07;
/// Único tamaño máximo de bloque LZ4 que LOKE acepta en
/// passthrough (1 MiB, verificado en samloader-rs).
const LZ4_PASSTHROUGH_BLOCK_MAX_SIZE: u64 = 1024 * 1024;

/// Respuesta de fallo del bootloader.
const ODIN_STATUS_FAIL: u32 = 0xffff_ffff;
/// ACK de trozo en streaming (tipo de respuesta 0x00, valor = índice).
const ODIN_STREAMING_CHUNK_ACK: u32 = 0x00;

/// Tamaño máximo de un slice (lo que el bootloader guarda en RAM
/// antes de escribirlo: 30 MiB, como odin4/samloader).
const ODIN_MAX_SLICE_SIZE: usize = 30 * 1024 * 1024;
/// Longitud máxima de la cabecera de un frame LZ4 en bytes:
/// magic (4) + FLG (1) + BD (1) + content size (8) + dict id (4)
/// + checksum de cabecera (1) = 19. Es lo que hay que leer para
/// decidir el passthrough o validar el frame sin leer el frame
/// entero (lz4_flex usa el mismo tope, MAX_FRAME_INFO_SIZE).
pub(crate) const ODIN_LZ4_MAX_HEADER_LEN: usize = 19;
/// Tamaño del bloque de lectura durante la descompresión LZ4
/// por streaming (64 KiB, igual que decompress_lz4_frame).
const ODIN_LZ4_DECODE_CHUNK_SIZE: usize = 64 * 1024;

/// Nombre legible de un error LOKE (ack negativo).
fn odin_loke_error_name(code: i32) -> &'static str {
    match code {
        -2 => "write protection error",
        -3 => "erase error",
        -4 => "write error",
        -5 => "authentication error",
        -6 => "size error",
        -7 => "ext4 filesystem error",
        _ => "unknown LOKE error",
    }
}

/// Respuesta de 8 bytes del bootloader.
#[derive(Debug, Clone, Copy)]
struct OdinResponse {
    response_type: u32,
    value: u32,
}

impl OdinResponse {
    fn parse(buffer: &[u8]) -> Result<Self, ChannelError> {
        if buffer.len() != ODIN_RESPONSE_SIZE {
            return Err(ChannelError::Protocol(format!(
                "bad Odin response size: {} (expected {})",
                buffer.len(),
                ODIN_RESPONSE_SIZE
            )));
        }
        Ok(Self {
            response_type: le_u32(&buffer[0..4], "Odin response type")?,
            value: le_u32(&buffer[4..8], "Odin response value")?,
        })
    }

    fn is_fail(&self) -> bool {
        self.response_type == ODIN_STATUS_FAIL
    }

    fn signed_value(&self) -> i32 {
        self.value as i32
    }
}


/// Capacidad en bytes cuando se conoce el tamaño de bloque del dispositivo.
/// En MMC cada bloque es de 512 bytes; en UFS, 4096. El campo block_size/offset
/// no es una unidad de capacidad. Otros tipos quedan sin capacidad inferida.
fn partition_capacity(entry: &PitEntry) -> Result<Option<u64>, ChannelError> {
    let block_size_bytes = match entry.device_type {
        PIT_DEVICE_TYPE_MMC => PIT_MMC_BLOCK_SIZE_BYTES,
        PIT_DEVICE_TYPE_UFS => PIT_UFS_BLOCK_SIZE_BYTES,
        _ => return Ok(None),
    };
    if entry.block_count == 0 {
        Ok(None)
    } else {
        (entry.block_count as u64)
            .checked_mul(block_size_bytes)
            .map(Some)
            .ok_or_else(|| {
                ChannelError::Protocol(format!(
                    "PIT entry {} capacity overflows u64 (block_count {}, block size {})",
                    entry.name, entry.block_count, block_size_bytes
                ))
            })
    }
}

/// Valida que una imagen quepa en su partición destino: rechaza
/// imágenes vacías y las que superan la capacidad PIT. Nunca
/// trunca en silencio: si no cabe, error y no se escribe nada.
fn check_flash_bounds(entry: &PitEntry, size: u64) -> Result<(), ChannelError> {
    if size == 0 {
        return Err(ChannelError::Protocol(format!(
            "refusing to flash empty image to partition {}",
            entry.name
        )));
    }
    if let Some(capacity) = partition_capacity(entry)? {
        if size > capacity {
            return Err(ChannelError::Protocol(format!(
                "image ({} bytes) does not fit partition {} (id {}, capacity {} bytes): refusing, never truncating",
                size, entry.name, entry.partition_id, capacity
            )));
        }
    }
    Ok(())
}

/// Lee los primeros bytes de un frame LZ4 (como mucho la
/// cabecera máxima, 19 bytes) de un lector que solo avanza.
/// No exige que el lector los tenga todos: un frame más corto
/// da error después, en el parseo de la cabecera, no aquí. El
/// llamador reinyecta estos bytes delante del resto del flujo
/// (Cursor + chain) para no perderlos: la cabecera real puede
/// medir menos de 19 bytes y el resto ya es el primer bloque.
fn read_lz4_header<R: Read + ?Sized>(reader: &mut R) -> Result<Vec<u8>, ChannelError> {
    let mut header = Vec::new();
    reader
        .take(ODIN_LZ4_MAX_HEADER_LEN as u64)
        .read_to_end(&mut header)
        .map_err(|error| {
            ChannelError::Protocol(format!("cannot read LZ4 frame header: {error}"))
        })?;
    Ok(header)
}

/// Suma `n` bytes decodificados al total, con el límite duro
/// de la descompresión: desbordamiento u64 o superar
/// `max_bytes` es error, nunca truncado en silencio.
fn add_decoded_len(decoded_total: u64, n: usize, max_bytes: u64) -> Result<u64, ChannelError> {
    let total = match decoded_total.checked_add(n as u64) {
        Some(total) => total,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 decompressed size overflow".to_string(),
            ));
        }
    };
    if total > max_bytes {
        return Err(ChannelError::Protocol(format!(
            "LZ4 decompressed data exceeds limit of {max_bytes} bytes"
        )));
    }
    Ok(total)
}

/// Información del equipo en Download Mode, leída por DVIF
/// (ver `probe_download_info`): la cadena @#...@# que el
/// teléfono responde a "DVIF" antes del handshake ODIN.
/// Captura real (AndroidUtility v200, SM-A115F, 2026-11-23):
/// `@#MODEL=...;UN=...;CAPA=32;VENDOR=SAMSUNG;FWVER=3;
/// PRODUCT=...;SALES=...;VER=...;DID=...;RAND=...=@#`.
/// Todos los campos son opcionales: el teléfono puede traer
/// solo algunos, y un campo ausente no es un error.
/// RAND es un nonce aleatorio por sesión (base64 de 32 bytes),
/// no un identificador del equipo: se parsea por fidelidad con
/// el cable pero NO se muestra ni se guarda como identificador.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadInfo {
    pub model: Option<String>,
    pub un: Option<String>,
    pub capa: Option<String>,
    pub vendor: Option<String>,
    pub fwver: Option<String>,
    pub product: Option<String>,
    pub sales: Option<String>,
    pub ver: Option<String>,
    pub did: Option<String>,
    pub rand: Option<String>,
}

/// Parsea la cadena de información DVIF: `@#CLAVE=valor;...=@#`.
/// Exige el envoltorio @#...@#; parte por `;` y cada par por el
/// primer `=` (el valor puede traer `=` dentro, como el padding
/// base64 de RAND); ignora pares sin `=` y claves desconocidas.
/// Devuelve None si la cadena no tiene el envoltorio o si no
/// trae ningún campo conocido.
pub fn parse_download_info(text: &str) -> Option<DownloadInfo> {
    let text = text.trim();
    let inner = text.strip_prefix("@#")?.strip_suffix("@#")?;
    let mut info = DownloadInfo::default();
    let mut known = false;
    for pair in inner.split(';') {
        let pair = pair.trim();
        if pair.is_empty() {
            continue;
        }
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let slot = match key {
            "MODEL" => &mut info.model,
            "UN" => &mut info.un,
            "CAPA" => &mut info.capa,
            "VENDOR" => &mut info.vendor,
            "FWVER" => &mut info.fwver,
            "PRODUCT" => &mut info.product,
            "SALES" => &mut info.sales,
            "VER" => &mut info.ver,
            "DID" => &mut info.did,
            "RAND" => &mut info.rand,
            _ => continue,
        };
        *slot = Some(value.to_string());
        known = true;
    }
    if known {
        Some(info)
    } else {
        None
    }
}

/// Intento best-effort de leer la información del equipo por
/// DVIF: escribe "DVIF" (4 bytes ASCII, como "ODIN") y lee la
/// respuesta con timeout corto. Devuelve Some(info) solo si la
/// respuesta parsea como cadena @#...@#; en cualquier otro caso
/// (error de escritura o lectura, respuesta vacía, otra
/// respuesta) devuelve None y el llamador sigue con el
/// handshake ODIN normal, sin error.
///
/// La respuesta puede llegar partida en varias lecturas (por
/// serie, un read() devuelve lo que hay en el buffer): se
/// acumula hasta ver el cierre "=@#" o agotar el plazo. Si el
/// primer trozo no es el principio de una respuesta DVIF
/// ("@#" o un prefijo suyo, por si llegó partida a medias),
/// no es DVIF y no se sigue consumiendo: el handshake lee lo
/// suyo. El bucle también drena los restos, así el handshake
/// empieza con el buffer limpio (sin esto, el resto de la
/// DVIF lo leía el handshake como si fuera el LOKE:
/// "expected LOKE, got FWVER=..." en el flasheo del A115F
/// por COM6, 2026-11-23).
fn probe_download_info(transport: &mut Box<dyn OdinTransport>) -> Option<DownloadInfo> {
    if transport.write(b"DVIF", ODIN_DVIF_TIMEOUT).is_err() {
        return None;
    }
    let deadline = Instant::now() + ODIN_DVIF_TIMEOUT;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match transport.read_packet(remaining) {
            Ok(chunk) => {
                if chunk.is_empty() {
                    break;
                }
                if buf.is_empty() {
                    // Primer trozo: si no es el principio de
                    // una DVIF, parar sin consumir más.
                    let text = String::from_utf8_lossy(&chunk);
                    let text = text.trim_start();
                    if !text.starts_with("@#") && !"@#".starts_with(text) {
                        return None;
                    }
                }
                buf.extend_from_slice(&chunk);
                if String::from_utf8_lossy(&buf).trim_end().ends_with("@#") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        return None;
    }
    parse_download_info(&String::from_utf8_lossy(&buf))
}

/// Sesión Odin con un equipo en Download Mode.
/// Los métodos toman &mut self; una sola operación a la vez.
/// El transporte puede ser bulk USB o serie (COM): el protocolo
/// es el mismo en los dos; solo cambia por dónde viajan los bytes.
/// Progreso de un flasheo Odin en curso, para la barra de
/// progreso de la GUI y las líneas de progreso del registro.
///
/// Los tamaños son los que se muestran en el plan (el tamaño
/// del fichero para las imágenes crudas y el tamaño del .lz4
/// para las comprimidas); la fracción de la partición es
/// exacta en bytes escritos, y el total general suma esos
/// mismos tamaños. `partitions_done`/`partitions_total`
/// cuentan particiones completas (una partición que falla no
/// suma).
#[derive(Clone, Debug, Default)]
pub struct FlashProgress {
    /// Nombre de la partición que se está escribiendo ahora
    /// (nombre del PIT, p. ej. "SUPER").
    pub partition: String,
    /// Bytes ya escritos de la partición actual (en las
    /// unidades del total de la partición).
    pub partition_done_bytes: u64,
    /// Total de la partición actual (mismas unidades).
    pub partition_total_bytes: u64,
    /// Bytes ya escritos de todo el flasheo.
    pub overall_done_bytes: u64,
    /// Total de todo el flasheo (suma de los tamaños del plan).
    pub overall_total_bytes: u64,
    /// Particiones completadas.
    pub partitions_done: usize,
    /// Particiones que se van a flashear en total.
    pub partitions_total: usize,
}

impl FlashProgress {
    /// Fracción de la partición actual (0..=1; 0 si no hay total).
    pub fn partition_fraction(&self) -> f32 {
        if self.partition_total_bytes == 0 {
            0.0
        } else {
            (self.partition_done_bytes as f64 / self.partition_total_bytes as f64)
                .clamp(0.0, 1.0) as f32
        }
    }

    /// Fracción de todo el flasheo (0..=1; 0 si no hay total).
    pub fn overall_fraction(&self) -> f32 {
        if self.overall_total_bytes == 0 {
            0.0
        } else {
            (self.overall_done_bytes as f64 / self.overall_total_bytes as f64)
                .clamp(0.0, 1.0) as f32
        }
    }
}

/// Callback de progreso de flasheo: el que llama lo pone en la
/// sesión antes de flashear y la sesión lo llama por cada trozo
/// escrito (1 MiB como mucho). Debe ser barato (guardar el
/// estado y, como mucho, una línea de registro con limitación
/// propia): se ejecuta en el hilo del trabajo.
pub type FlashProgressCallback = std::sync::Arc<dyn Fn(&FlashProgress) + Send + Sync>;

/// Sink de las líneas de progreso: recibe una línea ya
/// formateada (sin salto final). La GUI la manda por su canal
/// del trabajo; la consola la registra con clog!.
pub type ProgressLineSink = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// Qué registra un callback de progreso. El trabajo tar de la
/// GUI y el de la consola comparten el núcleo de deduplicación
/// y difieren solo en estos ajustes.
pub struct ProgressCallbackConfig {
    /// Avance mínimo del porcentaje entre líneas registradas:
    /// 5 en el tar de la GUI, 10 en el tar de la consola.
    pub step_percent: u64,
    /// El porcentaje y el formato usan los totales generales
    /// (tar GUI: true) en vez de solo la partición actual
    /// (tar consola: false).
    pub show_overall: bool,
    /// Registrar el primer snapshot de una partición nueva
    /// aunque quede por debajo del paso (tar GUI: true); false
    /// conserva el comportamiento exacto de la consola.
    pub log_on_partition_change: bool,
    /// A dónde va cada línea formateada.
    pub sink: ProgressLineSink,
    /// Estado compartido opcional que se actualiza en cada
    /// snapshot (la barra de progreso de la GUI lo lee en
    /// cada frame).
    pub progress_state: Option<std::sync::Arc<std::sync::Mutex<FlashProgress>>>,
}

/// Construye un FlashProgressCallback con la lógica de
/// deduplicación compartida: recuerda la última tupla
/// registrada (porcentaje, partición, hecho, hecho general)
/// y solo emite una línea cuando el snapshot difiere del
/// último Y (el porcentaje avanzó al menos `step_percent`
/// desde la última línea registrada, la partición cambió —
/// solo con `log_on_partition_change` — o el porcentaje llegó
/// a 100). La línea del 100% no se duplica: finish_partition
/// re-emite el snapshot que el último trozo ya registró.
pub(crate) fn progress_callback(config: ProgressCallbackConfig) -> FlashProgressCallback {
    let ProgressCallbackConfig {
        step_percent,
        show_overall,
        log_on_partition_change,
        sink,
        progress_state,
    } = config;
    let logged = std::sync::Arc::new(std::sync::Mutex::new((
        0u64,
        String::new(),
        0u64,
        0u64,
    )));
    std::sync::Arc::new(move |snapshot: &FlashProgress| {
        if let Some(state) = &progress_state {
            if let Ok(mut guard) = state.lock() {
                *guard = snapshot.clone();
            }
        }
        let percent = if show_overall {
            (snapshot.overall_fraction() * 100.0) as u64
        } else {
            (snapshot.partition_fraction() * 100.0) as u64
        };
        // Decidir si se registra y soltar el candado antes de
        // mandar la línea: no anidar logged -> sink (el sink de
        // la GUI bloquea su propio canal; Gemini tanda 8).
        let should_log = match logged.lock() {
            Ok(mut guard) => {
                let same_line = snapshot.partition == guard.1
                    && snapshot.partition_done_bytes == guard.2
                    && snapshot.overall_done_bytes == guard.3;
                if !same_line
                    && (log_on_partition_change && snapshot.partition != guard.1
                        || percent >= guard.0.saturating_add(step_percent)
                        || percent == 100)
                {
                    guard.0 = percent;
                    guard.1 = snapshot.partition.clone();
                    guard.2 = snapshot.partition_done_bytes;
                    guard.3 = snapshot.overall_done_bytes;
                    true
                } else {
                    false
                }
            }
            Err(_) => return,
        };
        if should_log {
            if show_overall {
                sink(&format!(
                    "  progress: {}: {} / {} ({:.0}%) — total {} / {} ({:.0}%)",
                    snapshot.partition,
                    human_size(snapshot.partition_done_bytes),
                    human_size(snapshot.partition_total_bytes),
                    snapshot.partition_fraction() * 100.0,
                    human_size(snapshot.overall_done_bytes),
                    human_size(snapshot.overall_total_bytes),
                    snapshot.overall_fraction() * 100.0,
                ));
            } else {
                sink(&format!(
                    "  progress: {}: {} / {} ({:.0}%)",
                    snapshot.partition,
                    human_size(snapshot.partition_done_bytes),
                    human_size(snapshot.partition_total_bytes),
                    snapshot.partition_fraction() * 100.0,
                ));
            }
        }
    })
}

/// Estado interno del progreso: el callback y los contadores.
/// Vive en la sesión para no cambiar la firma de flash() ni de
/// flash_firmware_slots(); el que llama lo activa con
/// set_flash_progress() antes de flashear y lo desactiva
/// después (o lo deja: sin callback no se informa nada).
struct FlashProgressTracker {
    callback: FlashProgressCallback,
    /// Total general en unidades de plan (ver FlashProgress).
    overall_total_bytes: u64,
    /// Particiones que se van a flashear en total.
    partitions_total: usize,
    /// Suma de los totales (en unidades de plan) de las
    /// particiones ya completadas.
    completed_bytes: u64,
    /// Particiones completadas.
    partitions_done: usize,
    /// Partición actual (nombre del PIT).
    partition: String,
    /// Total a escribir de la partición actual, en bytes
    /// reales (descomprimidos en el camino crudo, comprimidos
    /// en passthrough LZ4).
    written_total: u64,
    /// Bytes reales ya escritos de la partición actual.
    written_done: u64,
    /// Total a mostrar de la partición actual (unidades del
    /// plan: tamaño del .lz4 para las comprimidas, tamaño
    /// real para las crudas).
    display_total: u64,
    /// True cuando la partición actual ya terminó (su total
    /// está en completed_bytes): el snapshot sigue mostrando
    /// su display_done al 100%, pero el total general ya NO
    /// lo vuelve a sumar — sin esto, tras terminar una
    /// partición grande el total llegaba al 100% y al empezar
    /// la siguiente bajaba (bache 100%→96% tras el super,
    /// 2026-11-23).
    current_partition_finished: bool,
}

impl FlashProgressTracker {
    fn snapshot(&self) -> FlashProgress {
        // Bytes mostrados de la partición actual: los escritos
        // escalados al total del plan (en el camino crudo la
        // descompresión en el host escribe más bytes que el
        // .lz4 del plan; en passthrough es 1:1).
        let display_done = if self.written_total == 0 {
            0
        } else {
            (self.written_done as u128 * self.display_total as u128 / self.written_total as u128)
                as u64
        };
        // Nunca por encima del 100%: si el fichero cambió entre
        // el plan y el flasheo (o el escalado se pasa por un
        // redondeo), la barra y el texto se saturan en el total,
        // no lo superan (Gemini tanda 8: el texto podía pasar
        // del 100% si el total general quedaba por debajo de la
        // suma real; la contabilidad es exacta, pero el display
        // no depende de ella).
        let display_done = display_done.min(self.display_total);
        // El total general suma las particiones terminadas más
        // la actual EN CURSO; una partición ya terminada no se
        // vuelve a sumar (su total vive en completed_bytes).
        let current_done = if self.current_partition_finished {
            0
        } else {
            display_done
        };
        let overall_done = self
            .completed_bytes
            .saturating_add(current_done)
            .min(self.overall_total_bytes);
        FlashProgress {
            partition: self.partition.clone(),
            partition_done_bytes: display_done,
            partition_total_bytes: self.display_total,
            overall_done_bytes: overall_done,
            overall_total_bytes: self.overall_total_bytes,
            partitions_done: self.partitions_done,
            partitions_total: self.partitions_total,
        }
    }

    fn report(&self) {
        (self.callback)(&self.snapshot());
    }

    fn begin_partition(&mut self, partition: &str, written_total: u64, display_total: u64) {
        self.partition = partition.to_string();
        self.written_total = written_total;
        self.written_done = 0;
        self.display_total = display_total;
        self.current_partition_finished = false;
        self.report();
    }

    fn add_written(&mut self, bytes: u64) {
        self.written_done = self.written_done.saturating_add(bytes);
        self.report();
    }

    fn finish_partition(&mut self) {
        self.completed_bytes = self.completed_bytes.saturating_add(self.display_total);
        self.partitions_done += 1;
        // La partición queda al 100% en pantalla, pero su total
        // ya vive en completed_bytes: el snapshot no la vuelve
        // a sumar al total general (ver el campo).
        self.current_partition_finished = true;
        self.report();
    }
}

pub struct OdinSession {
    transport: Box<dyn OdinTransport>,
    /// Versión del protocolo negociada (1, 2, 3...). 0 antes de begin().
    pub protocol_version: u32,
    /// True si el equipo acepta descarga comprimida LZ4.
    pub lz4_supported: bool,
    /// Tamaño de trozo negociado (128 KiB o 1 MiB).
    pub packet_size: usize,
    /// Información del equipo leída por DVIF antes del
    /// handshake (None si el teléfono no contestó DVIF).
    pub download_info: Option<DownloadInfo>,
    slice_timeout: Duration,
    /// Guarda de dry-run: en dry-run, flash()/flash_lz4()/
    /// send_pit() validan y anotan sin tráfico USB. Nace
    /// DESACTIVADA (la sesión escribe de verdad por defecto).
    dry_run: DryRun,
    /// Progreso del flasheo en curso (None = nadie lo pide):
    /// el callback se llama por cada trozo escrito, con los
    /// contadores del plan (ver FlashProgress).
    flash_progress: Option<FlashProgressTracker>,
    /// Total de la sesión ya anunciado al equipo con 0x64/0x02
    /// (None = aún no se anunció): cuando está puesto, los
    /// flasheos de partición ya no anuncian su propio total.
    announced_session_total: Option<u64>,
}

/// Hueco compartido para UNA sesión Odin entre el job de
/// lectura del PIT y el de escritura con ceros (GUI).
///
/// Por qué existe (log 2026-11-20 11:44 UTC, A505G en
/// Download): el job de escritura abría OTRA sesión nueva y
/// el segundo handshake en el mismo arranque de Download no
/// contestaba ("expected LOKE, got ''"), así que no se
/// escribió nada. La sesión reabierta tras el reinicio a
/// Download se guarda aquí y el job de escritura la TOMA:
/// misma sesión, mismo arranque, sin segundo handshake.
///
/// La sesión solo vive en el hueco entre los dos jobs: el de
/// lectura la guarda y el de escritura la toma. El puerto se
/// cierra al soltar la sesión (el transporte serie cierra el
/// COM al destruirse; el bulk suelta la interfaz), así que
/// nunca queda abierto:
/// - al tomarla para escribir, el flujo termina con ella (el
///   job de escritura la cierra en todos sus caminos);
/// - al guardar otra, la anterior se descarta (drop);
/// - al descartarla a propósito (nueva lectura, cierre de
///   la GUI), se suelta con drop, sin mandar nada: un
///   end_session() a un equipo que puede ya no estar
///   bloquearía el hilo que cierra.
///
/// El hueco solo guarda sesiones, no abre ninguna: si al tomar
/// no hay ninguna, el que llama abre una nueva con reintentos
/// y lo dice en el log. Send a propósito: viaja en un Arc
/// entre el hilo de UI y los hilos de los dos jobs.
pub struct OdinSessionSlot {
    inner: std::sync::Mutex<Option<OdinSession>>,
}

impl OdinSessionSlot {
    /// Hueco vacío.
    pub fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(None),
        }
    }

    /// Candado con recuperación: si un hilo murió con el
    /// candado puesto, se sigue con el contenido (nunca se
    /// bloquea el flujo por un envenenado).
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<OdinSession>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Guarda la sesión; si ya había una guardada, se
    /// descarta (drop: el puerto se cierra) antes de guardar
    /// la nueva. Es lo que hace el job de lectura al empezar
    /// (una lectura nueva invalida la sesión anterior).
    pub fn store(&self, session: OdinSession) {
        *self.lock() = Some(session);
    }

    /// Toma la sesión guardada, si la hay; el hueco queda
    /// vacío. Quien la toma es responsable de cerrarla.
    pub fn take(&self) -> Option<OdinSession> {
        self.lock().take()
    }

    /// ¿Hay una sesión guardada (la reabierta por el job de
    /// lectura del PIT)? Solo lectura: el stepper del panel
    /// de ceros lo muestra sin tomarla.
    pub fn has_session(&self) -> bool {
        self.lock().is_some()
    }

    /// Descarta la sesión guardada, si la hay (drop: el
    /// puerto se cierra). Devuelve true si había una.
    pub fn discard(&self) -> bool {
        self.lock().take().is_some()
    }

    /// Toma la sesión guardada; si no hay ninguna, abre una
    /// nueva con `open` (el que llama pasa sus reintentos).
    /// Devuelve la sesión y true si era la guardada
    /// (reutilizada sin handshake nuevo) o false si se acaba
    /// de abrir.
    pub fn take_or_open<F>(&self, open: F) -> Result<(OdinSession, bool), ChannelError>
    where
        F: FnOnce() -> Result<OdinSession, ChannelError>,
    {
        if let Some(session) = self.take() {
            return Ok((session, true));
        }
        open().map(|session| (session, false))
    }
}

impl Default for OdinSessionSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// Resultado de overwrite_partitions_with_zeros_and_reboot():
/// qué particiones se sobrescribieron con ceros (nombre y
/// bytes de ceros escritos) y si el reinicio se mandó al sistema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZeroOverwriteOutcome {
    /// (nombre de partición, bytes de ceros escritos), en el
    /// orden de la selección.
    pub overwritten: Vec<(String, u64)>,
    /// True si se mandó el reinicio al sistema (solo en
    /// escritura real; en dry-run siempre false).
    pub reboot_sent: bool,
    /// True si el transporte se reabrió antes de la primera
    /// escritura (serie: el puerto se cierra y se vuelve a
    /// abrir por el mismo nombre; bulk: siempre false).
    pub port_reopened: bool,
}

/// Resultado de erase_userdata_and_reboot(): el tamaño de
/// sector de borrado y si el reinicio se mandó al sistema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EraseUserdataOutcome {
    /// Tamaño de sector de borrado que contestó el equipo
    /// (0 en dry-run, sin tamaño conocido).
    pub sectors: u32,
    /// True si se mandó el reinicio al sistema (solo en
    /// borrado real; en dry-run siempre false).
    pub reboot_sent: bool,
}

impl OdinSession {
    /// Tamaño máximo de un slice de flasheo (30 MiB). Sin
    /// llamadores hoy: se conserva como límite público del protocolo.
    #[allow(dead_code)]
    pub const MAX_SLICE_SIZE: usize = ODIN_MAX_SLICE_SIZE;

    /// Abre el transporte Odin por USB bulk, hace el handshake
    /// ODIN/LOKE e inicia la sesión (0x64/0x00). Negocia la
    /// versión y, si es >= 2, el tamaño de trozo de 1 MiB. El
    /// equipo debe estar en Download Mode. NO hace reset USB del
    /// equipo: nusb no lo soporta en Windows (samloader sí
    /// resetea el transporte antes del handshake).
    pub fn begin(info: &DeviceInfo) -> Result<Self, ChannelError> {
        let transport = BulkTransport::open(info, TransportKind::Odin)?;
        Self::begin_with_transport(Box::new(transport))
    }

    /// Abre el transporte Odin por el puerto serie indicado
    /// (COM de Download Mode) y hace el mismo inicio de sesión
    /// que begin(). En Windows, el driver Samsung liga esa
    /// interfaz CDC ACM y el bulk USB no puede reclamarla: este
    /// es el camino que funciona ahí (brokkr-flash corre todo
    /// Odin por ese COM).
    pub fn begin_serial(port_name: &str) -> Result<Self, ChannelError> {
        let transport = SerialTransport::open(port_name)?;
        Self::begin_with_transport(Box::new(transport))
    }

    /// Inicio de sesión compartido por begin() y begin_serial():
    /// intento DVIF (best-effort), handshake ODIN/LOKE, 0x64/0x00,
    /// pausa de 3 s y 0x64/0x05 si el protocolo es >= 2. Idéntico
    /// en los dos transportes.
    pub(crate) fn begin_with_transport(mut transport: Box<dyn OdinTransport>) -> Result<Self, ChannelError> {
        // Antes del handshake: intento best-effort de leer la
        // información del equipo por DVIF (ver probe_download_info).
        // Si el teléfono no contesta o contesta otra cosa, se
        // sigue con el handshake ODIN normal, sin error.
        let download_info = probe_download_info(&mut transport);
        // Handshake: "ODIN" -> "LOKE", con reintentos (odin4
        // #284: 5 intentos de 2 s). El primer ODIN puede
        // perderse (teléfono aún enumerando, endpoint sin
        // re-armar) y el LOKE puede venir detrás de otra
        // respuesta (un "FAIL" viejo, o el resto de una DVIF):
        // por eso, si la primera lectura no es LOKE pero trae
        // algo, se lee una vez más sin reescribir ODIN antes de
        // rendir ese intento. Si tras los 5 intentos no hay
        // LOKE, el error dice si el teléfono contestó DVIF
        // (está en Download y responde, pero el handshake no
        // completó: hay que volver a entrar en Download) o si
        // no contestó a nada (no está en Download, o el puerto
        // no es el del teléfono).
        let mut last_text = String::new();
        let mut handshake_ok = false;
        for attempt in 1..=ODIN_HANDSHAKE_MAX_ATTEMPTS {
            transport.write(b"ODIN", ODIN_HANDSHAKE_TIMEOUT)?;
            let reply = transport.read_packet(ODIN_HANDSHAKE_TIMEOUT)?;
            let mut text = String::from_utf8_lossy(&reply).into_owned();
            if !is_loke_reply(&text) && !text.is_empty() {
                // El LOKE puede venir partido ("LO" + "KE") o
                // detrás de un "FAIL" viejo o del resto de una
                // respuesta anterior (p. ej. una DVIF): una
                // lectura más, sin reescribir ODIN, y se ACUMULA
                // (comparar el segundo trozo solo perdería el
                // LOKE partido).
                if let Ok(more) = transport.read_packet(Duration::from_millis(500)) {
                    text.push_str(&String::from_utf8_lossy(&more));
                }
            }
            if is_loke_reply(&text) {
                handshake_ok = true;
                break;
            }
            last_text = text;
            if attempt < ODIN_HANDSHAKE_MAX_ATTEMPTS {
                // Stop durante la apertura: no agotar los 5
                // intentos de 2 s si el usuario ya paró (la
                // apertura del flasheo tarda hasta ~39 s en un
                // teléfono en silencio; Gemini tanda 8).
                if crate::core::cancel::sleep_or_cancel(ODIN_OPEN_RETRY_DELAY) {
                    return Err(ChannelError::Cancelled);
                }
            }
        }
        if !handshake_ok {
            return Err(ChannelError::Protocol(format!(
                "Odin handshake mismatch: expected LOKE, got {last_text:?} (tras {ODIN_HANDSHAKE_MAX_ATTEMPTS} intentos). {}",
                if download_info.is_some() {
                    "El teléfono contestó DVIF pero el handshake no completó: vuelve a entrar en Download Mode y reintenta."
                } else {
                    "El teléfono no contestó ni a DVIF ni a ODIN: revisa que esté en Download Mode (pantalla Downloading...) y que el puerto sea el correcto."
                }
            )));
        }

        // Drenar restos del handshake: si el teléfono contestó
        // a dos ODIN (el primero tardío y el reintento), un
        // segundo LOKE puede quedar en el buffer y desfasar la
        // lectura de 0x64/0x00 (leer "LOKE" + 4 bytes de la
        // caja de respuesta como si fuera la respuesta entera).
        // Nada legítimo puede estar en vuelo aún (no se ha
        // enviado ninguna caja de comando), así que lo que haya
        // se descarta. Best-effort: si no hay nada, no pasa nada.
        let _ = transport.read_packet(Duration::from_millis(100));

        let mut session = Self {
            transport,
            protocol_version: 0,
            lz4_supported: false,
            packet_size: ODIN_PACKET_SIZE_V1,
            download_info,
            slice_timeout: ODIN_SLICE_TIMEOUT_V1,
            // Dry-run desactivado: la sesión nace escribiendo de
            // verdad; el que llama lo activa con set_dry_run(true).
            dry_run: DryRun::new(),
            // Sin informe de progreso: lo activa el que llama con
            // set_flash_progress() antes de flashear.
            flash_progress: None,
            // Sin total de sesión anunciado: lo anuncia el que
            // llama con announce_session_total_bytes() antes de
            // flashear varias particiones, o cada flasheo anuncia
            // su propio total si nadie lo anunció.
            announced_session_total: None,
        };

        // Iniciar sesión: 0x64/0x00, intData[0] = versión pedida.
        // samloader pide 0x05 (verificado en un log real con un
        // Galaxy S9); el documento de odin4 dice 0x7FFFFFFF.
        let value =
            session.request_and_response(ODIN_CMD_SESSION, 0x00, &[0x05], ODIN_COMMAND_TIMEOUT)?;
        // ack 0 = versión 1 (bootloaders viejos); si no, la versión va
        // en los 16 bits altos. El bit 0x8000 marca soporte LZ4.
        session.protocol_version = if value == 0 { 1 } else { value >> 16 };

        // samloader espera 3 s tras iniciar la sesión, antes de
        // configurarla. Con Stop, se sale antes (sleep_or_cancel
        // sondea el flag cada 100 ms; Gemini tanda 8).
        if crate::core::cancel::sleep_or_cancel(ODIN_SESSION_SETUP_DELAY) {
            return Err(ChannelError::Cancelled);
        }

        if session.protocol_version >= 2 {
            session.lz4_supported = (value & 0x8000) != 0;
            session.slice_timeout = ODIN_SLICE_TIMEOUT_V2;
            session.packet_size = ODIN_PACKET_SIZE_V2;
            // Fijar el tamaño de trozo: 0x64/0x05, intData[0] = 1 MiB.
            session.request_ok(
                ODIN_CMD_SESSION,
                0x05,
                &[session.packet_size as u32],
                ODIN_COMMAND_TIMEOUT,
            )?;
        }

        Ok(session)
    }

    /// Inicia una sesión con el primer equipo en Download Mode.
    /// Intenta PRIMERO el puerto serie (si hay exactamente un
    /// candidato Samsung) y, si falla, cae al USB bulk. Si ambos
    /// fallan, el error menciona los dos motivos. Sin llamadores
    /// hoy (la consola y la GUI abren por id/puerto): se conserva
    /// como apertura por primer equipo disponible.
    #[allow(dead_code)]
    pub fn begin_first() -> Result<Self, ChannelError> {
        Self::begin_first_on_port(None)
    }

    /// Como begin_first(), pero con un puerto serie concreto
    /// (p. ej. el elegido en la barra superior de la GUI):
    /// primero ese COM y, si falla, el USB bulk. Con None es
    /// begin_first() (candidato único, luego USB).
    #[allow(dead_code)]
    pub fn begin_first_on_port(port: Option<&str>) -> Result<Self, ChannelError> {
        match port {
            Some(port) => Self::begin_first_try_serial(port),
            None => {
                if let Some(port) = find_unique_samsung_serial_port() {
                    return Self::begin_first_try_serial(&port);
                }
                Self::begin_first_usb()
            }
        }
    }

    /// Intento serie de begin_first(): el COM dado y, si falla,
    /// el USB bulk, con el error combinado si ambos fallan.
    #[allow(dead_code)]
    fn begin_first_try_serial(port: &str) -> Result<Self, ChannelError> {
        match Self::begin_serial(port) {
            Ok(session) => Ok(session),
            Err(serial_error) => match Self::begin_first_usb() {
                Ok(session) => Ok(session),
                Err(usb_error) => Err(ChannelError::Protocol(format!(
                    "Odin serial {port} failed: {serial_error}; USB failed: {usb_error}"
                ))),
            },
        }
    }

    /// El camino USB de begin_first(), sin intento serie previo.
    #[allow(dead_code)]
    fn begin_first_usb() -> Result<Self, ChannelError> {
        let info = find_first_device_info(DeviceMode::DownloadMode)
            .ok_or_else(|| ChannelError::NotFound("no Download Mode device found".to_string()))?;
        Self::begin(&info)
    }

    /// Inicia una sesión con el equipo en Download Mode de este
    /// DeviceId (el del evento del watcher). Como begin_first():
    /// primero el puerto serie si hay un único candidato, luego
    /// el USB de este equipo; si ambos fallan, el error menciona
    /// los dos motivos.
    pub fn begin_by_id(id: nusb::DeviceId) -> Result<Self, ChannelError> {
        Self::begin_by_id_on_port(id, None)
    }

    /// Como begin_by_id(), pero con un puerto serie concreto
    /// (p. ej. el elegido en la barra superior de la GUI):
    /// primero ese COM y, si falla, el USB de este equipo. Con
    /// None es begin_by_id() (candidato único, luego USB).
    pub fn begin_by_id_on_port(
        id: nusb::DeviceId,
        port: Option<&str>,
    ) -> Result<Self, ChannelError> {
        match port {
            Some(port) => Self::begin_by_id_try_serial(id, port),
            None => {
                if let Some(port) = find_unique_samsung_serial_port() {
                    return Self::begin_by_id_try_serial(id, &port);
                }
                Self::begin_by_id_usb(id)
            }
        }
    }

    /// Intento serie de begin_by_id(): el COM dado y, si falla,
    /// el USB de este equipo, con el error combinado si ambos
    /// fallan.
    fn begin_by_id_try_serial(id: nusb::DeviceId, port: &str) -> Result<Self, ChannelError> {
        match Self::begin_serial(port) {
            Ok(session) => Ok(session),
            Err(serial_error) => match Self::begin_by_id_usb(id) {
                Ok(session) => Ok(session),
                Err(usb_error) => Err(ChannelError::Protocol(format!(
                    "Odin serial {port} failed: {serial_error}; USB failed: {usb_error}"
                ))),
            },
        }
    }

    /// El camino USB de begin_by_id(), sin intento serie previo.
    fn begin_by_id_usb(id: nusb::DeviceId) -> Result<Self, ChannelError> {
        let info = find_device_info(id)
            .ok_or_else(|| ChannelError::NotFound("device not found".to_string()))?;
        Self::begin(&info)
    }

    /// Apertura con reintentos: llama a `open` hasta
    /// `attempts` veces (mínimo 1), con una pausa corta entre
    /// intentos. El handshake serie es inestable en hardware
    /// real (A505G 2026-11-20: LOKE vacío en intentos sueltos
    /// y éxito en el siguiente): rendirse al primer fallo
    /// pierde sesiones que el segundo intento abre. Si todos
    /// fallan, el error dice cuántos intentos se hicieron y
    /// trae el último motivo.
    fn open_with_retries<F>(mut open: F, attempts: u32) -> Result<Self, ChannelError>
    where
        F: FnMut() -> Result<Self, ChannelError>,
    {
        let attempts = attempts.max(1);
        let mut last_error: Option<ChannelError> = None;
        for attempt in 1..=attempts {
            match open() {
                Ok(session) => return Ok(session),
                Err(error) => {
                    last_error = Some(error);
                    if attempt < attempts {
                        // Stop entre intentos: no seguir abriendo
                        // sesiones que el usuario ya no quiere.
                        if crate::core::cancel::sleep_or_cancel(ODIN_OPEN_RETRY_DELAY) {
                            return Err(ChannelError::Cancelled);
                        }
                    }
                }
            }
        }
        match last_error {
            Some(error) => Err(ChannelError::Protocol(format!(
                "Odin open failed after {attempts} attempts: {error}"
            ))),
            None => Err(ChannelError::Protocol(
                "Odin open failed: no attempt ran".to_string(),
            )),
        }
    }

    /// Como begin_by_id(), con reintentos del handshake
    /// (ODIN_OPEN_MAX_ATTEMPTS). Úsala en los flujos que no
    /// pueden permitirse perder la sesión por un LOKE vacío
    /// transitorio: lectura del PIT, reapertura tras el
    /// reinicio a Download, y la apertura del flasheo de
    /// firmware (cada intento reabre el puerto desde cero,
    /// con su probe DVIF y su handshake con reintentos).
    pub fn begin_by_id_with_retries(
        id: nusb::DeviceId,
        attempts: u32,
    ) -> Result<Self, ChannelError> {
        Self::begin_by_id_with_retries_on_port(id, attempts, None)
    }

    /// Como begin_by_id_with_retries(), pero con un puerto
    /// serie concreto (p. ej. el elegido en la barra superior
    /// de la GUI). Con None es begin_by_id_with_retries().
    pub fn begin_by_id_with_retries_on_port(
        id: nusb::DeviceId,
        attempts: u32,
        port: Option<&str>,
    ) -> Result<Self, ChannelError> {
        Self::open_with_retries(|| Self::begin_by_id_on_port(id, port), attempts)
    }

    /// El primer equipo en Download Mode de la lista dada, o
    /// None si no hay ninguno. Función pura para poder probar
    /// la selección sin USB; la espera la usa con listas
    /// frescas en cada sondeo.
    pub fn find_download_device(devices: &[UsbDevice]) -> Option<UsbDevice> {
        devices
            .iter()
            .find(|device| device.mode == DeviceMode::DownloadMode)
            .cloned()
    }

    /// Espera a que un equipo en Download Mode aparezca (o
    /// reaparezca tras un reinicio a Download), sondeando cada
    /// 500 ms hasta `timeout`. El equipo re-enumera con otro
    /// DeviceId, así que se devuelve el UsbDevice fresco y el
    /// que llama reabre la sesión con su id. Devuelve None si
    /// se agota el timeout o el usuario pulsa Stop (el botón
    /// Stop de la GUI pone el token de cancelación): en ese
    /// caso el que llama no borra nada y lo dice claro.
    pub fn wait_for_download_device(timeout: Duration) -> Option<UsbDevice> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(device) = Self::find_download_device(&list_devices()) {
                return Some(device);
            }
            if Instant::now() >= deadline || crate::core::cancel::cancel_requested() {
                return None;
            }
            thread::sleep(ODIN_REAPPEAR_POLL_INTERVAL);
        }
    }

    /// Descripción del transporte de esta sesión ("serial COM6"
    /// o "USB bulk"), para que la UI lo registre.
    pub fn transport_description(&self) -> String {
        self.transport.description()
    }

    /// Equipos en Download Mode conectados ahora mismo. Sin
    /// llamadores hoy (la consola y la GUI seleccionan por id):
    /// se conserva como listado directo del protocolo.
    #[allow(dead_code)]
    pub fn find_devices() -> Vec<UsbDevice> {
        list_devices()
            .into_iter()
            .filter(|d| d.mode == DeviceMode::DownloadMode)
            .collect()
    }

    /// Activa o desactiva el paquete vacío tras las cajas de comando
    /// (por defecto desactivado; activarlo solo en equipos que lo
    /// piden, como los "Gadget Serial" de samloader, p. ej. S10).
    /// Sin llamadores hoy: se conserva como ajuste del protocolo.
    #[allow(dead_code)]
    pub fn set_zlp_after_commands(&mut self, enabled: bool) {
        self.transport.set_zlp_after_commands(enabled);
    }

    /// Activa o desactiva el dry-run. Desactivarlo es la
    /// confirmación explícita del que llama para escribir de
    /// verdad (§13.4, mismo patrón que DaSession/XFlashSession).
    /// En dry-run, flash(), flash_lz4(), send_pit(),
    /// erase_userdata(), erase_userdata_and_reboot() y
    /// overwrite_partitions_with_zeros_and_reboot() validan
    /// todo (límites, tamaños, partición destino) y anotan la
    /// acción en el plan, sin tráfico USB. La sesión nace con
    /// dry-run DESACTIVADO.
    ///
    /// Fuera del dry-run (no se guardan, por diseño): begin()
    /// (el handshake es necesario para crear la sesión, como en
    /// el DA), dump_pit() (solo lectura),
    /// set_total_bytes() (solo actualiza el indicador de
    /// progreso del equipo) y end_session()/reboot_*/finish()
    /// (cierre y reinicio: no escriben flash, pero sí son
    /// visibles en el equipo — no se debe pedir reinicio tras
    /// un dry-run).
    pub fn set_dry_run(&mut self, enabled: bool) {
        self.dry_run.set_enabled(enabled);
    }

    /// La guarda de dry-run de esta sesión.
    pub fn dry_run(&self) -> &DryRun {
        &self.dry_run
    }

    /// El plan acumulado del dry-run, en texto.
    pub fn dry_run_plan(&self) -> String {
        self.dry_run.display()
    }

    /// Informa al equipo del total de bytes a flashear en la sesión
    /// (0x64/0x02, tamaño de 64 bits). Solo actualiza el indicador de
    /// progreso del equipo. Para un flasheo de varias particiones,
    /// el que llama anuncia el total de TODAS con
    /// announce_session_total_bytes() una sola vez antes de
    /// flashear; este método queda como anuncio por partición
    /// (flasheos de una sola partición) y como envío de bajo nivel.
    pub fn set_total_bytes(&mut self, total_bytes: u64) -> Result<(), ChannelError> {
        self.request_ok(
            ODIN_CMD_SESSION,
            0x02,
            &[total_bytes as u32, (total_bytes >> 32) as u32],
            ODIN_COMMAND_TIMEOUT,
        )
    }

    /// Reabre el transporte de la sesión sin tocarla: la sesión
    /// Odin vive en el bootloader, el puerto es solo el tubo.
    /// Devuelve true si el transporte se reabrió de verdad
    /// (serie); false en bulk (no-op). El transporte suelta
    /// nuestro handle ANTES de abrir el nuevo (en Windows el
    /// COM es exclusivo: abrir con el viejo en mano falla
    /// siempre con acceso denegado por nuestro propio handle,
    /// log 2026-11-20 13:06 UTC), así que si la reapertura
    /// falla con acceso denegado es porque el puerto no se
    /// pudo volver a adquirir: otro programa lo tomó en ese
    /// momento o el driver no lo soltó. En ese caso la sesión
    /// quedó SIN puerto y hay que abrir una nueva con
    /// handshake; el error lo dice claro en vez de acusar a
    /// SamFw/Odin de un fallo nuestro.
    pub fn reopen_transport(&mut self) -> Result<bool, ChannelError> {
        self.transport.reopen().map_err(|error| {
            if error.is_access_denied() {
                ChannelError::Usb(format!(
                    "could not reopen the serial port: our handle was already released before re-opening, so the port could not be re-acquired — it is in use by another program or the driver has not released it yet; close SamFw, Odin or any other tool using the port and try again. The Odin session lost its port and must be opened again with a new handshake (underlying error: {error})"
                ))
            } else {
                ChannelError::Usb(format!(
                    "could not reopen the serial port: the Odin session lost its port and must be opened again with a new handshake (underlying error: {error})"
                ))
            }
        })
    }

    /// set_total_bytes con un solo reintento tras reapertura:
    /// si la primera escritura falla con acceso denegado (el
    /// handle del puerto murió en espera, log 2026-11-20 12:19
    /// UTC), reabre el transporte UNA vez y reintenta esa misma
    /// escritura una sola vez. set_total_bytes es una caja de
    /// comando idempotente (solo anuncia el total), así que
    /// reintentarla es seguro. Cualquier otro error, o un fallo
    /// del reintento, se propaga sin más intentos; las demás
    /// escrituras del flasheo no pasan por aquí y no se
    /// reintentan.
    fn set_total_bytes_with_reopen_retry(
        &mut self,
        total_bytes: u64,
    ) -> Result<(), ChannelError> {
        match self.set_total_bytes(total_bytes) {
            Ok(()) => Ok(()),
            Err(error) if error.is_access_denied() => {
                self.reopen_transport()?;
                self.set_total_bytes(total_bytes)
            }
            Err(error) => Err(error),
        }
    }

    /// Anuncia UNA sola vez el total de bytes a flashear en la
    /// sesión (0x64/0x02, tamaño de 64 bits, DESCOMPRIMIDO): el
    /// total de TODAS las particiones del plan, no el de una.
    /// Con el total anunciado, los flasheos de partición ya no
    /// re-anuncian su propio total y la barra de progreso del
    /// teléfono sigue el flasheo completo en vez de reiniciarse
    /// en cada partición (log 2026-11-23 20:40 EST: la barra del
    /// teléfono no mostraba nada mientras la herramienta marcaba
    /// SUPER al 63%). odin4 tuvo el mismo bug — set_total_bytes
    /// por fichero en modo legacy — y lo arregló igual: total
    /// global una sola vez antes de flashear (PR #20, v5.1.0);
    /// el doc THOR_PROTOCOL.md §4.1.3 lo define como "total
    /// firmware size to be transferred". Un total 0 no se
    /// anuncia (no hay nada que flashear) y anunciar dos veces
    /// el mismo total no reenvía nada. En dry-run solo anota el
    /// plan, sin tráfico.
    pub fn announce_session_total_bytes(
        &mut self,
        total_bytes: u64,
    ) -> Result<(), ChannelError> {
        if total_bytes == 0 {
            return Ok(());
        }
        if self.announced_session_total == Some(total_bytes) {
            return Ok(());
        }
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin set session total bytes",
                format!("session total {total_bytes} bytes (decompressed)"),
                total_bytes,
            );
        } else {
            self.set_total_bytes_with_reopen_retry(total_bytes)?;
        }
        self.announced_session_total = Some(total_bytes);
        Ok(())
    }

    /// Borra TODOS los datos de usuario (factory reset) con el
    /// comando de sesión 0x64/0x07 (NandErase de samloader-rs:
    /// borrado hardware de la partición userdata por UEFI
    /// EraseBlock, incluidos los metadatos de particiones
    /// dinámicas). DESTRUCTIVO e irreversible: no hay vuelta
    /// atrás y hay que hacer copia de lo importante antes. El
    /// que llama DEBE pedir confirmación explícita (ventana en
    /// la GUI, ask_yes_no en consola) antes de llamar aquí.
    /// Devuelve el tamaño de sector de borrado que contesta el
    /// equipo (valor del ack; samloader-rs lo llama "erased
    /// sectors"). En dry-run no manda nada: anota la acción en
    /// el plan y devuelve 0 (sin tamaño conocido).
    pub fn erase_userdata(&mut self) -> Result<u32, ChannelError> {
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin erase userdata",
                "userdata partition (all user data, factory reset)".to_string(),
                0,
            );
            return Ok(0);
        }
        // Stop antes de mandar el borrado: una vez enviado el
        // 0x64/0x07 no se puede interrumpir la espera (hasta
        // 60 s), el teléfono ya está borrando (Gemini tanda 8).
        if crate::core::cancel::cancel_requested() {
            return Err(ChannelError::Cancelled);
        }
        self.request_and_response(
            ODIN_CMD_SESSION,
            ODIN_SESSION_ERASE_USERDATA,
            &[],
            ODIN_ERASE_TIMEOUT,
        )
    }

    /// Borra TODOS los datos de usuario (0x64/0x07) y, si el
    /// borrado fue real, cierra la sesión y reinicia el equipo
    /// al sistema (0x67/0x01). Si el borrado falla, NO se
    /// reinicia. En dry-run no se borra ni se reinicia: solo
    /// anota el plan (lo hace erase_userdata()). El fallo del
    /// reinicio no invalida el borrado ya hecho: se refleja en
    /// reboot_sent y se devuelve el tamaño igual.
    pub fn erase_userdata_and_reboot(&mut self) -> Result<EraseUserdataOutcome, ChannelError> {
        let sectors = self.erase_userdata()?;
        if self.dry_run.is_enabled() {
            return Ok(EraseUserdataOutcome {
                sectors,
                reboot_sent: false,
            });
        }
        // Como Heimdall: la sesión se termina siempre antes de
        // reiniciar. Ambos pasos son best-effort: el borrado ya
        // se hizo, y el que llama registra el resultado.
        let _ = self.end_session();
        let reboot_sent = self.reboot_device().is_ok();
        Ok(EraseUserdataOutcome {
            sectors,
            reboot_sent,
        })
    }

    /// Sobrescribe las particiones seleccionadas con ceros,
    /// por el flujo "Download/Odin: leer PIT y limpiar
    /// particiones con ceros".
    ///
    /// ESTO NO ES UN BORRADO y nunca se presenta como tal:
    /// no existe ningún comando Odin verificado para borrar
    /// una partición arbitraria (ver
    /// ZERO_OVERWRITE_NOT_AN_ERASE). Lo que se hace es
    /// generar una imagen llena de ceros del tamaño de cada
    /// partición —tamaño tomado del PIT con
    /// partition_capacity(), blocks × 512 en MMC y × 4096 en
    /// UFS— y flashearla por el camino normal de flasheo
    /// (flash(), 0x66), con sus validaciones (check_flash_bounds).
    /// Odin no puede leer el contenido original antes, así
    /// que NO hay backup del contenido: solo del PIT, que el
    /// flujo guarda antes. DESTRUCTIVO e irreversible: el que
    /// llama DEBE pedir confirmación explícita antes.
    ///
    /// Límites defensivos (regla anti-brick): se rechaza
    /// cualquier partición con capacidad desconocida
    /// (blocks=0, como userdata, o tipo de dispositivo sin
    /// tamaño de bloque conocido) y cualquier partición de
    /// más de MAX_ZERO_OVERWRITE_BYTES (256 MiB). userdata
    /// se rechaza siempre con USERDATA_NOT_ZEROABLE_HERE:
    /// su borrado es el NandErase 0x64/0x07 de su botón
    /// propio. Toda la selección se valida ANTES de escribir
    /// nada, así que un rechazo no deja la mitad hecha.
    ///
    /// Al terminar de escribir todas las seleccionadas,
    /// cierra la sesión (0x67/0x00) y reinicia al sistema
    /// (0x67/0x01), igual que erase_userdata_and_reboot():
    /// la limpieza solo tiene efecto en el arranque normal.
    /// Si una escritura falla, NO se reinicia. Si el
    /// reinicio falla, no invalida la escritura: se refleja
    /// en reboot_sent. En dry-run valida todo, anota el plan
    /// (partición + tamaño de ceros) y no envía nada ni
    /// reinicia.
    pub fn overwrite_partitions_with_zeros_and_reboot(
        &mut self,
        entries: &[PitEntry],
    ) -> Result<ZeroOverwriteOutcome, ChannelError> {
        if entries.is_empty() {
            return Err(ChannelError::Protocol(
                "no partition selected: nothing to overwrite with zeros".to_string(),
            ));
        }
        if entries.iter().any(is_userdata_partition) {
            return Err(ChannelError::Protocol(
                USERDATA_NOT_ZEROABLE_HERE.to_string(),
            ));
        }
        if let Some(critical) = entries
            .iter()
            .find(|entry| is_critical_partition_name(&entry.name))
        {
            // Odin no puede leer el contenido para respaldarlo:
            // una crítica a cero es brick o IMEI perdido sin
            // vuelta atrás. frp y persistent no están en la
            // lista: son el objetivo del borrado FRP.
            return Err(ChannelError::Protocol(format!(
                "partition {} (id {}) is critical (bootloader, partition table, NVRAM/EFS or seccfg): refusing to overwrite with zeros; Odin cannot read its content back for a backup",
                critical.name, critical.partition_id
            )));
        }
        // Validación completa ANTES de escribir nada: tamaño
        // conocido del PIT y dentro del límite de 256 MiB.
        let mut plan: Vec<(&PitEntry, u64)> = Vec::with_capacity(entries.len());
        for entry in entries {
            let capacity = match partition_capacity(entry)? {
                Some(capacity) => capacity,
                None => {
                    return Err(ChannelError::Protocol(format!(
                        "partition {} (id {}) has unknown size (blocks=0 or unknown device type {}): refusing to overwrite with zeros; the size must come from the PIT",
                        entry.name, entry.partition_id, entry.device_type
                    )));
                }
            };
            if capacity > MAX_ZERO_OVERWRITE_BYTES {
                return Err(ChannelError::Protocol(format!(
                    "partition {} (id {}) is {} bytes, over the {} MiB zero-overwrite limit: refusing to build the zero image",
                    entry.name,
                    entry.partition_id,
                    capacity,
                    MAX_ZERO_OVERWRITE_BYTES / (1024 * 1024)
                )));
            }
            plan.push((entry, capacity));
        }
        if self.dry_run.is_enabled() {
            for (entry, size) in &plan {
                self.dry_run.record(
                    "odin overwrite partition with zeros",
                    format!(
                        "partition {} (id {}): {} zero bytes (NOT a real erase; no backup of the original content)",
                        entry.name, entry.partition_id, size
                    ),
                    *size,
                );
            }
            return Ok(ZeroOverwriteOutcome {
                overwritten: plan
                    .iter()
                    .map(|(entry, size)| (entry.name.clone(), *size))
                    .collect(),
                reboot_sent: false,
                port_reopened: false,
            });
        }
        // Reapertura proactiva del puerto (log 2026-11-20
        // 12:19 UTC, A505G): la sesión guardada mantuvo el
        // COM abierto mientras esperaba entre la lectura del
        // PIT y la escritura, y el handle se murió en ese
        // rato ("Access is denied. (os error 5)" en el primer
        // write_all). La sesión Odin vive en el bootloader;
        // el puerto es solo el tubo, así que reabrirlo no
        // requiere un nuevo handshake ODIN→LOKE. En bulk es
        // no-op (reopen() devuelve false).
        let port_reopened = self.reopen_transport()?;
        let mut overwritten: Vec<(String, u64)> = Vec::with_capacity(plan.len());
        for (entry, size) in &plan {
            // Stop entre particiones y antes de asignar el búfer
            // (hasta 256 MiB): sin esto, el Stop solo paraba
            // dentro de cada partición, no entre ellas (Gemini
            // tanda 8).
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            // Ceros por streaming (flash_zeros): el lector es
            // io::repeat(0) y solo vive en RAM el slice en
            // curso (30 MiB), no la imagen entera (antes:
            // vec![0u8; size], hasta 256 MiB en un solo Vec).
            if let Err(error) = self.flash_zeros(entry, *size) {
                // El error dice qué particiones ya se pusieron
                // a cero: sin esto, un fallo en la k-ésima no
                // dejaba saber cuáles anteriores ya perdieron
                // su contenido.
                let done = if overwritten.is_empty() {
                    "none".to_string()
                } else {
                    overwritten
                        .iter()
                        .map(|(name, size)| format!("{name} ({size} bytes)"))
                        .collect::<Vec<String>>()
                        .join(", ")
                };
                return Err(ChannelError::Protocol(format!(
                    "zero-overwrite failed on partition {} (id {}): {error}; already overwritten with zeros: {done}",
                    entry.name, entry.partition_id
                )));
            }
            overwritten.push((entry.name.clone(), *size));
        }
        // Como Heimdall: la sesión se termina siempre antes
        // de reiniciar. Ambos pasos son best-effort: la
        // escritura ya se hizo, y el que llama registra el
        // resultado.
        let _ = self.end_session();
        let reboot_sent = self.reboot_device().is_ok();
        Ok(ZeroOverwriteOutcome {
            overwritten,
            reboot_sent,
            port_reopened,
        })
    }

    /// Descarga el PIT del equipo (0x65/0x01 tamaño, bloques de 500
    /// bytes con 0x65/0x02, fin con 0x65/0x03) y lo parsea y valida.
    pub fn dump_pit(&mut self) -> Result<PitData, ChannelError> {
        let total =
            self.request_and_response(ODIN_CMD_PIT, 0x01, &[], ODIN_COMMAND_TIMEOUT)? as usize;
        if total == 0 || total > 1 << 20 {
            return Err(ChannelError::Protocol(format!(
                "bad PIT size from device: {total}"
            )));
        }
        let blocks = total.div_ceil(PIT_BLOCK_SIZE);
        let mut buffer = Vec::with_capacity(total);
        for i in 0..blocks {
            // Stop entre bloques: el volcado es rápido (24
            // bloques en un PIT típico), pero con el equipo
            // trabado cada lectura puede tardar hasta el
            // timeout; sin este chequeo el Stop no paraba el
            // volcado (Gemini tanda 8).
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            // Manda el comando sin esperar respuesta: la respuesta a
            // este subcomando SON los datos en bruto.
            self.send_command(ODIN_CMD_PIT, 0x02, &[i as u32], ODIN_COMMAND_TIMEOUT)?;
            let want = (total - buffer.len()).min(PIT_BLOCK_SIZE);
            let block = self.transport.read_exact(want, ODIN_COMMAND_TIMEOUT)?;
            buffer.extend_from_slice(&block);
        }
        // Drenaje best-effort de un posible paquete vacío final
        // (algunos equipos viejos, p. ej. Tab S2 VE, lo mandan).
        let _ = self.transport.read_packet(ODIN_EMPTY_PACKET_TIMEOUT);
        // Cierre best-effort: los datos del PIT ya están
        // completos y parse_pit los valida; si el equipo no
        // contesta el fin de transferencia, el volcado sigue
        // siendo válido. libmjolnir hace lo mismo (r3pwn y el
        // fork lineageos-infra: try/catch con "continuing
        // anyways..."). Antes, un fallo aquí descartaba un PIT
        // ya recibido y válido.
        let _ = self.request_ok(ODIN_CMD_PIT, 0x03, &[0], ODIN_COMMAND_TIMEOUT);
        parse_pit(&buffer)
    }

    /// Sube un PIT al equipo (0x65/0x00, 0x65/0x01 con el tamaño,
    /// datos en bruto, 0x65/0x02 con el tamaño). Valida el PIT antes
    /// de enviar nada. OJO: esto reescribe la tabla de particiones;
    /// un PIT incorrecto puede dejar el equipo sin arrancar.
    /// Secuencia de odin4 (odin_send_pit): el VOLCADO usa 0x01
    /// tamaño / 0x02 bloque / 0x03 fin, pero la SUBIDA usa 0x01
    /// tamaño / 0x02 fin. La versión anterior mandaba 0x02 tamaño
    /// / 0x03 fin (copiado del volcado) y el A115F lo rechazó en
    /// hardware (2026-11-23): LOKE error en 0x65/0x03 y "SECURE
    /// CHECK FAIL : PIT" en pantalla, sin escribir nada.
    /// Los tres pasos aceptan cualquier valor no negativo
    /// (odin_fail_check), no solo 0: el teléfono contesta
    /// 0x65/0x01 con el tamaño de su PIT actual (12.288 en el
    /// A115F, observado 2026-11-23) y exigir 0 ahí rompía la
    /// subida ("returned 12288 (expected 0)").
    /// Añade el paso de send_pit al error, sin duplicar el
    /// prefijo "protocol error:" cuando el error ya es de
    /// protocolo: el reintento 2026-11-24 04:04 UTC falló con
    /// "short read: got 0 of 8 bytes" sin decir en qué paso, y
    /// no se pudo saber si el teléfono se quedó mudo en
    /// 0x65/0x00, en 0x65/0x01, en el ACK de los datos o en
    /// 0x65/0x02. Con esto, el próximo log lo dice.
    fn pit_step_error(step: &str, error: ChannelError) -> ChannelError {
        match error {
            ChannelError::Protocol(message) => {
                ChannelError::Protocol(format!("{step}: {message}"))
            }
            other => ChannelError::Protocol(format!("{step}: {other}")),
        }
    }

    pub fn send_pit(&mut self, pit_bytes: &[u8]) -> Result<(), ChannelError> {
        // parse_pit también lleva el nombre del paso: es previo
        // al transporte, pero uniforma que TODO error de send_pit
        // diga de dónde sale (Gemini, revisión 2026-11-24).
        let pit = parse_pit(pit_bytes)
            .map_err(|error| Self::pit_step_error("send_pit parse PIT", error))?;
        let size = pit.raw.len() as u32;

        // En dry-run: el PIT ya está validado arriba; se anota y
        // no se manda nada al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin send_pit",
                format!("PIT with {} entries", pit.entries.len()),
                size as u64,
            );
            return Ok(());
        }

        // Los tres pasos usan request_and_response (la comprobación
        // de odin4 odin_fail_check: falla solo si el tipo no es
        // 0x65 o el valor es negativo), NO request_ok: el teléfono
        // contesta 0x65/0x01 con el tamaño de su PIT actual
        // (12.288 en el A115F) y exigir 0 ahí rompía la subida.
        let _ = self
            .request_and_response(ODIN_CMD_PIT, 0x00, &[], ODIN_COMMAND_TIMEOUT)
            .map_err(|error| Self::pit_step_error("send_pit 0x65/0x00", error))?;
        // Subcomando 0x01 con el tamaño (odin4 odin_send_pit:
        // "PitSendStart"). No es 0x02: ese es el bloque en el
        // volcado y el fin en la subida.
        let _ = self
            .request_and_response(ODIN_CMD_PIT, 0x01, &[size], ODIN_COMMAND_TIMEOUT)
            .map_err(|error| {
                Self::pit_step_error("send_pit 0x65/0x01 (PitSendStart)", error)
            })?;

        // Los datos van en UN SOLO write (odin4 odin_send_pit:
        // bulk_write_all con todo el PIT). La versión anterior
        // los troceaba en 1024 B por sugerencia de DeepSeek
        // (límite bulk en algunos drivers USB) y el reintento
        // 2026-11-24 04:04 UTC se quedó sin ACK del teléfono
        // tras los trozos; el intento 2026-11-24 03:33 UTC con
        // un solo write SÍ recibió el ACK (falló después, en el
        // subcomando, por la numeración vieja). El troceado es
        // la única diferencia del paso de datos entre ambos
        // intentos, así que se vuelve al write único,
        // odin4-exacto. El ACK se lee una sola vez al final.
        // Stop: si ya se pidió antes de empezar, no se sube nada;
        // una vez enviados los datos, el 0x65/0x02 final se manda
        // siempre (dejar el PIT a medias sería peor que terminar).
        if crate::core::cancel::cancel_requested() {
            return Err(ChannelError::Cancelled);
        }
        self.transport
            .write(&pit.raw, ODIN_COMMAND_TIMEOUT)
            .map_err(|error| {
                Self::pit_step_error("send_pit PIT data (single write)", error)
            })?;
        // Tras los datos, el equipo responde con un ACK de trozo
        // (tipo 0x00) o con una respuesta 0x65 (samloader acepta las dos).
        // La lectura usa el timeout largo (5 s, solo aquí): el
        // teléfono valida el PIT antes de contestar.
        let response = self
            .read_response(ODIN_PIT_DATA_ACK_TIMEOUT)
            .map_err(|error| Self::pit_step_error("send_pit data ACK", error))?;
        if response.is_fail() || response.signed_value() < 0 {
            return Err(ChannelError::Protocol(format!(
                "send_pit data ACK: PIT data rejected by LOKE: {} ({})",
                response.signed_value(),
                odin_loke_error_name(response.signed_value())
            )));
        }
        if response.response_type != ODIN_STREAMING_CHUNK_ACK
            && response.response_type != ODIN_CMD_PIT
        {
            return Err(ChannelError::Protocol(format!(
                "send_pit data ACK: PIT data response type mismatch: expected 0x00 or 0x65, got 0x{:x}",
                response.response_type
            )));
        }

        // Fin de la subida (odin4 "PitSendComplete"): 0x02 con
        // el tamaño. No es 0x03: ese es el fin del volcado.
        let _ = self
            .request_and_response(ODIN_CMD_PIT, 0x02, &[size], ODIN_COMMAND_TIMEOUT)
            .map_err(|error| {
                Self::pit_step_error("send_pit 0x65/0x02 (PitSendComplete)", error)
            })?;
        Ok(())
    }

    /// Activa el informe de progreso del flasheo: la sesión
    /// llama a `callback` por cada trozo escrito, con el total
    /// general y el número de particiones que el que llama ya
    /// calculó del plan (los tamaños del plan: el fichero para
    /// las crudas, el .lz4 para las comprimidas). Sin efecto
    /// en dry-run (flash() vuelve antes de informar).
    /// Desactivar con clear_flash_progress().
    pub fn set_flash_progress(
        &mut self,
        callback: FlashProgressCallback,
        overall_total_bytes: u64,
        partitions_total: usize,
    ) {
        self.flash_progress = Some(FlashProgressTracker {
            callback,
            overall_total_bytes,
            partitions_total,
            completed_bytes: 0,
            partitions_done: 0,
            partition: String::new(),
            written_total: 0,
            written_done: 0,
            display_total: 0,
            current_partition_finished: false,
        });
    }

    /// Desactiva el informe de progreso del flasheo.
    pub fn clear_flash_progress(&mut self) {
        self.flash_progress = None;
    }

    /// Flashea una partición entera desde un lector, por slices
    /// de como máximo 30 MiB (0x66/0x00, 0x66/0x02 con el tamaño
    /// anunciado, trozos, 0x66/0x03 para confirmar). El lector
    /// solo se lee hacia delante, en orden, y `total_len` es su
    /// longitud exacta: el único búfer es el slice en curso
    /// (30 MiB), la imagen nunca vive entera en RAM. Si el
    /// lector se acaba antes de `total_len` (tar truncado,
    /// fichero cambiado entre el plan y el flasheo), error y
    /// no se sigue: un slice a medias no se confirma.
    /// Si la sesión no tiene ya un total anunciado
    /// (announce_session_total_bytes), antes anuncia el tamaño
    /// de esta partición con set_total_bytes(); si ya hay total
    /// de sesión, no se re-anuncia por partición.
    /// En dry-run valida el encaje en la partición y anota el
    /// plan, sin leer el lector ni tráfico USB.
    pub fn flash_from_reader<R: Read + ?Sized>(
        &mut self,
        entry: &PitEntry,
        reader: &mut R,
        total_len: u64,
    ) -> Result<(), ChannelError> {
        self.flash_from_reader_with_display_total(entry, reader, total_len, total_len)
    }

    /// Flashea una partición entera que ya vive en memoria:
    /// envoltorio fino sobre flash_from_reader. El camino de
    /// firmware (tar e imagen suelta) usa flash_from_reader
    /// directamente; los .lz4 sueltos de consola/GUI usan
    /// flash_lz4(). Se conserva como punto de entrada en
    /// memoria (lo usan los tests de equivalencia con el
    /// camino por streaming); en el binario sin tests no
    /// tiene llamadores en producción.
    #[allow(dead_code)]
    pub fn flash(&mut self, entry: &PitEntry, data: &[u8]) -> Result<(), ChannelError> {
        self.flash_from_reader(entry, &mut Cursor::new(data), data.len() as u64)
    }

    /// Flashea `size` bytes a cero en una partición, sin
    /// construir la imagen de ceros en RAM: el lector es
    /// io::repeat(0) y flash_from_reader solo guarda el slice
    /// en curso (30 MiB). Antes era vec![0u8; size] + flash(),
    /// hasta 256 MiB en un solo Vec (hallazgo 15 de
    /// rendimiento, resuelto de paso por este streaming).
    pub fn flash_zeros(&mut self, entry: &PitEntry, size: u64) -> Result<(), ChannelError> {
        self.flash_from_reader(entry, &mut std::io::repeat(0u8).take(size), size)
    }

    /// Como flash_from_reader(), pero el total que se muestra
    /// en el progreso es `display_total` en vez de `total_len`:
    /// para el camino LZ4 con descompresión en el host, donde
    /// `total_len` es la imagen descomprimida y el plan muestra
    /// el tamaño del .lz4. La fracción es exacta en bytes
    /// escritos; solo la cifra mostrada usa el total del plan.
    fn flash_from_reader_with_display_total<R: Read + ?Sized>(
        &mut self,
        entry: &PitEntry,
        reader: &mut R,
        total_len: u64,
        display_total: u64,
    ) -> Result<(), ChannelError> {
        check_flash_bounds(entry, total_len)?;
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin flash",
                format!("partition {} (id {})", entry.name, entry.partition_id),
                total_len,
            );
            return Ok(());
        }
        if let Some(tracker) = &mut self.flash_progress {
            tracker.begin_partition(&entry.name, total_len, display_total);
        }
        // Total de sesión ya anunciado (flash_firmware_slots):
        // no se re-anuncia por partición (odin4 tuvo el mismo
        // bug: set_total_bytes por fichero; lo arregló
        // anunciando el total global una sola vez antes de
        // flashear). Sin total de sesión, se anuncia el tamaño
        // de esta partición, como siempre.
        if self.announced_session_total.is_none() {
            self.set_total_bytes_with_reopen_retry(total_len)?;
        }
        // Un solo búfer de slice reutilizable (30 MiB): cada
        // slice se lee del lector, se flashea y se reutiliza
        // para el siguiente. read_exact falla si el lector se
        // acaba antes de total_len (imagen truncada).
        let mut buffer: Vec<u8> = Vec::with_capacity(ODIN_MAX_SLICE_SIZE);
        let mut offset: u64 = 0;
        while offset < total_len {
            let slice_len = (total_len - offset).min(ODIN_MAX_SLICE_SIZE as u64) as usize;
            buffer.resize(slice_len, 0);
            reader.read_exact(&mut buffer).map_err(|error| {
                ChannelError::Protocol(format!(
                    "short image data for partition {} (id {}): got {offset} of {total_len} bytes: {error}",
                    entry.name, entry.partition_id
                ))
            })?;
            offset += slice_len as u64;
            let is_last = offset >= total_len;
            self.flash_slice(entry, &buffer, is_last)?;
        }
        if let Some(tracker) = &mut self.flash_progress {
            tracker.finish_partition();
        }
        Ok(())
    }

    /// Flashea una partición desde un fichero .lz4 (frame LZ4):
    /// lo descomprime en el host (con validación de tamaños y
    /// límite duro por la capacidad de la partición) y flashea
    /// el resultado por el camino normal, en slices de 30 MiB.
    ///
    /// `expected_size` es el tamaño descomprimido que espera el
    /// que llama (p. ej. el del .tar.md5 o el del manifiesto),
    /// o None si no lo conoce: si se pasa y la cabecera del
    /// frame trae content size, ambos deben coincidir.
    ///
    /// Envoltorio fino sobre flash_lz4_from_reader para los
    /// llamadores que ya tienen el frame en memoria (flasheo
    /// de un .lz4 suelto en consola/GUI). El camino de
    /// firmware (tar e imagen suelta) usa
    /// flash_lz4_from_reader directamente.
    ///
    /// En dry-run se descomprime igualmente en el host (solo
    /// CPU, sin tráfico USB) para validar el tamaño real y
    /// que el frame sea decodificable, y se anota el plan sin
    /// tocar el equipo — pero por bloques y sin acumular la
    /// imagen descomprimida (antes se descomprimía entera
    /// también en dry-run). Para mandar el frame comprimido
    /// al equipo (LOKE descomprime), ver
    /// flash_lz4_compressed().
    pub fn flash_lz4(
        &mut self,
        entry: &PitEntry,
        compressed: &[u8],
        expected_size: Option<u64>,
    ) -> Result<(), ChannelError> {
        self.flash_lz4_from_reader(
            entry,
            &mut Cursor::new(compressed),
            compressed.len() as u64,
            expected_size,
        )
    }

    /// Flashea una partición desde un frame LZ4 leído de un
    /// lector, descomprimiendo por bloques en el host: el
    /// decoder (FrameDecoder) lee del lector encadenado
    /// (cabecera ya leída + resto del flujo) y cada bloque
    /// decodificado de 64 KiB va al slice en curso; al llenar
    /// un slice de 30 MiB se flashea antes de seguir
    /// decodificando. La imagen descomprimida NUNCA vive
    /// entera en RAM: como mucho un slice (30 MiB) más el
    /// bloque en curso. El lector solo se lee hacia delante,
    /// en orden, y `compressed_len` es su longitud exacta.
    ///
    /// Límites (igual que flash_lz4 antes): la cabecera que
    /// miente sobre el tamaño se rechaza ANTES de escribir
    /// nada (content size o expected size mayor que la
    /// capacidad de la partición); durante la decodificación
    /// se aborta si lo decodificado supera el límite duro.
    /// Matiz del streaming: si la cabecera MIENTE a la baja
    /// (anuncia poco y el frame decodifica más), el exceso
    /// se detecta a mitad de flasheo, con los slices ya
    /// enviados escritos; antes se detectaba antes de
    /// escribir nada, porque la imagen entera se
    /// descomprimía primero. Los frames honestos (todos los
    /// del firmware Samsung, que traen content size) no se
    /// ven afectados: el pre-chequeo los cubre.
    ///
    /// En dry-run se decodifica por bloques igual (solo CPU,
    /// sin tráfico USB) para validar el tamaño real y que el
    /// frame sea decodificable, y se anota el plan sin tocar
    /// el equipo.
    pub fn flash_lz4_from_reader<R: Read + ?Sized>(
        &mut self,
        entry: &PitEntry,
        reader: &mut R,
        compressed_len: u64,
        expected_size: Option<u64>,
    ) -> Result<(), ChannelError> {
        let header = read_lz4_header(reader)?;
        let header_size = parse_lz4_frame_header(&header)?;
        if let (Some(expected), Some(from_header)) = (expected_size, header_size) {
            if expected != from_header {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 size mismatch: caller expects {expected} bytes, frame header says {from_header}"
                )));
            }
        }
        let known_size = expected_size.or(header_size);
        let capacity = partition_capacity(entry)?;
        // Límite duro de la descompresión: la capacidad de la
        // partición si el PIT la determina; si no, el tamaño
        // conocido (esperado o de cabecera). Sin ningún límite
        // no se descomprime: una bomba de descompresión no
        // debe poder crecer sin cota.
        let max_bytes = match (capacity, known_size) {
            (Some(cap), _) => cap,
            (None, Some(size)) => size,
            (None, None) => {
                return Err(ChannelError::Protocol(
                    "cannot bound LZ4 decompression: partition capacity is unknown and neither an expected size nor a frame content size was given"
                        .to_string(),
                ));
            }
        };
        if let (Some(cap), Some(size)) = (capacity, known_size) {
            if size > cap {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 content size ({size} bytes) does not fit partition {} (id {}, capacity {} bytes): refusing, never truncating",
                    entry.name, entry.partition_id, cap
                )));
            }
        }
        let dry_run = self.dry_run.is_enabled();
        if !dry_run {
            if let Some(tracker) = &mut self.flash_progress {
                // Sin tamaño conocido el total real se fija al
                // final (ver abajo): mientras tanto la barra
                // de la partición no avanza, solo el total
                // general al terminarla.
                tracker.begin_partition(&entry.name, known_size.unwrap_or(0), compressed_len);
            }
            // Total de sesión ya anunciado
            // (flash_firmware_slots): no se re-anuncia por
            // partición. Sin total de sesión se anuncia el
            // tamaño conocido; sin tamaño conocido no se
            // anuncia nada (anunciar la capacidad mentiría
            // sobre lo que se va a escribir y el teléfono
            // podría rechazar el flasheo por no cuadrar).
            if self.announced_session_total.is_none() {
                if let Some(size) = known_size {
                    self.set_total_bytes_with_reopen_retry(size)?;
                }
            }
        }
        // El decoder lee del lector encadenado: la cabecera
        // ya consumida, seguida del resto del flujo tal cual.
        // No se re-lee nada: el tar o el fichero solo se
        // recorren una vez, hacia delante.
        let chained = Cursor::new(header).chain(reader);
        let mut decoder = lz4_flex::frame::FrameDecoder::new(chained);
        let mut slice_buf: Vec<u8> = Vec::with_capacity(ODIN_MAX_SLICE_SIZE);
        let mut scratch = [0u8; ODIN_LZ4_DECODE_CHUNK_SIZE];
        let mut decoded_total: u64 = 0;
        loop {
            // Llenar el slice en curso hasta 30 MiB o hasta
            // el fin del frame.
            let mut eof = false;
            while slice_buf.len() < ODIN_MAX_SLICE_SIZE {
                let want =
                    ODIN_LZ4_DECODE_CHUNK_SIZE.min(ODIN_MAX_SLICE_SIZE - slice_buf.len());
                let n = decoder.read(&mut scratch[..want]).map_err(|error| {
                    ChannelError::Protocol(format!("LZ4 frame decode failed: {error}"))
                })?;
                if n == 0 {
                    eof = true;
                    break;
                }
                decoded_total = add_decoded_len(decoded_total, n, max_bytes)?;
                slice_buf.extend_from_slice(&scratch[..n]);
            }
            if eof {
                if !slice_buf.is_empty() && !dry_run {
                    self.flash_slice(entry, &slice_buf, true)?;
                }
                break;
            }
            // Slice lleno (30 MiB): leer un bloque más para
            // saber si es el último antes de confirmarlo (el
            // commit del slice lleva el flag de último slice).
            let n = decoder.read(&mut scratch).map_err(|error| {
                ChannelError::Protocol(format!("LZ4 frame decode failed: {error}"))
            })?;
            if n == 0 {
                if !dry_run {
                    self.flash_slice(entry, &slice_buf, true)?;
                }
                break;
            }
            decoded_total = add_decoded_len(decoded_total, n, max_bytes)?;
            if !dry_run {
                self.flash_slice(entry, &slice_buf, false)?;
            }
            slice_buf.clear();
            slice_buf.extend_from_slice(&scratch[..n]);
        }
        if let Some(size) = header_size {
            if decoded_total != size {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 decompressed size mismatch: got {decoded_total} bytes, header says {size}"
                )));
            }
        }
        if let Some(expected) = expected_size {
            if decoded_total != expected {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 decompressed size mismatch: got {decoded_total} bytes, expected {expected}"
                )));
            }
        }
        check_flash_bounds(entry, decoded_total)?;
        if dry_run {
            self.dry_run.record(
                "odin flash (lz4)",
                format!(
                    "partition {} (id {}), {decoded_total} bytes decompressed from {compressed_len} bytes compressed",
                    entry.name, entry.partition_id
                ),
                decoded_total,
            );
            return Ok(());
        }
        if let Some(tracker) = &mut self.flash_progress {
            // Total real ya conocido: la barra de la partición
            // termina al 100% aunque al empezar no se supiera
            // el tamaño (frame sin content size).
            tracker.written_total = decoded_total;
            tracker.finish_partition();
        }
        Ok(())
    }

    /// True si este frame LZ4 puede mandarse comprimido con
    /// flash_lz4_compressed() en esta sesión: el equipo anuncia
    /// soporte LZ4 y el frame cumple el sobre del passthrough
    /// (content size presente, bloques de 1 MiB como máximo,
    /// independientes, sin checksum de bloque ni dict id).
    /// Un frame malformado devuelve false (el error detallado lo
    /// da flash_lz4(), que sí lo parsea de verdad).
    pub fn accepts_lz4_passthrough(&self, compressed: &[u8]) -> bool {
        if !self.lz4_supported {
            return false;
        }
        match lz4_frame_info(compressed) {
            Ok(info) => {
                info.content_size.is_some()
                    && info.block_max_size == LZ4_PASSTHROUGH_BLOCK_MAX_SIZE
                    && info.block_independent
                    && !info.block_checksum
                    && !info.has_dict_id
            }
            Err(_) => false,
        }
    }

    /// Flashea una partición desde un fichero .lz4 SIN descomprimir
    /// en el host: los bloques LZ4 se mandan tal cual y LOKE los
    /// descomprime en el equipo (0x66/0x05, 0x66/0x06, 0x66/0x07;
    /// ver el comentario del bloque LZ4). Solo si el equipo lo
    /// anuncia (lz4_supported) y el frame cumple el sobre del
    /// passthrough; si no, error claro y el que llama usa
    /// flash_lz4() (descompresión en el host), que siempre funciona.
    ///
    /// En dry-run valida todo (sobre, bloques, EndMark, encaje en
    /// la partición) y anota el plan, sin tráfico USB. La imagen
    /// descomprimida NUNCA vive en RAM en este camino: solo los
    /// slices comprimidos, que son vistas del fichero de entrada.
    pub fn flash_lz4_compressed(
        &mut self,
        entry: &PitEntry,
        compressed: &[u8],
    ) -> Result<(), ChannelError> {
        if !self.lz4_supported {
            return Err(ChannelError::Protocol(
                "device does not report LZ4 passthrough support (session flag 0x8000 clear); use flash_lz4() to decompress on the host"
                    .to_string(),
            ));
        }
        let info = lz4_frame_info(compressed)?;
        // Sobre del passthrough, verificado en samloader-rs
        // (firmware/lz4.rs exige content size, bloques
        // independientes, sin checksum de bloque ni dict id; el
        // tamaño de bloque de 1 MiB lo exige accepts_lz4_blocks).
        let content_size = match info.content_size {
            Some(size) => size,
            None => {
                return Err(ChannelError::Protocol(
                    "LZ4 frame without content size cannot be streamed compressed; use flash_lz4()"
                        .to_string(),
                ));
            }
        };
        if info.block_max_size != LZ4_PASSTHROUGH_BLOCK_MAX_SIZE {
            return Err(ChannelError::Protocol(format!(
                "LZ4 block max size {} bytes is not the 1 MiB LOKE accepts for passthrough; use flash_lz4()",
                info.block_max_size
            )));
        }
        if !info.block_independent {
            return Err(ChannelError::Protocol(
                "LZ4 frame with dependent blocks cannot be streamed compressed; use flash_lz4()"
                    .to_string(),
            ));
        }
        if info.block_checksum {
            return Err(ChannelError::Protocol(
                "LZ4 frame with block checksums cannot be streamed compressed; use flash_lz4()"
                    .to_string(),
            ));
        }
        if info.has_dict_id {
            return Err(ChannelError::Protocol(
                "LZ4 frame with dict id cannot be streamed compressed; use flash_lz4()".to_string(),
            ));
        }
        check_flash_bounds(entry, content_size)?;
        let slices = lz4_compressed_slices(compressed, &info)?;
        // Verificación: la suma de los slices debe ser el contenido
        // anunciado (defensa contra un error de contabilidad).
        let total: u64 = slices
            .iter()
            .map(|slice| slice.decompressed_size as u64)
            .sum();
        if total != content_size {
            return Err(ChannelError::Protocol(format!(
                "LZ4 slice accounting mismatch: slices sum to {total} bytes, header says {content_size}"
            )));
        }
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin flash (lz4 passthrough)",
                format!(
                    "partition {} (id {}), {} bytes decompressed from {} bytes compressed in {} slices",
                    entry.name,
                    entry.partition_id,
                    content_size,
                    compressed.len(),
                    slices.len()
                ),
                content_size,
            );
            return Ok(());
        }
        // Total DESCOMPRIMIDO, como en el camino crudo (samloader
        // anuncia image.uncompressed_size() también en passthrough).
        // El progreso, en cambio, muestra el tamaño comprimido
        // (el del plan): lo que se manda por el cable es el
        // .lz4, trozo a trozo. Con total de sesión ya anunciado
        // no se re-anuncia por partición (ver flash()).
        if let Some(tracker) = &mut self.flash_progress {
            tracker.begin_partition(
                &entry.name,
                compressed.len() as u64,
                compressed.len() as u64,
            );
        }
        if self.announced_session_total.is_none() {
            self.set_total_bytes_with_reopen_retry(content_size)?;
        }
        for (index, slice) in slices.iter().enumerate() {
            let is_last = index + 1 == slices.len();
            self.flash_lz4_slice(entry, slice, is_last)?;
        }
        if let Some(tracker) = &mut self.flash_progress {
            tracker.finish_partition();
        }
        Ok(())
    }

    /// Como flash_lz4_compressed(), pero desde un lector: los
    /// bloques LZ4 se leen del flujo de uno en uno y se agrupan
    /// en slices comprimidos de como mucho 30 MiB
    /// descomprimidos, que se mandan tal cual y LOKE los
    /// descomprime en el equipo. El lector solo se lee hacia
    /// delante, en orden, y `compressed_len` es su longitud
    /// exacta. En RAM vive solo el slice comprimido en curso
    /// (como mucho ~30 MiB) más un bloque (1 MiB), nunca el
    /// frame entero. La contabilidad (bloques por slice,
    /// EndMark, checksum de contenido, bytes sobrantes) es la
    /// misma que lz4_compressed_slices(), pero sobre el flujo
    /// en vez de sobre un &[u8] entero.
    ///
    /// En dry-run se recorren los bloques igual (solo CPU,
    /// sin tráfico USB) para validar el sobre, los bloques,
    /// el EndMark y el encaje en la partición, y se anota el
    /// plan sin tocar el equipo.
    pub fn flash_lz4_compressed_from_reader<R: Read + ?Sized>(
        &mut self,
        entry: &PitEntry,
        reader: &mut R,
        compressed_len: u64,
    ) -> Result<(), ChannelError> {
        if !self.lz4_supported {
            return Err(ChannelError::Protocol(
                "device does not report LZ4 passthrough support (session flag 0x8000 clear); use flash_lz4() to decompress on the host"
                    .to_string(),
            ));
        }
        let header = read_lz4_header(reader)?;
        let info = lz4_frame_info(&header)?;
        // Sobre del passthrough, verificado en samloader-rs
        // (firmware/lz4.rs exige content size, bloques
        // independientes, sin checksum de bloque ni dict id; el
        // tamaño de bloque de 1 MiB lo exige accepts_lz4_blocks).
        let content_size = match info.content_size {
            Some(size) => size,
            None => {
                return Err(ChannelError::Protocol(
                    "LZ4 frame without content size cannot be streamed compressed; use flash_lz4()"
                        .to_string(),
                ));
            }
        };
        if info.block_max_size != LZ4_PASSTHROUGH_BLOCK_MAX_SIZE {
            return Err(ChannelError::Protocol(format!(
                "LZ4 block max size {} bytes is not the 1 MiB LOKE accepts for passthrough; use flash_lz4()",
                info.block_max_size
            )));
        }
        if !info.block_independent {
            return Err(ChannelError::Protocol(
                "LZ4 frame with dependent blocks cannot be streamed compressed; use flash_lz4()"
                    .to_string(),
            ));
        }
        if info.block_checksum {
            return Err(ChannelError::Protocol(
                "LZ4 frame with block checksums cannot be streamed compressed; use flash_lz4()"
                    .to_string(),
            ));
        }
        if info.has_dict_id {
            return Err(ChannelError::Protocol(
                "LZ4 frame with dict id cannot be streamed compressed; use flash_lz4()".to_string(),
            ));
        }
        check_flash_bounds(entry, content_size)?;
        let dry_run = self.dry_run.is_enabled();
        if !dry_run {
            if let Some(tracker) = &mut self.flash_progress {
                tracker.begin_partition(
                    &entry.name,
                    compressed_len,
                    compressed_len,
                );
            }
            if self.announced_session_total.is_none() {
                self.set_total_bytes_with_reopen_retry(content_size)?;
            }
        }
        // El flujo, con la cabecera ya leída reinyectada
        // delante: bloques, EndMark y (si lo hay) checksum.
        // `consumed` cuenta los bytes lógicos del frame
        // (cabecera real + prefijos + bloques + EndMark +
        // checksum) y al final debe ser compressed_len exacto:
        // cualquier resto es basura o un frame concatenado.
        let chained = Cursor::new(header).chain(reader);
        let mut stream = chained;
        let mut consumed: u64 = info.header_len as u64;
        let block_max_size = info.block_max_size as usize;
        // Al menos un bloque por slice, aunque block_max_size
        // sea mayor que el límite (aquí siempre es 1 MiB, así
        // que son 30).
        let max_blocks = (ODIN_MAX_SLICE_SIZE / block_max_size).max(1);
        let mut remaining = content_size;
        let mut slices: usize = 0;
        // Búfer del slice comprimido en curso y búfer
        // reutilizable de un bloque (1 MiB como mucho).
        let mut slice_buf: Vec<u8> = Vec::new();
        let mut block_buf: Vec<u8> = Vec::new();
        while remaining > 0 {
            let mut blocks = 0usize;
            while blocks < max_blocks {
                let mut prefix = [0u8; 4];
                stream.read_exact(&mut prefix).map_err(|error| {
                    ChannelError::Protocol(format!(
                        "LZ4 frame truncated: missing block size: {error}"
                    ))
                })?;
                consumed += 4;
                let size = u32::from_le_bytes(prefix);
                if size == 0 {
                    return Err(ChannelError::Protocol(format!(
                        "LZ4 frame ends early: EndMark with {remaining} decompressed bytes left"
                    )));
                }
                let block_len = (size & 0x7FFF_FFFF) as usize;
                if block_len == 0 {
                    return Err(ChannelError::Protocol(
                        "LZ4 frame has an empty block".to_string(),
                    ));
                }
                if block_len > block_max_size {
                    return Err(ChannelError::Protocol(format!(
                        "LZ4 block size {block_len} exceeds max block size {block_max_size}"
                    )));
                }
                block_buf.resize(block_len, 0);
                stream.read_exact(&mut block_buf).map_err(|error| {
                    ChannelError::Protocol(format!(
                        "LZ4 frame truncated: block data missing: {error}"
                    ))
                })?;
                consumed += block_len as u64;
                slice_buf.extend_from_slice(&block_buf);
                blocks += 1;
                // Los bloques recogidos ya cubren lo que queda
                // de contenido: el resto del frame es el
                // EndMark (y quizá el checksum), no más bloques
                // de este slice (mismo corte que
                // lz4_compressed_slices).
                if blocks as u64 * info.block_max_size >= remaining {
                    break;
                }
            }
            // Tamaño descomprimido del slice (ver
            // lz4_compressed_slices: bloques llenos salvo el
            // último).
            let decompressed = remaining.min(blocks as u64 * info.block_max_size) as usize;
            remaining -= decompressed as u64;
            slices += 1;
            if !dry_run {
                let slice = Lz4CompressedSlice {
                    data: &slice_buf,
                    decompressed_size: decompressed,
                };
                self.flash_lz4_slice(entry, &slice, remaining == 0)?;
            }
            slice_buf.clear();
        }
        // EndMark: 4 bytes a cero tras el último bloque.
        let mut endmark = [0u8; 4];
        stream.read_exact(&mut endmark).map_err(|error| {
            ChannelError::Protocol(format!(
                "LZ4 frame truncated: missing EndMark: {error}"
            ))
        })?;
        consumed += 4;
        if u32::from_le_bytes(endmark) != 0 {
            return Err(ChannelError::Protocol(
                "LZ4 frame has extra blocks after its content size is consumed".to_string(),
            ));
        }
        // Cola: solo el checksum de contenido (4 bytes) si el
        // frame lo trae; cualquier otro resto es basura o un
        // frame concatenado, que aquí se rechaza (no se ignora
        // en silencio).
        if info.content_checksum {
            let mut checksum = [0u8; 4];
            stream.read_exact(&mut checksum).map_err(|error| {
                ChannelError::Protocol(format!(
                    "LZ4 frame truncated: missing content checksum: {error}"
                ))
            })?;
            consumed += 4;
        }
        if consumed != compressed_len {
            return Err(ChannelError::Protocol(format!(
                "trailing bytes after LZ4 frame: {} bytes",
                compressed_len.saturating_sub(consumed)
            )));
        }
        if dry_run {
            self.dry_run.record(
                "odin flash (lz4 passthrough)",
                format!(
                    "partition {} (id {}), {content_size} bytes decompressed from {compressed_len} bytes compressed in {slices} slices",
                    entry.name, entry.partition_id
                ),
                content_size,
            );
            return Ok(());
        }
        if let Some(tracker) = &mut self.flash_progress {
            tracker.finish_partition();
        }
        Ok(())
    }

    /// Flashea un slice de como máximo 30 MiB de una partición.
    fn flash_slice(
        &mut self,
        entry: &PitEntry,
        slice: &[u8],
        is_last: bool,
    ) -> Result<(), ChannelError> {
        // Iniciar la transferencia del fichero (0x66/0x00).
        self.request_ok(ODIN_CMD_TRANSMIT, 0x00, &[], ODIN_COMMAND_TIMEOUT)?;
        // Anunciar el slice: tamaño redondeado a 128 KiB (0x66/0x02).
        let announced = (slice.len() as u32).div_ceil(0x20000) * 0x20000;
        self.request_ok(ODIN_CMD_TRANSMIT, 0x02, &[announced], ODIN_COMMAND_TIMEOUT)?;
        self.send_slice_chunks(slice)?;

        // Confirmar el slice (0x66/0x03) con el tamaño REAL del slice
        // (no el anunciado) y la entrada del PIT. Puede tardar lo que
        // tarde el bootloader en escribir, así que usa slice_timeout.
        let commit = self.slice_commit_data(entry, slice.len() as u32, is_last);
        self.request_ok(ODIN_CMD_TRANSMIT, 0x03, &commit, self.slice_timeout)
    }

    /// Flashea un slice LZ4 comprimido (ver flash_lz4_compressed):
    /// inicio 0x66/0x05, anuncio 0x66/0x06 con el tamaño comprimido
    /// EXACTO y el descomprimido, trozos con ACK como en el camino
    /// crudo, y confirmación 0x66/0x07 con el tamaño DESCOMPRIMIDO.
    fn flash_lz4_slice(
        &mut self,
        entry: &PitEntry,
        slice: &Lz4CompressedSlice<'_>,
        is_last: bool,
    ) -> Result<(), ChannelError> {
        // Iniciar la transferencia LZ4 (0x66/0x05).
        self.request_ok(
            ODIN_CMD_TRANSMIT,
            ODIN_TRANSMIT_LZ4_FLASH,
            &[],
            ODIN_COMMAND_TIMEOUT,
        )?;
        // Anunciar el slice (0x66/0x06): tamaño comprimido exacto
        // (SIN redondeo a 128 KiB) y tamaño descomprimido. El slice
        // comprimido mide como mucho ~30 MiB, así que cabe en u32.
        self.request_ok(
            ODIN_CMD_TRANSMIT,
            ODIN_TRANSMIT_LZ4_SLICE,
            &[slice.data.len() as u32, slice.decompressed_size as u32],
            ODIN_COMMAND_TIMEOUT,
        )?;
        self.send_slice_chunks(slice.data)?;

        // Confirmar el slice (0x66/0x07) con el tamaño
        // DESCOMPRIMIDO y la entrada del PIT. Puede tardar lo que
        // tarde el bootloader en descomprimir y escribir, así que
        // usa slice_timeout.
        let commit = self.slice_commit_data(entry, slice.decompressed_size as u32, is_last);
        self.request_ok(
            ODIN_CMD_TRANSMIT,
            ODIN_TRANSMIT_LZ4_END,
            &commit,
            self.slice_timeout,
        )
    }

    /// Manda `data` en trozos de packet_size, cada uno con su ACK
    /// (tipo 0x00, valor = índice). El último trozo se rellena con
    /// ceros hasta packet_size. Igual para slices crudos y LZ4.
    fn send_slice_chunks(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        for (index, chunk) in data.chunks(self.packet_size).enumerate() {
            // Stop del usuario: se comprueba por trozo (1 MiB
            // como mucho), no solo entre particiones: un super
            // de 2,5 GB son miles de trozos y el Stop no puede
            // esperar a que termine la partición (log
            // 2026-11-23 13:15 UTC: 10 Stop sin efecto durante
            // el super, y el cierre con error 31 en vez de una
            // parada limpia).
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            let mut padded = chunk.to_vec();
            padded.resize(self.packet_size, 0);
            self.transport.write(&padded, ODIN_COMMAND_TIMEOUT)?;
            let response = self.read_response(self.slice_timeout)?;
            if response.is_fail() || response.signed_value() < 0 {
                return Err(ChannelError::Protocol(format!(
                    "chunk {index} rejected by LOKE: {} ({})",
                    response.signed_value(),
                    odin_loke_error_name(response.signed_value())
                )));
            }
            if response.response_type != ODIN_STREAMING_CHUNK_ACK {
                return Err(ChannelError::Protocol(format!(
                    "chunk {index} response type mismatch: expected 0x00, got 0x{:x}",
                    response.response_type
                )));
            }
            if response.value as usize != index {
                return Err(ChannelError::Protocol(format!(
                    "chunk index mismatch: expected {index}, got {}",
                    response.value
                )));
            }
            // El trozo quedó confirmado por el equipo: suma al
            // progreso (solo se cuentan los bytes reales, sin
            // el relleno a packet_size).
            if let Some(tracker) = &mut self.flash_progress {
                tracker.add_written(chunk.len() as u64);
            }
        }
        Ok(())
    }

    /// Datos intData del commit de slice (0x66/0x03), según samloader:
    /// Unified si protocolo >= 3 o la partición es AP, LegacyModem si
    /// protocolo < 3 y la partición es CP. El documento de odin4
    /// describe además flags EFS/bootloader que samloader no tiene:
    /// no se mandan.
    fn slice_commit_data(&self, entry: &PitEntry, slice_size: u32, is_last: bool) -> Vec<u32> {
        let last = u32::from(is_last);
        if self.protocol_version >= 3 || entry.is_ap() {
            vec![
                0,
                slice_size,
                entry.binary_type,
                entry.device_type,
                entry.partition_id,
                last,
            ]
        } else {
            vec![
                1,
                slice_size,
                entry.binary_type,
                entry.device_type,
                last,
                0,
                entry.partition_id,
            ]
        }
    }

    /// Termina la sesión (0x67/0x00). No reinicia el equipo.
    pub fn end_session(&mut self) -> Result<(), ChannelError> {
        self.request_ok(ODIN_CMD_CLOSE, 0x00, &[], ODIN_COMMAND_TIMEOUT)
    }

    /// Reinicia el equipo con normalidad (0x67/0x01). No termina la
    /// sesión antes: usa finish() para eso. El equipo se va al
    /// reiniciar, así que la respuesta se lee best-effort y se ignora.
    pub fn reboot_device(&mut self) -> Result<(), ChannelError> {
        self.send_command(ODIN_CMD_CLOSE, 0x01, &[], Duration::from_millis(500))?;
        let _ = self.transport.read_packet(ODIN_EMPTY_PACKET_TIMEOUT);
        Ok(())
    }

    /// Reinicia el equipo de vuelta a Download Mode (0x67/0x02).
    /// Igual que reboot_device(): la respuesta se ignora.
    pub fn reboot_to_download(&mut self) -> Result<(), ChannelError> {
        self.send_command(ODIN_CMD_CLOSE, 0x02, &[], Duration::from_millis(500))?;
        let _ = self.transport.read_packet(ODIN_EMPTY_PACKET_TIMEOUT);
        Ok(())
    }

    /// Termina la sesión y reinicia si se pide. Como Heimdall, la
    /// sesión se termina siempre antes de reiniciar.
    /// OJO: el dry-run NO cubre el cierre ni el reinicio — finish()
    /// con reboot=true reinicia el equipo de verdad aunque el
    /// flasheo previo fuera en dry-run. Tras un dry-run, no se
    /// debe pedir reinicio: basta con end_session() (o nada).
    /// Si el cierre falla, NO se envía el reinicio: el error del
    /// cierre se devuelve tal cual. El éxito de finish(true)
    /// significa solo que la orden de reinicio se envió, nunca
    /// que el teléfono reinició (reboot_device() ignora la
    /// respuesta, best-effort: el equipo se va al reiniciar).
    pub fn finish(&mut self, reboot: bool) -> Result<(), ChannelError> {
        self.end_session()?;
        if reboot {
            self.reboot_device()?;
        }
        Ok(())
    }

    /// Termina la sesión y devuelve el equipo a Download Mode.
    pub fn finish_to_download(&mut self) -> Result<(), ChannelError> {
        let ended = self.end_session();
        self.reboot_to_download()?;
        ended
    }

    /// Manda una caja de comando de 1024 bytes (id, subcomando,
    /// intData). Si zlp_after_commands está activo y 1024 es múltiplo
    /// del paquete, manda un paquete vacío detrás (best-effort).
    fn send_command(
        &mut self,
        id: u32,
        sub: u32,
        int_data: &[u32],
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        let request = build_request_box(id, sub, int_data);
        self.transport.write(&request, timeout)?;
        if self.transport.zlp_after_commands()
            && ODIN_REQUEST_SIZE % self.transport.max_packet_size() == 0
        {
            let _ = self.transport.write_empty(ODIN_EMPTY_PACKET_TIMEOUT);
        }
        Ok(())
    }

    /// Lee una respuesta de 8 bytes. Los paquetes vacíos previos se
    /// saltan en read_exact (algunos equipos mandan un ZLP antes).
    fn read_response(&mut self, timeout: Duration) -> Result<OdinResponse, ChannelError> {
        let buffer = self.transport.read_exact(ODIN_RESPONSE_SIZE, timeout)?;
        OdinResponse::parse(&buffer)
    }

    /// Manda un comando y espera su respuesta. Comprueba: que no sea
    /// fallo (id 0xFFFFFFFF o ack INT32_MIN), que el tipo sea el del
    /// comando y que el valor no sea negativo. Devuelve el valor.
    fn request_and_response(
        &mut self,
        id: u32,
        sub: u32,
        int_data: &[u32],
        timeout: Duration,
    ) -> Result<u32, ChannelError> {
        self.send_command(id, sub, int_data, timeout)?;
        let response = self.read_response(timeout)?;
        if response.is_fail() || response.signed_value() == i32::MIN {
            return Err(ChannelError::Protocol(format!(
                "LOKE error on command 0x{id:02x}/0x{sub:02x}: {} ({})",
                response.signed_value(),
                odin_loke_error_name(response.signed_value())
            )));
        }
        if response.response_type != id {
            return Err(ChannelError::Protocol(format!(
                "Odin response type mismatch: expected 0x{id:02x}, got 0x{:x}",
                response.response_type
            )));
        }
        if response.signed_value() < 0 {
            return Err(ChannelError::Protocol(format!(
                "LOKE error on command 0x{id:02x}/0x{sub:02x}: {} ({})",
                response.signed_value(),
                odin_loke_error_name(response.signed_value())
            )));
        }
        Ok(response.value)
    }

    /// Como request_and_response, pero el valor debe ser 0.
    fn request_ok(
        &mut self,
        id: u32,
        sub: u32,
        int_data: &[u32],
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        let value = self.request_and_response(id, sub, int_data, timeout)?;
        if value != 0 {
            return Err(ChannelError::Protocol(format!(
                "Odin command 0x{id:02x}/0x{sub:02x} returned {value} (expected 0)"
            )));
        }
        Ok(())
    }
}

/// Construye una caja de comando Odin de 1024 bytes (id @0,
/// subcomando @4, intData @8, resto ceros). Función pura para
/// poder probar la construcción del paquete sin USB; la usa
/// send_command().
fn build_request_box(id: u32, sub: u32, int_data: &[u32]) -> [u8; ODIN_REQUEST_SIZE] {
    let mut request = [0u8; ODIN_REQUEST_SIZE];
    request[0..4].copy_from_slice(&id.to_le_bytes());
    request[4..8].copy_from_slice(&sub.to_le_bytes());
    for (i, value) in int_data.iter().take(9).enumerate() {
        request[8 + i * 4..12 + i * 4].copy_from_slice(&value.to_le_bytes());
    }
    request
}

/// Transporte falso y constructor de sesiones falsas, SOLO
/// para tests (este módulo y los paneles de la GUI, que no
/// pueden fabricar un UsbDevice para probar el job entero).
/// No se compila en release.
#[cfg(test)]
pub(crate) mod fake_transport {
    use std::time::Duration;

    use super::{ChannelError, OdinSession, OdinTransport};

/// Registro de puertos "abiertos" compartido entre
/// transportes falsos: modela la exclusividad del COM en
/// Windows (CreateFile con share mode 0). Abrir un nombre que
/// ya está abierto falla con acceso denegado, como en el
/// equipo real. Es lo que la reapertura anterior no modelaba:
/// abría el COM nuevo con el viejo en mano y fallaba siempre
/// por nuestro propio handle (log 2026-11-20 13:06 UTC).
#[derive(Clone, Debug, Default)]
pub(crate) struct ExclusivePortRegistry {
    open: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

impl ExclusivePortRegistry {
    /// Marca `name` como abierto si estaba libre y devuelve su
    /// guarda; si ya estaba abierto, acceso denegado (el COM
    /// ocupado, como en Windows).
    pub(crate) fn acquire(&self, name: &str) -> Result<ExclusivePortGuard, ChannelError> {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if open.contains(name) {
            return Err(ChannelError::Usb(
                "Access is denied. (os error 5)".to_string(),
            ));
        }
        open.insert(name.to_string());
        Ok(ExclusivePortGuard {
            name: name.to_string(),
            registry: self.clone(),
        })
    }
}

/// Guarda de un puerto "abierto": al soltarse libera el nombre
/// en el registro, como cerrar el handle del COM.
#[derive(Debug)]
pub(crate) struct ExclusivePortGuard {
    name: String,
    registry: ExclusivePortRegistry,
}

impl Drop for ExclusivePortGuard {
    fn drop(&mut self) {
        self.registry
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.name);
    }
}

/// Transporte falso con respuestas enlatadas: lo escrito se
/// guarda en un búfer compartido y las lecturas devuelven
/// las respuestas en orden.
pub(crate) struct FakeOdinTransport {
    written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    packet_replies: std::collections::VecDeque<Vec<u8>>,
    exact_replies: std::collections::VecDeque<Vec<u8>>,
    zlp_after_commands: bool,
    /// Se pone a true al soltar el transporte: los tests
    /// del slot comprueban que la sesión vieja se cierra
    /// (se suelta el puerto) al reemplazarla o descartarla.
    dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Controles de reapertura para los tests del lote de
    /// reapertura del puerto (log 2026-11-20 12:19 UTC):
    /// cuántas veces se reabrió, si la reapertura debe
    /// fallar, cuántas escrituras iniciales deben fallar con
    /// acceso denegado y qué escritura exacta (por índice)
    /// debe fallar. Los tests los mueven con controls().
    reopen_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fail_reopen: std::sync::Arc<std::sync::atomic::AtomicBool>,
    fail_writes: std::sync::Arc<std::sync::Mutex<usize>>,
    fail_write_index: std::sync::Arc<std::sync::Mutex<Option<usize>>>,
    write_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Puerto serie exclusivo que este fake mantiene abierto
    /// (None = sin modelo de exclusividad, comportamiento de
    /// antes). Con Some, reopen() suelta el handle viejo
    /// ANTES de adquirir el nuevo, igual que
    /// SerialTransport::reopen().
    port_name: Option<String>,
    port_registry: ExclusivePortRegistry,
    port_handle: Option<ExclusivePortGuard>,
}

/// Controles del transporte falso: se clonan antes de mover
/// el fake a la sesión y se conservan en el test para
/// programar fallos y leer el contador de reaperturas.
#[derive(Clone)]
pub(crate) struct FakeTransportControls {
    reopen_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fail_reopen: std::sync::Arc<std::sync::atomic::AtomicBool>,
    fail_writes: std::sync::Arc<std::sync::Mutex<usize>>,
    fail_write_index: std::sync::Arc<std::sync::Mutex<Option<usize>>>,
}

impl FakeTransportControls {
    /// Cuántas veces se llamó a reopen() desde que se creó el fake.
    pub(crate) fn reopen_count(&self) -> usize {
        self.reopen_count
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Si true, reopen() falla con acceso denegado (como un
    /// COM ocupado por SamFw/Odin).
    pub(crate) fn set_fail_reopen(&self, fail: bool) {
        self.fail_reopen
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    /// Las próximas `count` escrituras fallan con acceso
    /// denegado, después de quedar registradas en `written`
    /// (como un write_all real que falla).
    pub(crate) fn set_fail_writes(&self, count: usize) {
        *self.fail_writes.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = count;
    }

    /// Falla solo la escritura con este índice (0 = primera
    /// tras el inicio de sesión); None lo desactiva.
    pub(crate) fn set_fail_write_index(&self, index: Option<usize>) {
        *self
            .fail_write_index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = index;
    }
}

impl Drop for FakeOdinTransport {
    fn drop(&mut self) {
        self.dropped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl FakeOdinTransport {
    pub(crate) fn new(packet_replies: Vec<Vec<u8>>, exact_replies: Vec<Vec<u8>>) -> Self {
        Self {
            written: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            packet_replies: packet_replies.into(),
            exact_replies: exact_replies.into(),
            zlp_after_commands: false,
            dropped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            reopen_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            fail_reopen: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            fail_writes: std::sync::Arc::new(std::sync::Mutex::new(0)),
            fail_write_index: std::sync::Arc::new(std::sync::Mutex::new(None)),
            write_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            port_name: None,
            port_registry: ExclusivePortRegistry::default(),
            port_handle: None,
        }
    }

    /// Fake con un puerto serie exclusivo (COM): adquiere el
    /// nombre en el registro al construirse, como Self::open()
    /// del puerto real. El reopen() del fake suelta el handle
    /// viejo ANTES de adquirir el nuevo, igual que
    /// SerialTransport::reopen().
    pub(crate) fn with_exclusive_port(
        packet_replies: Vec<Vec<u8>>,
        exact_replies: Vec<Vec<u8>>,
        port_name: &str,
        registry: ExclusivePortRegistry,
    ) -> Self {
        let handle = registry
            .acquire(port_name)
            .expect("test setup: exclusive port already held");
        let mut fake = Self::new(packet_replies, exact_replies);
        fake.port_name = Some(port_name.to_string());
        fake.port_registry = registry;
        fake.port_handle = Some(handle);
        fake
    }

    pub(crate) fn written_handle(&self) -> std::sync::Arc<std::sync::Mutex<Vec<u8>>> {
        std::sync::Arc::clone(&self.written)
    }

    pub(crate) fn dropped_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.dropped)
    }

    /// Controles de reapertura/fallos para los tests: se
    /// clonan antes de mover el fake a la sesión.
    pub(crate) fn controls(&self) -> FakeTransportControls {
        FakeTransportControls {
            reopen_count: std::sync::Arc::clone(&self.reopen_count),
            fail_reopen: std::sync::Arc::clone(&self.fail_reopen),
            fail_writes: std::sync::Arc::clone(&self.fail_writes),
            fail_write_index: std::sync::Arc::clone(&self.fail_write_index),
        }
    }
}

impl OdinTransport for FakeOdinTransport {
    fn write(&mut self, data: &[u8], _timeout: Duration) -> Result<(), ChannelError> {
        let index = self
            .write_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // La escritura queda registrada ANTES de fallar, como
        // en un write_all real que falla: el búfer muestra
        // la caja que se intentó mandar.
        self.written.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).extend_from_slice(data);
        let mut fail_writes = self
            .fail_writes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *fail_writes > 0 {
            *fail_writes -= 1;
            return Err(ChannelError::Usb(
                "Access is denied. (os error 5)".to_string(),
            ));
        }
        if *self
            .fail_write_index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            == Some(index)
        {
            return Err(ChannelError::Usb(
                "Access is denied. (os error 5)".to_string(),
            ));
        }
        Ok(())
    }

    fn write_empty(&mut self, _timeout: Duration) -> Result<(), ChannelError> {
        Ok(())
    }

    fn read_packet(&mut self, _timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        Ok(self.packet_replies.pop_front().unwrap_or_default())
    }

    fn read_exact(
        &mut self,
        needed: usize,
        _timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        match self.exact_replies.pop_front() {
            Some(reply) if reply.len() == needed => Ok(reply),
            Some(reply) => Err(ChannelError::Protocol(format!(
                "fake transport: canned reply has {} bytes, need {needed}",
                reply.len()
            ))),
            None => Err(ChannelError::Protocol(
                "fake transport: no canned reply left".to_string(),
            )),
        }
    }

    fn zlp_after_commands(&self) -> bool {
        self.zlp_after_commands
    }

    fn set_zlp_after_commands(&mut self, enabled: bool) {
        self.zlp_after_commands = enabled;
    }

    fn reopen(&mut self) -> Result<bool, ChannelError> {
        self.reopen_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // ORDEN (log 2026-11-20 13:06 UTC): soltar el handle
        // viejo ANTES de cualquier intento de reapertura, igual
        // que SerialTransport::reopen(). Si la reapertura falla,
        // la sesión queda SIN puerto (handle soltado, como en
        // el transporte real); el que llama lo dice claro.
        self.port_handle = None;
        if self
            .fail_reopen
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            // El error crudo del transporte (como el io error
            // de serialport al abrir un COM ocupado); es
            // reopen_transport() quien lo envuelve en el aviso
            // claro de puerto ocupado.
            return Err(ChannelError::Usb(
                "Access is denied. (os error 5)".to_string(),
            ));
        }
        // Sin puerto exclusivo no hay nada que reabrir: el
        // fake modela un bulk USB y el no-op del trait
        // devuelve false. Antes devolvía true siempre y el
        // outcome del overwrite afirmaba una reapertura que
        // nunca ocurrió (LSP, informe SOLID L1).
        let Some(name) = self.port_name.clone() else {
            return Ok(false);
        };
        self.port_handle = Some(self.port_registry.acquire(&name)?);
        Ok(true)
    }

    fn max_packet_size(&self) -> usize {
        512
    }

    fn description(&self) -> String {
        "fake".to_string()
    }
}

    /// Sesión Odin sobre un transporte falso con respuestas
    /// enlatadas (handshake real: LOKE + inicio de sesión).
    /// Devuelve la sesión, el búfer de lo escrito y el flag
    /// que se pone a true al soltar el transporte.
    pub(crate) fn session_with_replies(
        packet_replies: Vec<Vec<u8>>,
        exact_replies: Vec<Vec<u8>>,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        // El probe DVIF consume la primera packet_reply: anteponer
        // una respuesta vacía modela un teléfono que no contesta
        // DVIF, así los tests que pasan [LOKE] siguen funcionando
        // sin tocar cada uno.
        let mut packet_replies = packet_replies;
        packet_replies.insert(0, Vec::new());
        let fake = FakeOdinTransport::new(packet_replies, exact_replies);
        let written = fake.written_handle();
        let dropped = fake.dropped_flag();
        let session = OdinSession::begin_with_transport(Box::new(fake))
            .expect("fake session handshake must succeed");
        (session, written, dropped)
    }

    /// Como session_with_replies, pero devuelve además los
    /// controles del transporte falso (contador de
    /// reaperturas y fallos programables) para los tests del
    /// lote de reapertura del puerto.
    pub(crate) fn session_with_controls(
        packet_replies: Vec<Vec<u8>>,
        exact_replies: Vec<Vec<u8>>,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        FakeTransportControls,
    ) {
        // Como session_with_replies: la primera packet_reply la
        // consume el probe DVIF (vacía = teléfono que no contesta).
        let mut packet_replies = packet_replies;
        packet_replies.insert(0, Vec::new());
        let fake = FakeOdinTransport::new(packet_replies, exact_replies);
        let written = fake.written_handle();
        let dropped = fake.dropped_flag();
        let controls = fake.controls();
        let session = OdinSession::begin_with_transport(Box::new(fake))
            .expect("fake session handshake must succeed");
        (session, written, dropped, controls)
    }

    /// Como session_with_controls, pero sobre un fake con puerto
    /// serie exclusivo (COM): la sesión nace con el handle
    /// adquirido en el registro. Devuelve la sesión, el búfer
    /// de lo escrito, los controles y el registro (para que el
    /// test pueda intentar abrir el mismo puerto por otro lado).
    pub(crate) fn session_with_exclusive_port(
        packet_replies: Vec<Vec<u8>>,
        exact_replies: Vec<Vec<u8>>,
        port_name: &str,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        FakeTransportControls,
        ExclusivePortRegistry,
    ) {
        let registry = ExclusivePortRegistry::default();
        // Como session_with_replies: la primera packet_reply la
        // consume el probe DVIF (vacía = teléfono que no contesta).
        let mut packet_replies = packet_replies;
        packet_replies.insert(0, Vec::new());
        let fake = FakeOdinTransport::with_exclusive_port(
            packet_replies,
            exact_replies,
            port_name,
            registry.clone(),
        );
        let written = fake.written_handle();
        let controls = fake.controls();
        let session = OdinSession::begin_with_transport(Box::new(fake))
            .expect("fake session handshake must succeed");
        (session, written, controls, registry)
    }
}
