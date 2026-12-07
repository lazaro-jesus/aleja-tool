// sparse.rs — Imágenes sparse de Android (system.img y demás).
//
// Intended path in the tree: src/qualcomm/sparse.rs
// (register with `pub mod sparse;` in src/qualcomm/mod.rs;
// no other wiring needed — pure parsing, no transport)
//
// Fuente: SharpEDLClient
//   - Class/EDLProtocol/FileTransfer.cs, líneas 17-33: structs
//     SparseImageHeader (28 B) y SparseChunkHeader (12 B), tal cual.
//   - Class/EDLProtocol/Protocol.cs, líneas 342-346: ChunkType
//     Raw = 0xCAC1, Fill = 0xCAC2, DontCare = 0xCAC3.
//   - Class/EDLProtocol/Protocol.cs, bloque comentado de CheckSparse:
//     el magic se comprueba como 0xED26FF3A ("E" + magic en hex =
//     64108298042 decimal).
//   - Class/EDLProtocol/Protocol.cs: CheckSparse() y
//     FileTransfer.cs: WriteSparseFileToDevice(): existen como
//     superficie, pero sus cuerpos son stubs en el fuente público;
//     la expansión por chunks de abajo sigue el formato sparse de
//     Android (system/core/libsparse), no código copiado.
//
// ALEJA hoy no tiene soporte sparse en Firehose (firehose.rs no
// menciona sparse): program() espera la imagen ya expandida.
// Este módulo cubre el parseo y la expansión por streaming; el
// cableado es: expandir a un fichero temporal con expand_sparse_to_writer()
// y programar ese fichero con el program() que ya existe. Un
// program_sparse() por chunks, sin expandir, queda para cuando
// exista una vía de programar por sectores crudos.

use std::io::Write;

use crate::core::gpt::crc32_update;

/// Magic de imagen sparse de Android ("ED26FF3A" en hex).
pub const SPARSE_MAGIC: u32 = 0xED26FF3A;
/// Tamaño de la cabecera de fichero sparse (28 B).
pub const SPARSE_HEADER_SIZE: usize = 28;
/// Tamaño de la cabecera de chunk (12 B).
pub const SPARSE_CHUNK_HEADER_SIZE: usize = 12;
/// Versión mayor del formato que se acepta.
pub const SPARSE_VERSION_MAJOR: u16 = 1;

/// Tipo de chunk sparse (sparse_format.h de AOSP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SparseChunkType {
    Raw = 0xCAC1,
    Fill = 0xCAC2,
    DontCare = 0xCAC3,
    /// Chunk de comprobación: 4 bytes con el CRC32 IEEE de
    /// todos los datos expandidos hasta aquí (don't care como
    /// ceros). No cubre bloques (chunk_sz 0 en el escritor).
    Crc32 = 0xCAC4,
}

impl SparseChunkType {
    fn from_u16(value: u16) -> Option<Self> {
        match value {
            0xCAC1 => Some(SparseChunkType::Raw),
            0xCAC2 => Some(SparseChunkType::Fill),
            0xCAC3 => Some(SparseChunkType::DontCare),
            0xCAC4 => Some(SparseChunkType::Crc32),
            _ => None,
        }
    }
}

/// Cabecera de una imagen sparse (28 B, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SparseHeader {
    pub version_major: u16,
    pub version_minor: u16,
    pub file_header_size: u16,
    pub chunk_header_size: u16,
    pub block_size: u32,
    pub total_blocks: u32,
    pub total_chunks: u32,
    pub image_checksum: u32,
}

impl SparseHeader {
    /// Tamaño en bytes de la imagen expandida (sin comprobar
    /// desbordes: total_blocks * block_size con u64).
    pub fn raw_size(&self) -> u64 {
        self.total_blocks as u64 * self.block_size as u64
    }
}

