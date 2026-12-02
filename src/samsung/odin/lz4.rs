// LZ4 (.img.lz4 de firmware Samsung): frames LZ4 (magic
// 0x184D2204), parseo de cabecera, descompresión en el host con
// lz4_flex y división en slices de bloques enteros para el
// passthrough (flash_lz4_compressed).
// (Extraído de samsung/odin.rs; los nombres públicos se re-exportan
// desde samsung::odin para no tocar los call-sites.)

use std::io::Read;

use twox_hash::XxHash32;

use super::ODIN_MAX_SLICE_SIZE;
use crate::core::bulk_channel::ChannelError;

// =====================================================================
// LZ4 (.img.lz4 de firmware Samsung)
// =====================================================================
//
// Los .lz4 del firmware Samsung son FRAMES LZ4 (no bloques puros):
// samloader-rs (odin/src/firmware.rs, Lz4FrameHeader::parse) los
// trata como frames — magic 0x184D2204, cabecera con content_size
// opcional — y los descomprime con lz4_flex::frame::FrameDecoder;
// la herramienta `lz4` (`lz4 -d boot.img.lz4 boot.img`) hace lo
// mismo. Un bloque LZ4 puro no tiene magic ni cabecera: si el
// fichero no empieza por el magic del frame, se rechaza (no se
// intenta adivinar el tamaño de bloque).
//
// Hay DOS caminos para flashear un .lz4:
//   1. flash_lz4(): descomprime en el host y flashea por el camino
//      normal (flash() en slices de 30 MiB). Funciona siempre.
//   2. flash_lz4_compressed(): manda los bloques LZ4 tal cual y
//      LOKE los descomprime en el equipo (passthrough). Solo si el
//      equipo lo anuncia (bit 0x8000 de la respuesta a 0x64/0x00,
//      campo lz4_supported) y el frame cumple el sobre verificado
//      (ver flash_lz4_compressed): bloques de 1 MiB como máximo,
//      content size presente, bloques independientes, sin checksum
//      de bloque ni dict id. Si no cumple, error claro y el que
//      llama usa flash_lz4().
// Protocolo del passthrough (verificado en samloader-rs,
// odin/src/protocol.rs TransmitCommand, odin/src/session.rs
// send_lz4_partition y odin/src/firmware/lz4.rs compressed_slices,
// con el lado equipo simulado en odin/src/usb/mock.rs — perfiles
// extraídos de BL reales; el doc odin4 THOR_PROTOCOL.md no se pudo
// consultar esta vez, su fetch devolvió 503):
//   inicio 0x66/0x05 (en vez de 0x66/0x00), anuncio 0x66/0x06 con
//   intData[0] = tamaño comprimido EXACTO del slice (sin redondeo
//   a 128 KiB) e intData[1] = tamaño descomprimido, trozos de
//   packet_size con ACK (0x00, índice) como en el camino crudo,
//   y confirmación 0x66/0x07 con el MISMO SliceCommit que 0x66/0x03
//   pero con slice_size = tamaño DESCOMPRIMIDO. El límite de 30 MiB
//   por slice se aplica al tamaño descomprimido. La cabecera del
//   frame (15 bytes si trae content size y no trae dict id) se
//   consume y NO se manda; cada slice son bloques enteros, cada
//   bloque con su prefijo de 4 bytes (bit 0x80000000 = bloque sin
//   comprimir, se pasa tal cual); el EndMark (tamaño 0) no se
//   manda y el checksum de contenido, si lo hay, tampoco.
//   set_total_bytes() anuncia el total DESCOMPRIMIDO, igual que
//   en el camino crudo.
// El tamaño descomprimido de un slice se calcula como
// min(restante, nº_bloques * block_max_size): en el formato de
// frame LZ4 la entrada se parte en bloques llenos de
// block_max_size salvo el último, así que esa cuenta es exacta
// para frames bien formados.
//
// Formato del frame (LZ4 Frame format, verificado contra la
// especificación pública y contra samloader-rs):
//   magic u32 LE 0x184D2204 @0, FLG u8 @4, BD u8 @5,
//   [content size u64 LE si FLG bit 3], [dict id u32 si FLG bit 0],
//   header checksum u8 (xxhash32 de la cabecera, byte alto).
//   FLG: versión bits 7-6 (debe ser 01), bit 5 independencia de
//   bloque, bit 4 checksum de bloque, bit 3 content size, bit 2
//   checksum de contenido, bit 1 reservado (0), bit 0 dict id.
//   BD: bit 7 reservado (0), bits 6-4 tamaño máximo de bloque
//   (4 = 64 KiB, 5 = 256 KiB, 6 = 1 MiB, 7 = 4 MiB), bits 3-0
//   reservados (0).
// El checksum de cabecera SÍ se verifica aquí (segundo byte del
// xxhash32 con seed 0 de FLG, BD y campos opcionales); la
// integridad de los bloques y el checksum de contenido, si el
// frame los trae, los comprueba el decoder de lz4_flex durante la
// lectura (comportamiento de la librería, no re-verificado en su
// código fuente: hueco menor).
// Lo que sí se verifica siempre aquí: estructura de la cabecera,
// tamaño descomprimido frente al de la cabecera y frente al
// límite que pasa el que llama, y encaje en la partición PIT.
// Un frame concatenado tras otro no se detecta: el decoder se
// detiene al final del primer frame y el resto se ignora (la
// imagen descomprimida queda completa y validada en tamaño;
// documentado como hueco, no como truncado silencioso).

