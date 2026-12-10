// huawei — Módulo Huawei HiSilicon en ALEJA Tool: unlock
// bootloader (temporal y permanente), FRP, flash y backup.
//
// Fuentes (leídas, no copiadas): PotatoNV (GPLv3, port a
// nivel de protocolo, como miasst), hisi-idt (MIT) y
// Kirin-Tool Linux (BSL 1.1, referencia legible). Ver
// docs/huawei.md para el protocolo completo, la cobertura
// por Kirin y los límites.
//
// Resumen del flujo: el equipo entra en modo descarga por
// testpoint (HUAWEI USB COM 1.0, VID 0x12D1 PID 0x3609);
// por serie se sube a RAM un factory fastboot (DOWNLOAD_VCOM);
// el equipo re-enumera en fastboot y ahí se hacen el resto
// de operaciones (NVME, FRP, flash, volcado). El unlock
// temporal dura hasta el reboot; el permanente escribe
// FBLOCK/WVLOCK/USRKEY en NVME y luego `fastboot oem unlock`.
//
// Límites duros: sin escritura de IMEI; sin embeber
// bootloaders de Huawei (los aporta el usuario en
// huawei-bootloaders/); EMUI 10+ no tiene
// `fastboot oem unlock`; Kirin 9000+ no tiene vía free.

pub mod assets;
pub mod detect;
pub mod fastboot_usb;
pub mod manifest;
pub mod nvme;
pub mod procedures;
pub mod vcom;

pub use assets::list_bootloader_sets;
pub use detect::list_com1_ports;
pub use nvme::validate_unlock_code;
pub use procedures::{
    backup_oeminfo, dump_partition, enable_downgrade, flash_partition, is_critical_partition,
    list_partitions, permanent_unlock, read_info, restore_oeminfo, temp_unlock, verify_assets,
    wipe_frp, BACKUP_DIR,
};

/// SoC HiSilicon. La cobertura es la documentada por las
/// herramientas libres de referencia (PotatoNV y Kirin-Tool)
/// y es honesta: lo que no cubren, no se ofrece.
///
/// Sin llamadores en producción todavía (la cobertura se
/// usa en docs/huawei.md y en el test de abajo): se
/// conserva como referencia tipada para que un panel o un
/// selector de modelo no tenga que re-inventarla.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KirinSoc {
    Kirin620,
    Kirin65x,
    Kirin925,
    Kirin935,
    Kirin950,
    Kirin955,
    Kirin960,
    Kirin970,
    Kirin980,
    Kirin710,
    Kirin710A,
    Kirin710F,
    Kirin810,
    Kirin820,
    Kirin985,
    Kirin990,
    Kirin9905G,
    Kirin9000,
    Unknown,
}

impl KirinSoc {
    /// Nombre corto del SoC.
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            KirinSoc::Kirin620 => "Kirin 620",
            KirinSoc::Kirin65x => "Kirin 65x",
            KirinSoc::Kirin925 => "Kirin 925",
            KirinSoc::Kirin935 => "Kirin 935",
            KirinSoc::Kirin950 => "Kirin 950",
            KirinSoc::Kirin955 => "Kirin 955",
            KirinSoc::Kirin960 => "Kirin 960",
            KirinSoc::Kirin970 => "Kirin 970",
            KirinSoc::Kirin980 => "Kirin 980",
            KirinSoc::Kirin710 => "Kirin 710",
            KirinSoc::Kirin710A => "Kirin 710A",
            KirinSoc::Kirin710F => "Kirin 710F",
            KirinSoc::Kirin810 => "Kirin 810",
            KirinSoc::Kirin820 => "Kirin 820",
            KirinSoc::Kirin985 => "Kirin 985",
            KirinSoc::Kirin990 => "Kirin 990 (4G)",
            KirinSoc::Kirin9905G => "Kirin 990 5G",
            KirinSoc::Kirin9000 => "Kirin 9000",
            KirinSoc::Unknown => "desconocido",
        }
    }

    /// Cubierto por la vía PotatoNV (upload de bootloader
    /// por COM 1.0 + escritura NVME): Kirin 620–960.
    #[allow(dead_code)]
    pub fn potatonv_supported(self) -> bool {
        matches!(
            self,
            KirinSoc::Kirin620
                | KirinSoc::Kirin65x
                | KirinSoc::Kirin925
                | KirinSoc::Kirin935
                | KirinSoc::Kirin950
                | KirinSoc::Kirin955
                | KirinSoc::Kirin960
        )
    }

    /// Cubierto por la vía Kirin-Tool (factory fastboot +
    /// comandos OEM): 710/710F, 970, 980 en EMUI 9.1 o menos.
    #[allow(dead_code)]
    pub fn kirin_tool_supported(self) -> bool {
        matches!(
            self,
            KirinSoc::Kirin710 | KirinSoc::Kirin710F | KirinSoc::Kirin970 | KirinSoc::Kirin980
        )
    }

    /// Tiene alguna vía de unlock (temporal o permanente)
    /// documentada en las fuentes libres.
    #[allow(dead_code)]
    pub fn any_unlock_supported(self) -> bool {
        self.potatonv_supported() || self.kirin_tool_supported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kirin_coverage_matches_docs() {
        // PotatoNV: 620–960.
        assert!(KirinSoc::Kirin620.potatonv_supported());
        assert!(KirinSoc::Kirin960.potatonv_supported());
        assert!(!KirinSoc::Kirin970.potatonv_supported());
        // Kirin-Tool: 710/710F, 970, 980 en EMUI ≤9.1.
        assert!(KirinSoc::Kirin710.kirin_tool_supported());
        assert!(KirinSoc::Kirin710F.kirin_tool_supported());
        assert!(KirinSoc::Kirin970.kirin_tool_supported());
        assert!(KirinSoc::Kirin980.kirin_tool_supported());
        assert!(!KirinSoc::Kirin960.kirin_tool_supported());
        // Kirin 9000+: sin vía free.
        assert!(!KirinSoc::Kirin9000.any_unlock_supported());
        assert!(!KirinSoc::Unknown.any_unlock_supported());
    }
}
