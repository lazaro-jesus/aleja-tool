// dhtb.rs — Cabecera DHTB ("Boot Header") de Unisoc / Spreadtrum.
//
// Parte de spreadtrum/ (ver mod.rs): parseo de la cabecera que llevan
// al inicio los binarios de arranque (FDL2, preloader, particiones de
// arranque) en flash. La cabecera NO se quita al subir un FDL: el
// host manda el fichero entero tal cual (spd_dump: send_file con
// offset 0 y tamaño completo). La cabecera sirve para saber el tamaño
// del binario al LEER flash: spd_dump, en modo "auto", lee los
// primeros 0x34 bytes y saca el tamaño de aquí.
//
// Layout verificado contra spd_dump (dump_flash) y contra un loader2
// real del lote Unisoc (SC9863A V1, 841216 B):
//   [0x00] "DHTB" (u32 LE 0x42544844)
//   [0x04] versión u32 LE (1)
//   [0x30] tamaño de los datos u32 LE (sin contar la cabecera ni la
//          firma; en el ejemplo: 840000)
//   [0x200] datos (data_size bytes)
//   [0x200 + data_size] bloque de firma de 0x60 bytes:
//     [+0x10] tamaño de los datos (otra vez; 0 o todo unos = sin firma)
//     [+0x18] offset de los datos (0x200)
//     [+0x20] tamaño de la firma (0x254 o 0x234 en los ejemplos de
//            spd_dump; 596 en el loader2 real)
//     [+0x28] offset de la firma (0x200 + data_size + 0x60)
//   [firma] y, a veces, relleno hasta múltiplo de 16.

/// Tamaño de la cabecera DHTB en bytes.
pub const DHTB_HEADER_SIZE: usize = 0x200;
/// Magic "DHTB" como u32 little-endian.
pub const DHTB_MAGIC: u32 = 0x4254_4844;

/// Cabecera DHTB parseada: tamaño de los datos y, si el fichero trae
/// el bloque de firma válido, su tamaño y su offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DhtbHeader {
    /// Tamaño de los datos tras la cabecera (campo en 0x30).
    pub data_size: u32,
    /// Tamaño de la firma, si el bloque de firma es válido.
    pub sign_size: Option<u32>,
    /// Offset de la firma, si el bloque de firma es válido.
    pub sign_offset: Option<u32>,
}

impl DhtbHeader {
    /// Tamaño total sin la firma: cabecera + datos.
    pub fn total_size(&self) -> u64 {
        DHTB_HEADER_SIZE as u64 + u64::from(self.data_size)
    }

    /// Tamaño total con la firma (offset + tamaño), si la hay.
    /// El fichero puede traer relleno después (hasta múltiplo de 16).
    pub fn total_with_signature(&self) -> Option<u64> {
        match (self.sign_offset, self.sign_size) {
            (Some(offset), Some(size)) => Some(u64::from(offset) + u64::from(size)),
            _ => None,
        }
    }
}