/// Magic de un frame LZ4 (little-endian: bytes 04 22 4D 18).
pub const LZ4_FRAME_MAGIC: u32 = 0x184D_2204;
/// Magic más bajo de los frames "skippable" LZ4 (0x184D2A50).
const LZ4_SKIPPABLE_MAGIC_MIN: u32 = 0x184D_2A50;
/// Magic más alto de los frames "skippable" LZ4 (0x184D2A5F).
const LZ4_SKIPPABLE_MAGIC_MAX: u32 = 0x184D_2A5F;
/// Tamaño mínimo de una cabecera de frame LZ4 (sin opcionales).
const LZ4_FRAME_MIN_HEADER_LEN: usize = 7;
/// Tamaño del búfer de lectura durante la descompresión (64 KiB).
// Se conserva: el flasheo ya no pasa por `decompress_lz4_frame`
// (ahora va por streaming), pero la función sigue como API con
// tests y usa este búfer.
#[allow(dead_code)]
const LZ4_DECODE_BUFFER_SIZE: usize = 64 * 1024;

/// Lee un u32 little-endian en `at`, o None si no hay bytes.
fn le_u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Lee un u64 little-endian en `at`, o None si no hay bytes.
fn le_u64_at(data: &[u8], at: usize) -> Option<u64> {
    let bytes = data.get(at..at + 8)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

/// True si los datos empiezan por el magic de un frame LZ4.
/// Comprueba si los datos empiezan por el magic de un frame LZ4.
/// Sin llamadores hoy: se conserva como comprobación de entrada
/// para quien valide un .lz4 antes de pasarlo al flasheo.
#[allow(dead_code)]
pub fn is_lz4_frame(data: &[u8]) -> bool {
    data.starts_with(&[0x04, 0x22, 0x4D, 0x18])
}

/// Info de la cabecera de un frame LZ4: lo que necesitan el
/// passthrough (longitud de cabecera, tamaño descomprimido,
/// tamaño máximo de bloque y flags) y la validación del frame.
#[derive(Debug)]
pub(crate) struct Lz4FrameInfo {
    /// Longitud de la cabecera en bytes (7-19 según los opcionales).
    pub(crate) header_len: usize,
    /// Tamaño descomprimido que anuncia la cabecera, o None si no lo trae.
    pub(crate) content_size: Option<u64>,
    /// Tamaño máximo de bloque en bytes (64 KiB, 256 KiB, 1 MiB o 4 MiB).
    pub(crate) block_max_size: u64,
    /// FLG bit 5: bloques independientes entre sí.
    pub(crate) block_independent: bool,
    /// FLG bit 4: checksum por bloque.
    pub(crate) block_checksum: bool,
    /// FLG bit 2: checksum de contenido tras el EndMark.
    pub(crate) content_checksum: bool,
    /// FLG bit 0: dict id presente en la cabecera.
    pub(crate) has_dict_id: bool,
}

/// Checksum de cabecera de un frame LZ4: segundo byte del
/// xxhash32 (seed 0) del descriptor (FLG, BD y campos
/// opcionales, sin el magic y sin el propio byte de checksum).
/// Fórmula de la especificación del formato LZ4 frame; la
/// valida el test xxh32_matches_encoder_header_checksum.
pub(crate) fn lz4_header_checksum(descriptor: &[u8]) -> u8 {
    (XxHash32::oneshot(0, descriptor) >> 8) as u8
}

/// Parsea y valida la cabecera de un frame LZ4. Rechaza: datos
/// demasiado cortos, magic que no es de frame (incluidos los
/// frames "skippable", que no son imágenes de firmware), versión
/// distinta de 1, bits reservados a 1, id de tamaño máximo de
/// bloque reservado (0-3), cabeceras truncadas en sus campos
/// opcionales y checksum de cabecera que no coincide.
pub(crate) fn lz4_frame_info(data: &[u8]) -> Result<Lz4FrameInfo, ChannelError> {
    if data.len() < LZ4_FRAME_MIN_HEADER_LEN {
        return Err(ChannelError::Protocol(format!(
            "LZ4 frame too short: {} bytes (need at least {})",
            data.len(),
            LZ4_FRAME_MIN_HEADER_LEN
        )));
    }
    let magic = match le_u32_at(data, 0) {
        Some(magic) => magic,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 frame too short: missing magic".to_string(),
            ));
        }
    };
    if (LZ4_SKIPPABLE_MAGIC_MIN..=LZ4_SKIPPABLE_MAGIC_MAX).contains(&magic) {
        return Err(ChannelError::Protocol(format!(
            "skippable LZ4 frame (magic 0x{magic:08x}) is not a firmware image"
        )));
    }
    if magic != LZ4_FRAME_MAGIC {
        return Err(ChannelError::Protocol(format!(
            "not an LZ4 frame: bad magic 0x{magic:08x} (expected 0x{LZ4_FRAME_MAGIC:08x}); raw LZ4 blocks without a frame header are not supported"
        )));
    }
    let flg = match data.get(4) {
        Some(byte) => *byte,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 frame too short: missing FLG byte".to_string(),
            ));
        }
    };
    let version = (flg >> 6) & 0x03;
    if version != 0x01 {
        return Err(ChannelError::Protocol(format!(
            "unsupported LZ4 frame version: {version} (expected 1)"
        )));
    }
    if flg & 0x02 != 0 {
        return Err(ChannelError::Protocol(
            "LZ4 frame has reserved FLG bit set".to_string(),
        ));
    }
    let bd = match data.get(5) {
        Some(byte) => *byte,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 frame too short: missing BD byte".to_string(),
            ));
        }
    };
    if bd & 0x8F != 0 {
        return Err(ChannelError::Protocol(format!(
            "LZ4 frame has reserved BD bits set: 0x{bd:02x}"
        )));
    }
    let block_max_id = (bd >> 4) & 0x07;
    let block_max_size = match block_max_id {
        4 => 64 * 1024,
        5 => 256 * 1024,
        6 => 1024 * 1024,
        7 => 4 * 1024 * 1024,
        _ => {
            return Err(ChannelError::Protocol(format!(
                "LZ4 frame has reserved block max size id: {block_max_id}"
            )));
        }
    };
    // Campos opcionales: content size (8 bytes) y dict id
    // (4 bytes), y al final 1 byte de checksum de cabecera.
    let mut pos = 6usize;
    let mut content_size = None;
    if flg & 0x08 != 0 {
        match le_u64_at(data, pos) {
            Some(size) => content_size = Some(size),
            None => {
                return Err(ChannelError::Protocol(
                    "LZ4 frame truncated: missing content size".to_string(),
                ));
            }
        }
        pos += 8;
    }
    let has_dict_id = flg & 0x01 != 0;
    if has_dict_id {
        if data.len() < pos + 4 {
            return Err(ChannelError::Protocol(
                "LZ4 frame truncated: missing dict id".to_string(),
            ));
        }
        pos += 4;
    }
    if data.len() < pos + 1 {
        return Err(ChannelError::Protocol(
            "LZ4 frame truncated: missing header checksum".to_string(),
        ));
    }
    // Checksum de cabecera (ver lz4_header_checksum): un frame
    // con la cabecera corrupta se rechaza aquí, antes de pasar
    // al decoder o al passthrough.
    let stored = data[pos];
    let expected = lz4_header_checksum(&data[4..pos]);
    if stored != expected {
        return Err(ChannelError::Protocol(format!(
            "LZ4 frame has a bad header checksum: got 0x{stored:02x}, expected 0x{expected:02x}"
        )));
    }
    Ok(Lz4FrameInfo {
        header_len: pos + 1,
        content_size,
        block_max_size,
        block_independent: flg & 0x20 != 0,
        block_checksum: flg & 0x10 != 0,
        content_checksum: flg & 0x04 != 0,
        has_dict_id,
    })
}