/// Un chunk de la imagen, ya localizado en el buffer de entrada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SparseChunk {
    pub chunk_type: SparseChunkType,
    /// Primer bloque que cubre este chunk (en bloques).
    pub block_offset: u64,
    /// Bloques que cubre.
    pub block_count: u32,
    /// Rango de datos dentro del buffer de entrada (solo Raw).
    /// Para Fill, el valor de relleno (u32) va en `fill_value`.
    pub data_range: Option<(usize, usize)>,
    /// Valor de relleno (solo Fill): se repite por todo el chunk.
    pub fill_value: Option<u32>,
    /// CRC32 esperado (solo Crc32): CRC32 IEEE de los datos
    /// expandidos hasta este chunk.
    pub crc32: Option<u32>,
}

/// Errores del parseo sparse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SparseError {
    /// No es una imagen sparse (magic distinto o demasiado corta).
    NotSparse,
    /// Cabecera o chunk truncado / tamaños incoherentes.
    Truncated(&'static str),
    /// Tipo de chunk desconocido.
    UnknownChunkType(u16),
    /// Un chunk CRC32 no coincide con el CRC de los datos
    /// expandidos hasta ahí (imagen corrupta o truncada).
    Crc32Mismatch { expected: u32, got: u32 },
    /// Los chunks no suman total_blocks.
    BlockCountMismatch { expected: u64, got: u64 },
}

impl std::fmt::Display for SparseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SparseError::NotSparse => write!(f, "not an Android sparse image"),
            SparseError::Truncated(what) => write!(f, "truncated sparse image: {what}"),
            SparseError::UnknownChunkType(value) => {
                write!(f, "unknown sparse chunk type 0x{value:04X}")
            }
            SparseError::Crc32Mismatch { expected, got } => {
                write!(
                    f,
                    "sparse CRC32 mismatch: expected 0x{expected:08X}, got 0x{got:08X}"
                )
            }
            SparseError::BlockCountMismatch { expected, got } => write!(
                f,
                "sparse chunks cover {got} blocks, header says {expected}"
            ),
        }
    }
}

impl std::error::Error for SparseError {}

fn u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// True si los bytes empiezan por el magic sparse (equivalente a
/// CheckSparse() de la referencia, sin leer toda la cabecera).
pub fn is_sparse(data: &[u8]) -> bool {
    data.len() >= 4 && u32_le(data, 0) == SPARSE_MAGIC
}

/// Parsea solo la cabecera (28 B). Falla con NotSparse si el magic
/// no cuadra, o Truncated si faltan bytes o los tamaños no cuadran.
pub fn parse_sparse_header(data: &[u8]) -> Result<SparseHeader, SparseError> {
    if data.len() < SPARSE_HEADER_SIZE || !is_sparse(data) {
        return Err(SparseError::NotSparse);
    }
    let header = SparseHeader {
        version_major: u16_le(data, 4),
        version_minor: u16_le(data, 6),
        file_header_size: u16_le(data, 8),
        chunk_header_size: u16_le(data, 10),
        block_size: u32_le(data, 12),
        total_blocks: u32_le(data, 16),
        total_chunks: u32_le(data, 20),
        image_checksum: u32_le(data, 24),
    };
    if header.version_major != SPARSE_VERSION_MAJOR {
        return Err(SparseError::Truncated("unsupported sparse version"));
    }
    if header.file_header_size < SPARSE_HEADER_SIZE as u16
        || header.chunk_header_size < SPARSE_CHUNK_HEADER_SIZE as u16
    {
        return Err(SparseError::Truncated("sparse header sizes too small"));
    }
    if header.block_size == 0 || !header.block_size.is_power_of_two() {
        return Err(SparseError::Truncated(
            "sparse block size must be a nonzero power of two",
        ));
    }
    Ok(header)
}

