// FlashInfo / FlashKind: información del flash que reporta la DA
// (NOR/NAND/eMMC/SDC/UFS), con el límite de escritura que protege
// de escribir fuera del flash conocido.

/// Tipo de flash que describe un FlashInfo. Legacy solo
/// conoce eMMC/NAND/NOR/SDC; UFS solo existe en XFlash/XML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashKind {
    Emmc,
    Ufs,
    Nand,
    Nor,
    Sdc,
    Unknown,
}

impl FlashKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Emmc => "eMMC",
            Self::Ufs => "UFS",
            Self::Nand => "NAND",
            Self::Nor => "NOR",
            Self::Sdc => "SDC",
            Self::Unknown => "unknown",
        }
    }
}

/// Información del flash, conocida antes de escribir (punto 7
/// de la §13.6). La rellenan DaSession::read_flash_info()
/// (legacy), XFlashSession::get_storage_info() (V5) y
/// XmlSession::get_hw_info() (V6). total_size_bytes es el
/// tamaño del área de usuario: eMMC -> m_emmc_ua_size, UFS ->
/// tamaño de la LU2 (la LU de usuario), NAND -> tamaño total,
/// NOR -> tamaño disponible, SDC -> ua_size. Los campos
/// boot1/boot2/rpmb son de eMMC; en UFS, boot1_size_bytes es
/// el tamaño de la LU0 y boot2_size_bytes el de la LU1 (las
/// LUs pequeñas que hacen el papel de las áreas de boot).
/// download_status, boot_style y soc_ok solo existen en el
/// PassInfo legacy; en XFlash/XML son None.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlashInfo {
    pub kind: FlashKind,
    pub total_size_bytes: Option<u64>,
    pub boot1_size_bytes: Option<u64>,
    pub boot2_size_bytes: Option<u64>,
    pub rpmb_size_bytes: Option<u64>,
    pub block_size_bytes: Option<u64>,
    pub download_status: Option<u32>,
    pub boot_style: Option<u32>,
    pub soc_ok: Option<bool>,
    /// CID del eMMC (16 bytes, del bloque Legacy_EmmcInfo de
    /// read_flash_info). None en otros tipos de flash o si la
    /// DA no lo dio; del CID sale el nombre de producto.
    pub cid: Option<[u8; 16]>,
}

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

impl FlashInfo {
    /// Un FlashInfo vacío (tipo desconocido, sin tamaños).
    pub fn unknown() -> Self {
        Self {
            kind: FlashKind::Unknown,
            total_size_bytes: None,
            boot1_size_bytes: None,
            boot2_size_bytes: None,
            rpmb_size_bytes: None,
            block_size_bytes: None,
            download_status: None,
            boot_style: None,
            soc_ok: None,
            cid: None,
        }
    }

    /// Nombre de producto del eMMC (CID, 6 caracteres ASCII en
    /// los bytes 3..9, p. ej. "GX6BAB"). None sin CID o si no es
    /// ASCII imprimible.
    pub fn emmc_product_name(&self) -> Option<String> {
        let cid = self.cid?;
        let name = cid.get(3..9)?;
        if name.iter().all(|b| (0x20..0x7f).contains(b)) {
            Some(String::from_utf8_lossy(name).into_owned())
        } else {
            None
        }
    }

    /// Una línea legible con lo conocido del flash.
    pub fn display(&self) -> String {
        let mut out = format!("flash: {}", self.kind.label());
        match self.total_size_bytes {
            Some(total) => out.push_str(&format!(" (total {})", human_size(total))),
            None => out.push_str(" (total size unknown)"),
        }
        if let Some(boot1) = self.boot1_size_bytes {
            out.push_str(&format!(", boot1 {}", human_size(boot1)));
        }
        if let Some(boot2) = self.boot2_size_bytes {
            out.push_str(&format!(", boot2 {}", human_size(boot2)));
        }
        if let Some(rpmb) = self.rpmb_size_bytes {
            out.push_str(&format!(", rpmb {}", human_size(rpmb)));
        }
        if let Some(block) = self.block_size_bytes {
            out.push_str(&format!(", block {}", human_size(block)));
        }
        if let Some(cid) = self.cid {
            let hex: String = cid.iter().map(|byte| format!("{byte:02x}")).collect();
            out.push_str(&format!(", cid 0x{hex}"));
        }
        if let Some(name) = self.emmc_product_name() {
            out.push_str(&format!(", product {name}"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CID sintético con producto "GX6BAB" (el de un eMMC
    /// Samsung como el del A037U; el número de serie es
    /// inventado, no es el de ningún equipo real).
    fn cid_gx6bab() -> [u8; 16] {
        [
            0x15, 0x01, 0x00, b'G', b'X', b'6', b'B', b'A', b'B', 0x00, 0x01, 0x02, 0x03,
            0x04, 0x89, 0x91,
        ]
    }

    fn emmc_info() -> FlashInfo {
        let mut info = FlashInfo::unknown();
        info.kind = FlashKind::Emmc;
        info.total_size_bytes = Some(0x0747_C00000);
        info.boot1_size_bytes = Some(0x0000_400000);
        info.boot2_size_bytes = Some(0x0000_400000);
        info.rpmb_size_bytes = Some(0x0001_000000);
        info.block_size_bytes = Some(512);
        info.cid = Some(cid_gx6bab());
        info
    }

    #[test]
    fn human_size_matches_tool_units() {
        assert_eq!(human_size(0), "0 bytes");
        assert_eq!(human_size(512), "512 bytes");
        assert_eq!(human_size(1024), "1.00 KB");
        assert_eq!(human_size(0x0000_400000), "4.00 MB");
        assert_eq!(human_size(0x0001_000000), "16.00 MB");
        // 0x0747C00000: lo que Pandora muestra como "29.12Gb".
        assert_eq!(human_size(0x0747_C00000), "29.12 GB");
    }

    #[test]
    fn display_shows_cid_and_product() {
        let shown = emmc_info().display();
        assert_eq!(
            shown,
            "flash: eMMC (total 29.12 GB), boot1 4.00 MB, boot2 4.00 MB, rpmb 16.00 MB, block 512 bytes, cid 0x15010047583642414200010203048991, product GX6BAB"
        );
    }

    #[test]
    fn display_without_cid_omits_cid_and_product() {
        let mut info = emmc_info();
        info.cid = None;
        let shown = info.display();
        assert!(!shown.contains("cid"), "display: {shown}");
        assert!(!shown.contains("product"), "display: {shown}");
    }

    #[test]
    fn product_name_needs_printable_ascii() {
        let mut info = emmc_info();
        info.cid = Some([
            0x15, 0x01, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x00, 0x01, 0x02, 0x03,
            0x04, 0x89, 0x91,
        ]);
        assert_eq!(info.emmc_product_name(), None);
        let mut no_cid = FlashInfo::unknown();
        no_cid.kind = FlashKind::Emmc;
        assert_eq!(no_cid.emmc_product_name(), None);
    }
}
