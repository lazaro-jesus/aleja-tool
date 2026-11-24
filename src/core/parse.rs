// Parseo de enteros en hexadecimal (0x...) o decimal, para
// direcciones y tamaños que el usuario escribe en la consola
// y en los paneles (p. ej. la dirección de un flasheo SPD o
// el LUN de EDL). Antes vivía en dos copias: menu.rs y
// panels_devices.rs.

/// Parsea un u32 en hexadecimal (0x...) o decimal.
pub fn parse_u32(text: &str) -> Option<u32> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        text.parse::<u32>().ok()
    }
}

/// Parsea un u64 en hexadecimal (0x...) o decimal.
pub fn parse_u64(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse::<u64>().ok()
    }
}
