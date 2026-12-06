// chip.rs — Identificación del chip Unisoc / Spreadtrum por su ID.
//
// Parte de spreadtrum/ (ver mod.rs): tras ejecutar FDL1, el equipo
// responde al CHECK_BAUD con una cadena de versión que puede traer
// el ID del chip ("CHIP ID = 0x..."). De ese ID, spd_dump deriva las
// direcciones base de RAM y de firmware que usan los comandos de
// lectura/escritura por dirección (read_mem, write_data).
//
// Familias y máscaras verificadas contra spd_dump (spd_dump.c, el
// bloque que sigue al segundo CHECK_BAUD):
//   SC6530 / SC6530C / SC6531: (id ^ 0x65300000) >> 17 == 0
//   SC6531E:                   (id ^ 0x65620000) >> 16 == 0
//   UMS9117 (T107 / T117):     (id ^ 0x98180000) >> 16 == 0

/// Familia del chip, derivada de su ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipFamily {
    /// SC6530, SC6530C, SC6531 (feature phones viejos).
    Sc653x,
    /// SC6531E (feature phone).
    Sc6531E,
    /// UMS9117: T107 / T117 (feature phones 4G).
    Ums9117,
    /// ID desconocido o sin ID.
    Unknown,
}

/// Saca el ID del chip de la cadena de versión que devuelve el equipo
/// tras FDL1 ("...CHIP ID = 0x..."). Devuelve None si la cadena no lo
/// trae.
pub fn parse_chip_id(version: &str) -> Option<u32> {
    let marker = "CHIP ID = 0x";
    let start = version.find(marker)? + marker.len();
    let hex: String = version[start..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    if hex.is_empty() {
        return None;
    }
    u32::from_str_radix(&hex, 16).ok()
}

/// Familia de un ID de chip, con las máscaras de spd_dump.
pub fn family_for_chip_id(id: u32) -> ChipFamily {
    if (id ^ 0x6530_0000) >> 17 == 0 {
        ChipFamily::Sc653x
    } else if (id ^ 0x6562_0000) >> 16 == 0 {
        ChipFamily::Sc6531E
    } else if (id ^ 0x9818_0000) >> 16 == 0 {
        ChipFamily::Ums9117
    } else {
        ChipFamily::Unknown
    }
}

/// Dirección base de RAM de la familia (la que spd_dump usa como
/// "ram" para los comandos por dirección). None si no se conoce.
pub fn ram_address(family: ChipFamily) -> Option<u32> {
    match family {
        ChipFamily::Sc653x => Some(0x3400_0000),
        ChipFamily::Sc6531E => Some(0x1400_0000),
        ChipFamily::Ums9117 => Some(0x8000_0000),
        ChipFamily::Unknown => None,
    }
}

/// Dirección base del firmware de la familia (la que spd_dump usa
/// como "fw" para los comandos por dirección). UMS9117 no la define
/// en spd_dump: devuelve None.
pub fn fw_address(family: ChipFamily) -> Option<u32> {
    match family {
        ChipFamily::Sc653x => Some(0x3000_0000),
        ChipFamily::Sc6531E => Some(0x1000_0000),
        ChipFamily::Ums9117 | ChipFamily::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chip_id_from_version_string() {
        let version = "Spreadtrum Boot Block version 1.1 (CHIP ID = 0x65310002)";
        assert_eq!(parse_chip_id(version), Some(0x6531_0002));
        assert_eq!(parse_chip_id("SPRD3"), None);
        assert_eq!(parse_chip_id("CHIP ID = 0x"), None);
        assert_eq!(parse_chip_id("CHIP ID = 0xZZZ"), None);
    }

    #[test]
    fn family_masks_match_spd_dump() {
        assert_eq!(family_for_chip_id(0x6530_0001), ChipFamily::Sc653x);
        assert_eq!(family_for_chip_id(0x6531_0002), ChipFamily::Sc653x);
        assert_eq!(family_for_chip_id(0x6562_0000), ChipFamily::Sc6531E);
        assert_eq!(family_for_chip_id(0x9818_1234), ChipFamily::Ums9117);
        assert_eq!(family_for_chip_id(0x1234_5678), ChipFamily::Unknown);
    }

    #[test]
    fn ram_and_fw_addresses_match_spd_dump() {
        assert_eq!(ram_address(ChipFamily::Sc653x), Some(0x3400_0000));
        assert_eq!(fw_address(ChipFamily::Sc653x), Some(0x3000_0000));
        assert_eq!(ram_address(ChipFamily::Sc6531E), Some(0x1400_0000));
        assert_eq!(fw_address(ChipFamily::Sc6531E), Some(0x1000_0000));
        assert_eq!(ram_address(ChipFamily::Ums9117), Some(0x8000_0000));
        assert_eq!(fw_address(ChipFamily::Ums9117), None);
        assert_eq!(ram_address(ChipFamily::Unknown), None);
        assert_eq!(fw_address(ChipFamily::Unknown), None);
    }
}