/// Itera los chunks de una imagen sparse, validando tamaños y que
/// los bloques sumen total_blocks. No copia datos: cada chunk
/// referencia su rango dentro de `data` (Raw) o su valor de
/// relleno (Fill).
pub fn sparse_chunks(data: &[u8]) -> Result<Vec<SparseChunk>, SparseError> {
    let header = parse_sparse_header(data)?;
    let mut chunks = Vec::with_capacity(header.total_chunks as usize);
    let mut offset = header.file_header_size as usize;
    let mut block_offset: u64 = 0;
    for _ in 0..header.total_chunks {
        if data.len() < offset + SPARSE_CHUNK_HEADER_SIZE {
            return Err(SparseError::Truncated("chunk header"));
        }
        let chunk_type = SparseChunkType::from_u16(u16_le(data, offset))
            .ok_or_else(|| SparseError::UnknownChunkType(u16_le(data, offset)))?;
        let chunk_size = u32_le(data, offset + 4);
        let total_size = u32_le(data, offset + 8) as usize;
        if total_size < SPARSE_CHUNK_HEADER_SIZE {
            return Err(SparseError::Truncated("chunk total size"));
        }
        let payload_size = total_size - SPARSE_CHUNK_HEADER_SIZE;
        let payload_start = offset + SPARSE_CHUNK_HEADER_SIZE;
        if data.len() < payload_start + payload_size {
            return Err(SparseError::Truncated("chunk payload"));
        }
        let expected_payload = match chunk_type {
            SparseChunkType::Raw => chunk_size as usize * header.block_size as usize,
            SparseChunkType::Fill => 4,
            SparseChunkType::DontCare => 0,
            // Un CRC32 son 4 bytes de CRC; no cubre bloques.
            SparseChunkType::Crc32 => 4,
        };
        if payload_size != expected_payload {
            return Err(SparseError::Truncated("chunk payload size mismatch"));
        }
        let (data_range, fill_value, crc32) = match chunk_type {
            SparseChunkType::Raw => (
                Some((payload_start, payload_start + payload_size)),
                None,
                None,
            ),
            SparseChunkType::Fill => (None, Some(u32_le(data, payload_start)), None),
            SparseChunkType::DontCare => (None, None, None),
            SparseChunkType::Crc32 => (None, None, Some(u32_le(data, payload_start))),
        };
        chunks.push(SparseChunk {
            chunk_type,
            block_offset,
            // Un CRC32 no cubre bloques: su chunk_sz no suma
            // (el escritor lo pone a 0; si viniera distinto,
            // el chequeo final de bloques lo delata).
            block_count: if chunk_type == SparseChunkType::Crc32 {
                0
            } else {
                chunk_size
            },
            data_range,
            fill_value,
            crc32,
        });
        if chunk_type != SparseChunkType::Crc32 {
            block_offset += chunk_size as u64;
        }
        offset = payload_start + payload_size;
    }
    if block_offset != header.total_blocks as u64 {
        return Err(SparseError::BlockCountMismatch {
            expected: header.total_blocks as u64,
            got: block_offset,
        });
    }
    Ok(chunks)
}

