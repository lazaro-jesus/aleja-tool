// mtk/da/emi.rs — Extracción del blob EMI del preloader y
// resultado de la configuración DRAM (DA legacy).
//
// La DA legacy devuelve el errorcode 0xBC3 cuando el equipo
// necesita configuración DRAM antes de seguir: sin la RAM
// externa configurada la DA no puede trabajar. El blob EMI
// (External Memory Interface) sale del preloader del equipo y
// se manda a la DA con ENABLE_DRAM (0xE8).
//
// Extracción verificada contra mtkclient
// `Library/DA/daconfig.py`, `m_extract_emi` / `extract_emi`
// (bkerler/mtkclient, GPL-3.0: solo referencia, reescrito aquí
// con funciones propias, sin copiar su código):
//   1. Buscar el marcador `4D 4D 4D 01 38 00 00 00` ("MMM\x01\x38...").
//      Si aparece: `mlen` = LE u32 en +0x20, `siglen` = LE u32 en
//      +0x2C; quedarse con los primeros `mlen - siglen` bytes.
//      `dramsize` = LE u32 de los últimos 4 bytes; si es 0,
//      quitar los últimos 0x800 bytes y releerlo. El EMI es
//      `data[-dramsize-4:-4]`.
//   2. Buscar `MTK_BLOADER_INFO_v`. Si no está, no hay EMI.
//      Si está en el offset 0 y el modo es XFlash, el EMI es
//      el blob entero y la versión son los 2 bytes ASCII
//      decimales que siguen a la cadena. Si no, buscar
//      `MTK_BIN`: el EMI empieza 0xC bytes después de esa
//      cadena y la versión se lee igual (2 bytes ASCII tras
//      `MTK_BLOADER_INFO_v`).
//
// Diferencias defensivas frente a mtkclient (que confía en el
// preloader): si el marcador está pero `mlen < siglen`, los
// offsets se salen del fichero o `dramsize` sigue siendo 0 tras
// el fallback, se devuelve `None` en vez de recortar a ciegas
// (en Python un índice negativo recorta por el final, y un
// `dramsize` 0 deja el EMI vacío). Un `None` aquí nunca escribe
// nada: el flujo DRAM devuelve un error claro.

/// Marcador "MMM" del encabezado del preloader firmado.
pub const EMI_MARKER: [u8; 8] = [0x4D, 0x4D, 0x4D, 0x01, 0x38, 0x00, 0x00, 0x00];

/// Cadena que marca la versión del EMI en el preloader.
pub const EMI_BLOADER_INFO: &[u8] = b"MTK_BLOADER_INFO_v";

/// Cadena tras la que empieza el EMI en el preloader.
pub const EMI_MTK_BIN: &[u8] = b"MTK_BIN";

/// Offset del EMI tras `MTK_BIN` (mtkclient: `find + 0xC`,
/// medido desde el INICIO de la cadena, no desde su final:
/// "MTK_BIN" mide 7 bytes, así que entre el final de la
/// cadena y el EMI quedan 5 bytes).
pub const EMI_MTK_BIN_OFFSET: usize = 0xC;

/// Tamaño que se descarta del final cuando `dramsize` es 0
/// (mtkclient: `data[:-0x800]`).
pub const EMI_DRAMSIZE_FALLBACK_TRIM: usize = 0x800;

/// Blob EMI extraído de un preloader: la versión (`emiver`,
/// p. ej. 0x0F, 0x0C, 0x00) decide el framing del envío a la
/// DA, y `data` son los bytes EMI tal cual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmiBlob {
    pub version: u32,
    pub data: Vec<u8>,
}

/// Busca `needle` en `haystack` y devuelve su primer offset.
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Lee un LE u32 en `offset`; `None` si no hay 4 bytes.
fn read_u32_le_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Lee el LE u32 de los últimos 4 bytes; `None` si faltan.
fn read_u32_le_last(data: &[u8]) -> Option<u32> {
    let start = data.len().checked_sub(4)?;
    read_u32_le_at(data, start)
}

/// Lee la versión del EMI: 2 bytes ASCII decimales tras
/// `MTK_BLOADER_INFO_v`, sin los NUL de relleno (mtkclient:
/// `int(...rstrip(b"\x00"))`). `None` si no son dígitos.
fn parse_emi_version(data: &[u8], offset: usize) -> Option<u32> {
    let raw = data.get(offset..offset + 2)?;
    let mut value: u32 = 0;
    let mut digits = 0;
    for &byte in raw {
        if byte == 0 {
            break;
        }
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add(u32::from(byte - b'0'))?;
        digits += 1;
    }
    if digits == 0 {
        return None;
    }
    Some(value)
}