/// Parsea la cabecera DHTB al inicio de `data`. Devuelve None si no
/// hay magic, si la versión no es 1 o si no caben los 0x34 bytes del
/// encabezado. La firma se valida con las cuatro comprobaciones de
/// spd_dump; si alguna falla, se devuelve la cabecera sin firma
/// (igual que spd_dump, que registra "unexpected DHTB signature" y
/// sigue con solo cabecera + datos).
pub fn parse_dhtb_header(data: &[u8]) -> Option<DhtbHeader> {
    if data.len() < 0x34 {
        return None;
    }
    let magic = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    if magic != DHTB_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    if version != 1 {
        return None;
    }
    let data_size = u32::from_le_bytes([data[0x30], data[0x31], data[0x32], data[0x33]]);
    // spd_dump rechaza data_size >= 2^31 ("unexpected DHTB size"):
    // un tamaño con el bit alto es un fichero corrupto, no un FDL.
    if data_size >> 31 != 0 {
        return None;
    }
    let mut header = DhtbHeader {
        data_size,
        sign_size: None,
        sign_offset: None,
    };
    let sig_at = DHTB_HEADER_SIZE as u64 + u64::from(data_size);
    let sig_end = sig_at + 0x60;
    if (data.len() as u64) < sig_end {
        return Some(header);
    }
    let sig = &data[sig_at as usize..sig_end as usize];
    let sig_data_size = u32::from_le_bytes([sig[0x10], sig[0x11], sig[0x12], sig[0x13]]);
    if sig_data_size == 0 || sig_data_size == u32::MAX {
        return Some(header);
    }
    let sig_data_offset = u32::from_le_bytes([sig[0x18], sig[0x19], sig[0x1a], sig[0x1b]]);
    let sign_size = u32::from_le_bytes([sig[0x20], sig[0x21], sig[0x22], sig[0x23]]);
    let sign_offset = u32::from_le_bytes([sig[0x28], sig[0x29], sig[0x2a], sig[0x2b]]);
    if sig_data_size != data_size
        || sig_data_offset != DHTB_HEADER_SIZE as u32
        || sign_size >> 12 != 0
        || u64::from(sign_offset) != sig_at + 0x60
    {
        return Some(header);
    }
    header.sign_size = Some(sign_size);
    header.sign_offset = Some(sign_offset);
    Some(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cabecera sintética con los valores del loader2 real del lote
    /// Unisoc (SC9863A V1): datos 840000, firma 596 en 840608.
    fn header_bytes(data_size: u32, sign_size: u32) -> Vec<u8> {
        let total = DHTB_HEADER_SIZE + data_size as usize + 0x60 + sign_size as usize;
        let mut data = vec![0u8; total];
        data[0..4].copy_from_slice(b"DHTB");
        data[4..8].copy_from_slice(&1u32.to_le_bytes());
        data[0x30..0x34].copy_from_slice(&data_size.to_le_bytes());
        let sig_at = DHTB_HEADER_SIZE + data_size as usize;
        data[sig_at + 0x10..sig_at + 0x14].copy_from_slice(&data_size.to_le_bytes());
        data[sig_at + 0x18..sig_at + 0x1c]
            .copy_from_slice(&(DHTB_HEADER_SIZE as u32).to_le_bytes());
        data[sig_at + 0x20..sig_at + 0x24].copy_from_slice(&sign_size.to_le_bytes());
        data[sig_at + 0x28..sig_at + 0x2c].copy_from_slice(&((sig_at + 0x60) as u32).to_le_bytes());
        data
    }

    #[test]
    fn parses_header_and_signature() {
        let data = header_bytes(840000, 596);
        let header = parse_dhtb_header(&data).expect("header must parse");
        assert_eq!(header.data_size, 840000);
        assert_eq!(header.sign_size, Some(596));
        assert_eq!(header.sign_offset, Some(840608));
        assert_eq!(header.total_size(), 0x200 + 840000);
        assert_eq!(header.total_with_signature(), Some(840608 + 596));
    }

    #[test]
    fn header_without_signature_block_has_no_signature() {
        // Solo cabecera + datos, sin bloque de firma detrás.
        let mut data = vec![0u8; DHTB_HEADER_SIZE + 100];
        data[0..4].copy_from_slice(b"DHTB");
        data[4..8].copy_from_slice(&1u32.to_le_bytes());
        data[0x30..0x34].copy_from_slice(&100u32.to_le_bytes());
        let header = parse_dhtb_header(&data).expect("header must parse");
        assert_eq!(header.data_size, 100);
        assert_eq!(header.sign_size, None);
        assert_eq!(header.total_size(), 0x200 + 100);
        assert_eq!(header.total_with_signature(), None);
    }

    #[test]
    fn rejects_bad_magic_version_and_truncation() {
        assert!(parse_dhtb_header(b"").is_none());
        assert!(parse_dhtb_header(&[0u8; 0x33]).is_none());
        let mut data = header_bytes(100, 0x254);
        data[0] = b'X';
        assert!(parse_dhtb_header(&data).is_none());
        let mut data = header_bytes(100, 0x254);
        data[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert!(parse_dhtb_header(&data).is_none());
    }

    #[test]
    fn rejects_data_size_with_high_bit_set() {
        // spd_dump: data_size >= 2^31 es "unexpected DHTB size".
        let mut data = vec![0u8; 0x34];
        data[0..4].copy_from_slice(b"DHTB");
        data[4..8].copy_from_slice(&1u32.to_le_bytes());
        data[0x30..0x34].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        assert!(parse_dhtb_header(&data).is_none());
    }

    #[test]
    fn invalid_signature_block_is_ignored() {
        // Bloque de firma con el tamaño de datos mal: la cabecera
        // se devuelve igual, pero sin firma (como spd_dump).
        let mut data = header_bytes(100, 0x254);
        let sig_at = DHTB_HEADER_SIZE + 100;
        data[sig_at + 0x10..sig_at + 0x14].copy_from_slice(&999u32.to_le_bytes());
        let header = parse_dhtb_header(&data).expect("header must parse");
        assert_eq!(header.data_size, 100);
        assert_eq!(header.sign_size, None);
    }
}