/// Expande una imagen sparse a `writer` por streaming (sin cargar
/// la imagen expandida en RAM): Raw copia sus bytes, Fill repite su
/// u32 por todo el chunk y DontCare escribe ceros. Los chunks CRC32
/// se verifican contra el CRC32 IEEE de los datos expandidos hasta
/// ahí (don't care como ceros, como dice sparse_format.h); un CRC
/// que no cuadra es imagen corrupta. Devuelve los bytes expandidos
/// escritos.
///
/// El `image_checksum` de la cabecera NO se verifica: algunos
/// productores lo dejan en 0 o no lo mantienen; la integridad la
/// dan los chunks CRC32 cuando la imagen los trae.
pub fn expand_sparse_to_writer<W: Write>(data: &[u8], writer: &mut W) -> Result<u64, SparseError> {
    let header = parse_sparse_header(data)?;
    let chunks = sparse_chunks(data)?;
    let block_size = header.block_size as usize;
    let mut written: u64 = 0;
    // CRC32 IEEE en curso del expandido (estado crudo: el CRC
    // final es `state ^ 0xFFFF_FFFF`).
    let mut crc_state = 0xFFFF_FFFFu32;
    for chunk in &chunks {
        let chunk_bytes = chunk.block_count as u64 * block_size as u64;
        match chunk.chunk_type {
            SparseChunkType::Raw => {
                let (start, end) = chunk.data_range.expect("raw chunk has data");
                writer
                    .write_all(&data[start..end])
                    .map_err(|_| SparseError::Truncated("write failed"))?;
                crc_state = crc32_update(crc_state, &data[start..end]);
            }
            SparseChunkType::Fill => {
                let value = chunk.fill_value.expect("fill chunk has value");
                let pattern = value.to_le_bytes();
                let mut remaining = chunk_bytes as usize;
                while remaining > 0 {
                    let take = remaining.min(4096);
                    let mut buf = Vec::with_capacity(take);
                    while buf.len() < take {
                        let n = (take - buf.len()).min(4);
                        buf.extend_from_slice(&pattern[..n]);
                    }
                    writer
                        .write_all(&buf)
                        .map_err(|_| SparseError::Truncated("write failed"))?;
                    crc_state = crc32_update(crc_state, &buf);
                    remaining -= take;
                }
            }
            SparseChunkType::DontCare => {
                let mut remaining = chunk_bytes as usize;
                while remaining > 0 {
                    let take = remaining.min(4096);
                    let zeros = &[0u8; 4096][..take];
                    writer
                        .write_all(zeros)
                        .map_err(|_| SparseError::Truncated("write failed"))?;
                    crc_state = crc32_update(crc_state, zeros);
                    remaining -= take;
                }
            }
            SparseChunkType::Crc32 => {
                let expected = chunk.crc32.expect("crc32 chunk has value");
                let got = crc_state ^ 0xFFFF_FFFF;
                if got != expected {
                    return Err(SparseError::Crc32Mismatch { expected, got });
                }
            }
        }
        written += chunk_bytes;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::gpt::crc32_ieee;

    /// Imagen sparse de prueba: block 4 B, 4 bloques:
    /// Raw (bloque 0: 0xAA..), Fill (bloque 1: 0x11223344),
    /// DontCare (bloques 2-3: ceros).
    fn test_image() -> Vec<u8> {
        let mut img = Vec::new();
        img.extend_from_slice(&SPARSE_MAGIC.to_le_bytes());
        img.extend_from_slice(&1u16.to_le_bytes()); // major
        img.extend_from_slice(&0u16.to_le_bytes()); // minor
        img.extend_from_slice(&28u16.to_le_bytes()); // file hdr
        img.extend_from_slice(&12u16.to_le_bytes()); // chunk hdr
        img.extend_from_slice(&4u32.to_le_bytes()); // block size
        img.extend_from_slice(&4u32.to_le_bytes()); // total blocks
        img.extend_from_slice(&3u32.to_le_bytes()); // total chunks
        img.extend_from_slice(&0u32.to_le_bytes()); // checksum
                                                    // Raw: 1 bloque, 4 B.
        img.extend_from_slice(&0xCAC1u16.to_le_bytes());
        img.extend_from_slice(&0u16.to_le_bytes());
        img.extend_from_slice(&1u32.to_le_bytes());
        img.extend_from_slice(&16u32.to_le_bytes());
        img.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        // Fill: 1 bloque, valor 0x11223344.
        img.extend_from_slice(&0xCAC2u16.to_le_bytes());
        img.extend_from_slice(&0u16.to_le_bytes());
        img.extend_from_slice(&1u32.to_le_bytes());
        img.extend_from_slice(&16u32.to_le_bytes());
        img.extend_from_slice(&0x11223344u32.to_le_bytes());
        // DontCare: 2 bloques.
        img.extend_from_slice(&0xCAC3u16.to_le_bytes());
        img.extend_from_slice(&0u16.to_le_bytes());
        img.extend_from_slice(&2u32.to_le_bytes());
        img.extend_from_slice(&12u32.to_le_bytes());
        img
    }

    #[test]
    fn is_sparse_detects_the_magic() {
        assert!(is_sparse(&test_image()));
        assert!(!is_sparse(b"not sparse"));
        assert!(!is_sparse(&[]));
    }

    #[test]
    fn header_parses_and_raw_size_is_blocks_times_block_size() {
        let header = parse_sparse_header(&test_image()).expect("header");
        assert_eq!(header.block_size, 4);
        assert_eq!(header.total_blocks, 4);
        assert_eq!(header.total_chunks, 3);
        assert_eq!(header.raw_size(), 16);
        assert_eq!(parse_sparse_header(b"junk"), Err(SparseError::NotSparse));
    }

    #[test]
    fn chunks_cover_all_blocks_with_the_right_types() {
        let chunks = sparse_chunks(&test_image()).expect("chunks");
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].chunk_type, SparseChunkType::Raw);
        assert_eq!(chunks[0].data_range, Some((40, 44)));
        assert_eq!(chunks[1].chunk_type, SparseChunkType::Fill);
        assert_eq!(chunks[1].fill_value, Some(0x11223344));
        assert_eq!(chunks[2].chunk_type, SparseChunkType::DontCare);
        assert_eq!(chunks[2].block_offset, 2);
    }

    #[test]
    fn expand_reproduces_raw_fill_and_zeros() {
        let mut out = Vec::new();
        let written = expand_sparse_to_writer(&test_image(), &mut out).expect("expand");
        assert_eq!(written, 16);
        assert_eq!(
            out,
            vec![
                0xAA, 0xBB, 0xCC, 0xDD, // raw
                0x44, 0x33, 0x22, 0x11, // fill (little-endian u32)
                0, 0, 0, 0, 0, 0, 0, 0, // dontcare
            ]
        );
    }

    /// La imagen de prueba con un chunk CRC32 al final (4º chunk):
    /// el CRC es el IEEE de los 16 bytes expandidos.
    fn test_image_with_crc() -> Vec<u8> {
        let mut img = test_image();
        // total_chunks 3 -> 4 (el CRC es el 4º chunk).
        img[20..24].copy_from_slice(&4u32.to_le_bytes());
        let expanded = [
            0xAA, 0xBB, 0xCC, 0xDD, // raw
            0x44, 0x33, 0x22, 0x11, // fill (little-endian u32)
            0, 0, 0, 0, 0, 0, 0, 0, // dontcare
        ];
        let crc = crc32_ieee(&expanded);
        img.extend_from_slice(&0xCAC4u16.to_le_bytes());
        img.extend_from_slice(&0u16.to_le_bytes());
        img.extend_from_slice(&0u32.to_le_bytes()); // chunk_sz 0: no cubre bloques
        img.extend_from_slice(&16u32.to_le_bytes()); // total: 12 + 4
        img.extend_from_slice(&crc.to_le_bytes());
        img
    }

    #[test]
    fn crc32_chunk_parses_and_expand_verifies_it() {
        let img = test_image_with_crc();
        let chunks = sparse_chunks(&img).expect("chunks with crc32");
        assert_eq!(chunks.len(), 4);
        let crc = chunks[3];
        assert_eq!(crc.chunk_type, SparseChunkType::Crc32);
        assert_eq!(crc.block_count, 0);
        assert_eq!(crc.block_offset, 4);
        assert_eq!(
            crc.crc32,
            Some(crc32_ieee(&[
                0xAA, 0xBB, 0xCC, 0xDD, 0x44, 0x33, 0x22, 0x11, 0, 0, 0, 0, 0, 0, 0, 0
            ]))
        );
        let mut out = Vec::new();
        let written = expand_sparse_to_writer(&img, &mut out).expect("expand with crc32");
        assert_eq!(written, 16);
        assert_eq!(
            out,
            vec![0xAA, 0xBB, 0xCC, 0xDD, 0x44, 0x33, 0x22, 0x11, 0, 0, 0, 0, 0, 0, 0, 0,]
        );
    }

    #[test]
    fn crc32_chunk_with_wrong_value_fails_expand() {
        let mut img = test_image_with_crc();
        // Corromper el valor CRC (último byte de la imagen).
        let last = img.len();
        img[last - 1] ^= 0xFF;
        assert!(matches!(
            expand_sparse_to_writer(&img, &mut Vec::new()),
            Err(SparseError::Crc32Mismatch { .. })
        ));
        // El parseo en sí no verifica el CRC: solo la expansión.
        assert!(sparse_chunks(&img).is_ok());
    }

    #[test]
    fn truncated_image_fails() {
        let mut img = test_image();
        img.truncate(30);
        assert!(matches!(
            sparse_chunks(&img),
            Err(SparseError::Truncated(_))
        ));
    }
}