/// Tamaño descomprimido que anuncia la cabecera de un frame LZ4,
/// o None si la cabecera no lo trae. Rechaza datos que no son un
/// frame LZ4 válido (ver lz4_frame_info).
pub(crate) fn parse_lz4_frame_header(data: &[u8]) -> Result<Option<u64>, ChannelError> {
    Ok(lz4_frame_info(data)?.content_size)
}

/// Tamaño descomprimido que anuncia la cabecera de un frame LZ4,
/// o None si la cabecera no lo trae. Rechaza datos que no son un
/// frame LZ4 válido (ver parse_lz4_frame_header).
pub fn lz4_frame_content_size(data: &[u8]) -> Result<Option<u64>, ChannelError> {
    parse_lz4_frame_header(data)
}

/// Descomprime un frame LZ4 completo en memoria.
///
/// `max_bytes` es el límite duro de salida: si la descompresión
/// lo superaría, se aborta con error (protección contra bombas
/// de descompresión y contra cabeceras que mienten). Si la
/// cabecera trae content size, el resultado debe coincidir con
/// él exactamente; si no cuadra, error — nunca se trunca en
/// silencio ni se devuelve un prefijo.
///
/// La reserva de memoria es incremental (no se pre-reserva el
/// tamaño de la cabecera): una cabecera mentirosa no debe poder
/// pedir una reserva gigante antes de fallar.
//
// Se conserva como API con tests: el flasheo ya no pasa por aquí
// (va por streaming con `flash_lz4_from_reader`), pero la
// descompresión completa sigue cubierta por los tests de este
// módulo.
#[allow(dead_code)]
pub fn decompress_lz4_frame(data: &[u8], max_bytes: u64) -> Result<Vec<u8>, ChannelError> {
    let header_size = parse_lz4_frame_header(data)?;
    if let Some(size) = header_size {
        if size > max_bytes {
            return Err(ChannelError::Protocol(format!(
                "LZ4 content size ({size} bytes) exceeds limit of {max_bytes} bytes"
            )));
        }
    }
    let mut decoder = lz4_flex::frame::FrameDecoder::new(std::io::Cursor::new(data));
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; LZ4_DECODE_BUFFER_SIZE];
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| ChannelError::Protocol(format!("LZ4 frame decode failed: {e}")))?;
        if n == 0 {
            break;
        }
        let new_len = match (out.len() as u64).checked_add(n as u64) {
            Some(len) => len,
            None => {
                return Err(ChannelError::Protocol(
                    "LZ4 decompressed size overflow".to_string(),
                ));
            }
        };
        if new_len > max_bytes {
            return Err(ChannelError::Protocol(format!(
                "LZ4 decompressed data exceeds limit of {max_bytes} bytes"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    if let Some(size) = header_size {
        if out.len() as u64 != size {
            return Err(ChannelError::Protocol(format!(
                "LZ4 decompressed size mismatch: got {} bytes, header says {size}",
                out.len()
            )));
        }
    }
    Ok(out)
}

/// Un slice LZ4 comprimido listo para mandar al equipo: bytes
/// del frame (bloques enteros, cada uno con su prefijo de tamaño
/// de 4 bytes) y el tamaño que ocupan descomprimidos.
pub(crate) struct Lz4CompressedSlice<'a> {
    /// Bytes del frame: prefijo de tamaño + datos de cada bloque.
    pub(crate) data: &'a [u8],
    /// Tamaño descomprimido de este slice (<= 30 MiB).
    pub(crate) decompressed_size: usize,
}

/// Divide un frame LZ4 en slices de bloques enteros para el
/// passthrough (flash_lz4_compressed).
///
/// La cabecera del frame NO se incluye: LOKE ya sabe que es un
/// frame LZ4 por el comando 0x66/0x05 y no la necesita. Cada
/// slice agrupa tantos bloques enteros como quepan en 30 MiB
/// descomprimidos (al menos un bloque); cada bloque se copia con
/// su prefijo de 4 bytes tal cual (incluido el bit 0x80000000 de
/// bloque sin comprimir). El EndMark (tamaño 0) no se manda y
/// marca el fin del frame; el checksum de contenido, si el frame
/// lo trae, tampoco se manda (samloader-rs tampoco lo manda).
///
/// El tamaño descomprimido de un slice es
/// min(restante, nº_bloques * block_max_size): el formato de
/// frame LZ4 parte la entrada en bloques llenos de block_max_size
/// salvo el último, así que esa cuenta es exacta para frames bien
/// formados. Rechaza: frames truncados, bloques mayores que
/// block_max_size, bloques vacíos, EndMark antes de consumir todo
/// el contenido anunciado, falta de EndMark y bytes sobrantes
/// tras el frame (salvo el checksum de contenido de 4 bytes).
pub(crate) fn lz4_compressed_slices<'a>(
    data: &'a [u8],
    info: &Lz4FrameInfo,
) -> Result<Vec<Lz4CompressedSlice<'a>>, ChannelError> {
    let content_size = match info.content_size {
        Some(size) => size,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 passthrough needs a frame content size".to_string(),
            ));
        }
    };
    let block_max_size = info.block_max_size as usize;
    // Al menos un bloque por slice, aunque block_max_size sea
    // mayor que el límite (aquí siempre es 1 MiB, así que son 30).
    let max_blocks = (ODIN_MAX_SLICE_SIZE / block_max_size).max(1);
    let mut pos = info.header_len;
    let mut remaining = content_size;
    let mut slices: Vec<Lz4CompressedSlice<'a>> = Vec::new();
    while remaining > 0 {
        let slice_start = pos;
        let mut blocks = 0usize;
        while blocks < max_blocks {
            let size = match le_u32_at(data, pos) {
                Some(size) => size,
                None => {
                    return Err(ChannelError::Protocol(
                        "LZ4 frame truncated: missing block size".to_string(),
                    ));
                }
            };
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
            let block_end = match pos
                .checked_add(4)
                .and_then(|after_prefix| after_prefix.checked_add(block_len))
            {
                Some(end) if end <= data.len() => end,
                _ => {
                    return Err(ChannelError::Protocol(
                        "LZ4 frame truncated: block data missing".to_string(),
                    ));
                }
            };
            pos = block_end;
            blocks += 1;
            // Los bloques recogidos ya cubren lo que queda de
            // contenido: el resto del frame es el EndMark (y
            // quizá el checksum), no más bloques de este slice.
            // Sin este corte, el bucle seguiría leyendo hasta
            // max_blocks y chocaría con el EndMark en cualquier
            // frame cuyo último slice no tenga 30 bloques.
            if blocks as u64 * info.block_max_size >= remaining {
                break;
            }
        }
        // Tamaño descomprimido del slice (ver el comentario de
        // la función: bloques llenos salvo el último).
        let decompressed = remaining.min(blocks as u64 * info.block_max_size) as usize;
        remaining -= decompressed as u64;
        slices.push(Lz4CompressedSlice {
            data: &data[slice_start..pos],
            decompressed_size: decompressed,
        });
    }
    // EndMark: 4 bytes a cero tras el último bloque.
    match le_u32_at(data, pos) {
        Some(0) => pos += 4,
        Some(_) => {
            return Err(ChannelError::Protocol(
                "LZ4 frame has extra blocks after its content size is consumed".to_string(),
            ));
        }
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 frame truncated: missing EndMark".to_string(),
            ));
        }
    }
    // Cola: solo el checksum de contenido (4 bytes) si el frame
    // lo trae; cualquier otro resto es basura o un frame
    // concatenado, que aquí se rechaza (no se ignora en silencio).
    let tail = data.len() - pos;
    if info.content_checksum {
        if tail != 4 {
            return Err(ChannelError::Protocol(format!(
                "LZ4 frame has a bad content checksum trailer: {tail} bytes left"
            )));
        }
    } else if tail != 0 {
        return Err(ChannelError::Protocol(format!(
            "trailing bytes after LZ4 frame: {tail} bytes"
        )));
    }
    Ok(slices)
}