/// Extrae el blob EMI de un preloader en memoria.
///
/// `for_xflash` es el `damode == XFLASH` de mtkclient: solo
/// cuando el marcador `MTK_BLOADER_INFO_v` está en el offset 0
/// Y el modo es XFlash se devuelve el blob entero; en legacy
/// (o con el marcador en otro offset) se busca `MTK_BIN`.
///
/// Devuelve `None` si el preloader no trae EMI o si el formato
/// está malformado (ver la nota de cabecera: mejor `None` que
/// un blob recortado a ciegas).
pub fn extract_emi(preloader: &[u8], for_xflash: bool) -> Option<EmiBlob> {
    let mut data: &[u8] = preloader;
    // Paso 1: marcador "MMM" (opcional: sin él se trabaja
    // sobre el preloader entero, como hace mtkclient).
    if let Some(idx) = find_subslice(data, &EMI_MARKER) {
        let slice = &data[idx..];
        let mlen = read_u32_le_at(slice, 0x20)?;
        let siglen = read_u32_le_at(slice, 0x2C)?;
        let end = (mlen as usize).checked_sub(siglen as usize)?;
        let slice = &slice[..end.min(slice.len())];
        let mut dramsize = read_u32_le_last(slice)?;
        let mut slice = slice;
        if dramsize == 0 {
            slice = slice.get(..slice.len().checked_sub(EMI_DRAMSIZE_FALLBACK_TRIM)?)?;
            dramsize = read_u32_le_last(slice)?;
        }
        if dramsize == 0 {
            return None;
        }
        let start = slice.len().checked_sub(dramsize as usize + 4)?;
        data = &slice[start..slice.len() - 4];
    }
    // Paso 2: versión y cuerpo del EMI.
    let idx = find_subslice(data, EMI_BLOADER_INFO)?;
    if idx == 0 && for_xflash {
        let version = parse_emi_version(data, idx + EMI_BLOADER_INFO.len())?;
        return Some(EmiBlob {
            version,
            data: data.to_vec(),
        });
    }
    let bin_idx = find_subslice(data, EMI_MTK_BIN)?;
    let emi_start = bin_idx.checked_add(EMI_MTK_BIN_OFFSET)?;
    let emi = data.get(emi_start..)?;
    let version = parse_emi_version(data, idx + EMI_BLOADER_INFO.len())?;
    Some(EmiBlob {
        version,
        data: emi.to_vec(),
    })
}

/// Invierte cada u32 del `draminfo` de 16 bytes, como hace
/// mtkclient antes de registrarlo (`draminfo[:4][::-1] + ...`).
/// La forma invertida es la que aparece en los logs de
/// mtkclient ("DRAM config needed for: ...") y la que se usa
/// para buscar el preloader.
pub fn reverse_dram_info(dram_info: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (chunk, target) in dram_info.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        target[0] = chunk[3];
        target[1] = chunk[2];
        target[2] = chunk[1];
        target[3] = chunk[0];
    }
    out
}

/// Los dos identificadores de 9 bytes con los que mtkclient
/// busca el preloader que corresponde al equipo: los primeros
/// 9 bytes del `draminfo` tal cual (`[0]`) y los primeros 9
/// bytes de la forma invertida (`[1]`).
pub fn dram_match_keys(dram_info: &[u8; 16]) -> ([u8; 9], [u8; 9]) {
    let reversed = reverse_dram_info(dram_info);
    let mut raw = [0u8; 9];
    let mut reversed_key = [0u8; 9];
    raw.copy_from_slice(&dram_info[..9]);
    reversed_key.copy_from_slice(&reversed[..9]);
    (raw, reversed_key)
}

