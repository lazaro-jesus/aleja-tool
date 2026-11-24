// format — Formato legible compartido: tamaños de archivos y
// particiones en unidades binarias con 2 decimales, como las
// herramientas (Pandora: "29.12Gb", "4.00Mb"). Hoja pura, sin
// dependencias de ningún protocolo.

/// Tamaño legible, en unidades binarias con 2 decimales, como
/// las herramientas (Pandora: "29.12Gb", "4.00Mb").
pub fn human_size(bytes: u64) -> String {
    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;
    const KB: u64 = 1 << 10;
    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_size_matches_tool_units() {
        assert_eq!(human_size(0), "0 bytes");
        assert_eq!(human_size(512), "512 bytes");
        assert_eq!(human_size(1024), "1.00 KB");
        assert_eq!(human_size(0x0000_400000), "4.00 MB");
        assert_eq!(human_size(0x0001_000000), "16.00 MB");
        // 0x0747C00000: lo que Pandora muestra como "29.12Gb".
        assert_eq!(human_size(0x0747_C00000), "29.12 GB");
        // Sin escalón TB/PB: 1 PiB se muestra en GB (comportamiento
        // actual, se congela aquí para que no cambie en silencio).
        assert_eq!(human_size(1 << 50), "1048576.00 GB");
    }
}
