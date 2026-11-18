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
        }
    }

    /// Una línea legible con lo conocido del flash.
    pub fn display(&self) -> String {
        let mut out = format!("flash: {}", self.kind.label());
        match self.total_size_bytes {
            Some(total) => out.push_str(&format!(" (total {total} bytes)")),
            None => out.push_str(" (total size unknown)"),
        }
        if let Some(boot1) = self.boot1_size_bytes {
            out.push_str(&format!(", boot1 {boot1}"));
        }
        if let Some(boot2) = self.boot2_size_bytes {
            out.push_str(&format!(", boot2 {boot2}"));
        }
        if let Some(rpmb) = self.rpmb_size_bytes {
            out.push_str(&format!(", rpmb {rpmb}"));
        }
        if let Some(block) = self.block_size_bytes {
            out.push_str(&format!(", block {block}"));
        }
        out
    }
}