/// Hex en minúsculas, sin espacios, del `draminfo` invertido
/// (el formato del log de mtkclient).
pub fn format_dram_id(dram_info: &[u8; 16]) -> String {
    let reversed = reverse_dram_info(dram_info);
    let mut out = String::with_capacity(32);
    for byte in reversed {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Resultado del intercambio ENABLE_DRAM: lo que la DA
/// devuelve tras aceptar la configuración (mtkclient
/// `set_stage2_config`: `M_EXT_RAM_*`). `ret` debe ser 0;
/// `ram_type` 0x02 = HW_RAM_DRAM; `chip_select` 0x00 = CS_0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DramConfig {
    /// Checksum BE u16 que devuelve la DA tras recibir el EMI
    /// (mtkclient solo lo registra; aquí se guarda para
    /// depurar, no se valida).
    pub checksum: u16,
    /// `M_EXT_RAM_RET`: 0 = S_DONE.
    pub ret: u32,
    /// `M_EXT_RAM_TYPE`: 0x02 = HW_RAM_DRAM.
    pub ram_type: u8,
    /// `M_EXT_RAM_CHIP_SELECT`: 0x00 = CS_0.
    pub chip_select: u8,
    /// `M_EXT_RAM_SIZE`: tamaño de la RAM en bytes.
    pub size: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Preloader sintético mínimo con marcador MMM, dramsize
    /// y bloque `MTK_BLOADER_INFO_v` + `MTK_BIN` (solo para
    /// probar el parseo, sin hardware).
    fn synthetic_preloader() -> Vec<u8> {
        // EMI real de 0x20 bytes.
        let emi: Vec<u8> = (0..0x20).map(|i| (0x40 + i) as u8).collect();
        // Cuerpo tras el marcador: BLOADER + versión "16" +
        // relleno + MTK_BIN + 0xC bytes + EMI + dramsize.
        let mut body: Vec<u8> = Vec::new();
        body.extend_from_slice(EMI_BLOADER_INFO);
        body.extend_from_slice(b"16");
        body.extend_from_slice(&[0u8; 4]);
        body.extend_from_slice(EMI_MTK_BIN);
        // El EMI empieza 0xC bytes después del INICIO de
        // "MTK_BIN" (mtkclient: find + 0xC): la cadena mide 7
        // bytes, así que el relleno entre su final y el EMI
        // son solo 5 bytes.
        body.extend_from_slice(&[0xAA; EMI_MTK_BIN_OFFSET - EMI_MTK_BIN.len()]);
        body.extend_from_slice(&emi);
        // dramsize (LE u32) al final: cubre el cuerpo entero
        // menos este campo, para que el recorte
        // `data[-dramsize-4:-4]` empiece en el BLOADER.
        let dramsize = body.len() as u32;
        body.extend_from_slice(&dramsize.to_le_bytes());
        // mlen = cabecera 0x30 + cuerpo; siglen = 0.
        let mlen = (body.len() + 0x30) as u32;
        let mut data: Vec<u8> = Vec::new();
        data.extend_from_slice(&EMI_MARKER);
        data.extend_from_slice(&[0u8; 0x20 - EMI_MARKER.len()]);
        data.extend_from_slice(&mlen.to_le_bytes()); // @0x20
        data.extend_from_slice(&[0u8; 8]); // @0x24..0x2C
        data.extend_from_slice(&0u32.to_le_bytes()); // siglen @0x2C
        data.extend_from_slice(&body);
        data
    }

    #[test]
    fn extract_emi_finds_mtk_bin_blob() {
        let preloader = synthetic_preloader();
        let emi = extract_emi(&preloader, false);
        assert!(emi.is_some(), "EMI must be extracted");
        let emi = emi.unwrap_or(EmiBlob {
            version: 0,
            data: Vec::new(),
        });
        assert_eq!(emi.version, 16);
        assert_eq!(emi.data.len(), 0x20);
        assert_eq!(emi.data[0], 0x40);
    }

    #[test]
    fn extract_emi_xflash_whole_blob_at_zero() {
        let mut data = Vec::new();
        data.extend_from_slice(EMI_BLOADER_INFO);
        data.extend_from_slice(b"20");
        data.extend_from_slice(&[0x55; 16]);
        let emi = extract_emi(&data, true);
        assert!(emi.is_some(), "XFlash mode must return the whole blob");
        let emi = emi.unwrap_or(EmiBlob {
            version: 0,
            data: Vec::new(),
        });
        assert_eq!(emi.version, 20);
        assert_eq!(emi.data, data);
        // En legacy, sin MTK_BIN, no hay EMI.
        assert!(extract_emi(&data, false).is_none());
    }

    #[test]
    fn extract_emi_rejects_garbage() {
        assert!(extract_emi(b"not a preloader", false).is_none());
        assert!(extract_emi(&[], false).is_none());
    }

    #[test]
    fn dram_id_reverses_each_u32() {
        let info: [u8; 16] = [
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E,
            0x0F, 0x10,
        ];
        assert_eq!(
            reverse_dram_info(&info),
            [
                0x04, 0x03, 0x02, 0x01, 0x08, 0x07, 0x06, 0x05, 0x0C, 0x0B, 0x0A, 0x09, 0x10, 0x0F,
                0x0E, 0x0D
            ]
        );
        assert_eq!(format_dram_id(&info), "04030201080706050c0b0a09100f0e0d");
        let (raw, reversed) = dram_match_keys(&info);
        assert_eq!(raw, [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09]);
        assert_eq!(
            reversed,
            [0x04, 0x03, 0x02, 0x01, 0x08, 0x07, 0x06, 0x05, 0x0C]
        );
    }
}
