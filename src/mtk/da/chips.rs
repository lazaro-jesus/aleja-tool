// chips.rs — tabla de chips MTK: hw_code BROM -> dacode + damode.
//
// Por qué hace falta: el hw_code que devuelve el BROM (GET_HW_CODE)
// NO es el código que llevan las entradas del fichero DA. El
// fichero DA indexa por "dacode" (mtkclient: Chipconfig.dacode) y
// el protocolo que habla cada chip (damode: LEGACY / XFLASH / XML)
// también va por chip, no por fichero. Sin esta tabla, find_entry
// no encuentra nunca MT6765 (BROM 0x0766, dacode 0x6765) ni
// ningún 67xx/68xx, y la cadena DA no sabe si arrancar Legacy,
// XFlash o XML.
//
// Fuente: mtkclient (bkerler/mtkclient, config/brom_config.py,
// hwconfig) — solo hechos (códigos y nombres). La tabla se
// regenera desde ese fichero; no se lee el .py en build.
// MT6280 no está: mtkclient no le pone dacode.
//
// OJO con los nombres: el "hw_code" del catálogo
// (assets/mtk-devices.json) y de DaEntry es el dacode, no el
// hw_code BROM. Aquí los dos van por separado y con nombre
// explícito para no volver a confundirlos.

/// Protocolo DA que habla un chip (mtkclient DAmodes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaMode {
    /// DA clásico (DaSession).
    Legacy,
    /// DA XFlash V5 (XFlashSession).
    XFlash,
    /// DA XML V6 (XmlSession).
    Xml,
}

impl DaMode {
    pub fn label(&self) -> &'static str {
        match self {
            DaMode::Legacy => "Legacy",
            DaMode::XFlash => "XFlash",
            DaMode::Xml => "XML",
        }
    }
}

/// Un chip MTK: cómo se identifica en BROM, qué entrada DA
/// le corresponde y qué protocolo habla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipDa {
    /// HW code que devuelve el BROM (GET_HW_CODE), p. ej.
    /// 0x0766 para el MT6765.
    pub brom_hw_code: u16,
    /// Código de la entrada DA (mtkclient dacode), p. ej.
    /// 0x6765 para el MT6765. Es el "hw_code" de DaEntry y
    /// del catálogo.
    pub dacode: u16,
    /// Protocolo DA del chip.
    pub damode: DaMode,
    /// Nombre del chip (mtkclient), p. ej. "MT6765/MT8768t".
    pub name: &'static str,
}

/// Tabla ordenada por brom_hw_code (89 chips en mtkclient;
/// 88 con dacode). Generada, no escrita a mano.
pub static CHIP_DA_TABLE: &[ChipDa] = &[
    ChipDa {
        brom_hw_code: 0x0279,
        dacode: 0x6797,
        damode: DaMode::XFlash,
        name: "MT6797/MT6767",
    },
    ChipDa {
        brom_hw_code: 0x0321,
        dacode: 0x6735,
        damode: DaMode::Legacy,
        name: "MT6735/T,MT8735A",
    },
    ChipDa {
        brom_hw_code: 0x0326,
        dacode: 0x6755,
        damode: DaMode::XFlash,
        name: "MT6755/MT6750/M/T/S",
    },
    ChipDa {
        brom_hw_code: 0x0335,
        dacode: 0x6735,
        damode: DaMode::Legacy,
        name: "MT6737M/MT6735G",
    },
    ChipDa {
        brom_hw_code: 0x0337,
        dacode: 0x6735,
        damode: DaMode::Legacy,
        name: "MT6753",
    },
    ChipDa {
        brom_hw_code: 0x0507,
        dacode: 0x6758,
        damode: DaMode::Legacy,
        name: "MT6759",
    },
    ChipDa {
        brom_hw_code: 0x0551,
        dacode: 0x6757,
        damode: DaMode::XFlash,
        name: "MT6757/MT6757D",
    },
    ChipDa {
        brom_hw_code: 0x0562,
        dacode: 0x6799,
        damode: DaMode::XFlash,
        name: "MT6799",
    },
    ChipDa {
        brom_hw_code: 0x0571,
        dacode: 0x0571,
        damode: DaMode::Legacy,
        name: "MT0571",
    },
    ChipDa {
        brom_hw_code: 0x0598,
        dacode: 0x0598,
        damode: DaMode::Legacy,
        name: "ELBRUS/MT0598",
    },
    ChipDa {
        brom_hw_code: 0x0601,
        dacode: 0x6755,
        damode: DaMode::XFlash,
        name: "MT6750",
    },
    ChipDa {
        brom_hw_code: 0x0633,
        dacode: 0x6570,
        damode: DaMode::XFlash,
        name: "MT6570/MT8321",
    },
    ChipDa {
        brom_hw_code: 0x0688,
        dacode: 0x6758,
        damode: DaMode::XFlash,
        name: "MT6758",
    },
    ChipDa {
        brom_hw_code: 0x0690,
        dacode: 0x6763,
        damode: DaMode::XFlash,
        name: "MT6763",
    },
    ChipDa {
        brom_hw_code: 0x0699,
        dacode: 0x6739,
        damode: DaMode::XFlash,
        name: "MT6739/MT6731/MT8765",
    },
    ChipDa {
        brom_hw_code: 0x0707,
        dacode: 0x6768,
        damode: DaMode::XFlash,
        name: "MT6768/MT6769",
    },
    ChipDa {
        brom_hw_code: 0x0717,
        dacode: 0x6761,
        damode: DaMode::XFlash,
        name: "MT6761/MT6762/MT3369/MT8766B/MT8761/AC8259/AC8257",
    },
    ChipDa {
        brom_hw_code: 0x0725,
        dacode: 0x6779,
        damode: DaMode::XFlash,
        name: "MT6779",
    },
    ChipDa {
        brom_hw_code: 0x0766,
        dacode: 0x6765,
        damode: DaMode::XFlash,
        name: "MT6765/MT8768t",
    },
    ChipDa {
        brom_hw_code: 0x0788,
        dacode: 0x6771,
        damode: DaMode::XFlash,
        name: "MT6771/MT8385/MT8183/MT8666",
    },
    ChipDa {
        brom_hw_code: 0x0813,
        dacode: 0x6785,
        damode: DaMode::XFlash,
        name: "MT6785",
    },
    ChipDa {
        brom_hw_code: 0x0816,
        dacode: 0x6885,
        damode: DaMode::XFlash,
        name: "MT6885/MT6883/MT6889/MT6880/MT6890",
    },
    ChipDa {
        brom_hw_code: 0x0886,
        dacode: 0x6873,
        damode: DaMode::XFlash,
        name: "MT6873",
    },
    ChipDa {
        brom_hw_code: 0x0907,
        dacode: 0x0907,
        damode: DaMode::Xml,
        name: "MT6983",
    },
    ChipDa {
        brom_hw_code: 0x0908,
        dacode: 0x8696,
        damode: DaMode::XFlash,
        name: "MT8696",
    },
    ChipDa {
        brom_hw_code: 0x0930,
        dacode: 0x8195,
        damode: DaMode::XFlash,
        name: "MT8195 Chromebook",
    },
    ChipDa {
        brom_hw_code: 0x0950,
        dacode: 0x6893,
        damode: DaMode::XFlash,
        name: "MT6891/MT6893",
    },
    ChipDa {
        brom_hw_code: 0x0959,
        dacode: 0x6877,
        damode: DaMode::XFlash,
        name: "MT6877/MT6877V/MT8791N",
    },
    ChipDa {
        brom_hw_code: 0x0989,
        dacode: 0x6833,
        damode: DaMode::XFlash,
        name: "MT6833",
    },
    ChipDa {
        brom_hw_code: 0x0992,
        dacode: 0x0992,
        damode: DaMode::XFlash,
        name: "MT6880/MT6890 Modem",
    },
    ChipDa {
        brom_hw_code: 0x0996,
        dacode: 0x6853,
        damode: DaMode::XFlash,
        name: "MT6853",
    },
    ChipDa {
        brom_hw_code: 0x1066,
        dacode: 0x6781,
        damode: DaMode::XFlash,
        name: "MT6781",
    },
    ChipDa {
        brom_hw_code: 0x1129,
        dacode: 0x1129,
        damode: DaMode::Xml,
        name: "MT6855",
    },
    ChipDa {
        brom_hw_code: 0x1172,
        dacode: 0x1172,
        damode: DaMode::Xml,
        name: "MT6895",
    },
    ChipDa {
        brom_hw_code: 0x1203,
        dacode: 0x1203,
        damode: DaMode::Xml,
        name: "MT6897",
    },
    ChipDa {
        brom_hw_code: 0x1208,
        dacode: 0x1208,
        damode: DaMode::Xml,
        name: "MT6789/MT8781V",
    },
    ChipDa {
        brom_hw_code: 0x1209,
        dacode: 0x1209,
        damode: DaMode::Xml,
        name: "MT6835V/ZA",
    },
    ChipDa {
        brom_hw_code: 0x1229,
        dacode: 0x1229,
        damode: DaMode::Xml,
        name: "MT6886",
    },
    ChipDa {
        brom_hw_code: 0x1236,
        dacode: 0x1236,
        damode: DaMode::Xml,
        name: "MT6989W",
    },
    ChipDa {
        brom_hw_code: 0x1296,
        dacode: 0x1296,
        damode: DaMode::Xml,
        name: "MT6985",
    },
    ChipDa {
        brom_hw_code: 0x1357,
        dacode: 0x1357,
        damode: DaMode::Xml,
        name: "MT6991",
    },
    ChipDa {
        brom_hw_code: 0x1375,
        dacode: 0x1375,
        damode: DaMode::Xml,
        name: "MT6878",
    },
    ChipDa {
        brom_hw_code: 0x1471,
        dacode: 0x1471,
        damode: DaMode::Xml,
        name: "MT6993",
    },
    ChipDa {
        brom_hw_code: 0x2523,
        dacode: 0x2523,
        damode: DaMode::Legacy,
        name: "MT2523",
    },
    ChipDa {
        brom_hw_code: 0x2601,
        dacode: 0x2601,
        damode: DaMode::Legacy,
        name: "MT2601",
    },
    ChipDa {
        brom_hw_code: 0x2625,
        dacode: 0x2625,
        damode: DaMode::Legacy,
        name: "MT2625",
    },
    ChipDa {
        brom_hw_code: 0x3967,
        dacode: 0x3967,
        damode: DaMode::Legacy,
        name: "MT3967",
    },
    ChipDa {
        brom_hw_code: 0x5932,
        dacode: 0x5932,
        damode: DaMode::Legacy,
        name: "MT5932",
    },
    ChipDa {
        brom_hw_code: 0x6225,
        dacode: 0x6225,
        damode: DaMode::Legacy,
        name: "MT6225",
    },
    ChipDa {
        brom_hw_code: 0x6226,
        dacode: 0x6226,
        damode: DaMode::Legacy,
        name: "MT6226",
    },
    ChipDa {
        brom_hw_code: 0x6236,
        dacode: 0x6236,
        damode: DaMode::Legacy,
        name: "MT6236",
    },
    ChipDa {
        brom_hw_code: 0x6238,
        dacode: 0x6238,
        damode: DaMode::Legacy,
        name: "MT6238",
    },
    ChipDa {
        brom_hw_code: 0x6253,
        dacode: 0x6253,
        damode: DaMode::Legacy,
        name: "MT6253",
    },
    ChipDa {
        brom_hw_code: 0x6255,
        dacode: 0x6255,
        damode: DaMode::Legacy,
        name: "MT6255",
    },
    ChipDa {
        brom_hw_code: 0x6256,
        dacode: 0x6256,
        damode: DaMode::Legacy,
        name: "MT6256",
    },
    ChipDa {
        brom_hw_code: 0x625a,
        dacode: 0x625a,
        damode: DaMode::Legacy,
        name: "MT625a",
    },
    ChipDa {
        brom_hw_code: 0x6261,
        dacode: 0x6261,
        damode: DaMode::Legacy,
        name: "MT6261/MT2503",
    },
    ChipDa {
        brom_hw_code: 0x6268,
        dacode: 0x6268,
        damode: DaMode::Legacy,
        name: "MT6268",
    },
    ChipDa {
        brom_hw_code: 0x6270,
        dacode: 0x6270,
        damode: DaMode::Legacy,
        name: "MT6270",
    },
    ChipDa {
        brom_hw_code: 0x6276,
        dacode: 0x6276,
        damode: DaMode::Legacy,
        name: "MT6276",
    },
    ChipDa {
        brom_hw_code: 0x6291,
        dacode: 0x6291,
        damode: DaMode::Legacy,
        name: "MT6291",
    },
    ChipDa {
        brom_hw_code: 0x6516,
        dacode: 0x6516,
        damode: DaMode::Legacy,
        name: "MT6516",
    },
    ChipDa {
        brom_hw_code: 0x6571,
        dacode: 0x6571,
        damode: DaMode::Legacy,
        name: "MT6571",
    },
    ChipDa {
        brom_hw_code: 0x6572,
        dacode: 0x6572,
        damode: DaMode::Legacy,
        name: "MT6572",
    },
    ChipDa {
        brom_hw_code: 0x6573,
        dacode: 0x6573,
        damode: DaMode::Legacy,
        name: "MT6573/MT6260",
    },
    ChipDa {
        brom_hw_code: 0x6575,
        dacode: 0x6575,
        damode: DaMode::Legacy,
        name: "MT6575/MT8317",
    },
    ChipDa {
        brom_hw_code: 0x6577,
        dacode: 0x6577,
        damode: DaMode::Legacy,
        name: "MT6577",
    },
    ChipDa {
        brom_hw_code: 0x6580,
        dacode: 0x6580,
        damode: DaMode::Legacy,
        name: "MT6580",
    },
    ChipDa {
        brom_hw_code: 0x6582,
        dacode: 0x6582,
        damode: DaMode::Legacy,
        name: "MT6582/MT6574/MT8382",
    },
    ChipDa {
        brom_hw_code: 0x6583,
        dacode: 0x6583,
        damode: DaMode::Legacy,
        name: "MT6583/6589",
    },
    ChipDa {
        brom_hw_code: 0x6592,
        dacode: 0x6592,
        damode: DaMode::Legacy,
        name: "MT6592/MT8392",
    },
    ChipDa {
        brom_hw_code: 0x6595,
        dacode: 0x6595,
        damode: DaMode::Legacy,
        name: "MT6595",
    },
    ChipDa {
        brom_hw_code: 0x6752,
        dacode: 0x6752,
        damode: DaMode::Legacy,
        name: "MT6752",
    },
    ChipDa {
        brom_hw_code: 0x6795,
        dacode: 0x6795,
        damode: DaMode::Legacy,
        name: "MT6795",
    },
    ChipDa {
        brom_hw_code: 0x6899,
        dacode: 0x6899,
        damode: DaMode::Xml,
        name: "MT6899",
    },
    ChipDa {
        brom_hw_code: 0x7682,
        dacode: 0x7682,
        damode: DaMode::Legacy,
        name: "MT7682",
    },
    ChipDa {
        brom_hw_code: 0x7686,
        dacode: 0x7686,
        damode: DaMode::Legacy,
        name: "MT7686",
    },
    ChipDa {
        brom_hw_code: 0x8127,
        dacode: 0x8127,
        damode: DaMode::Legacy,
        name: "MT8127/MT3367/AC8227L",
    },
    ChipDa {
        brom_hw_code: 0x8135,
        dacode: 0x8135,
        damode: DaMode::Legacy,
        name: "MT8135",
    },
    ChipDa {
        brom_hw_code: 0x8163,
        dacode: 0x8163,
        damode: DaMode::Legacy,
        name: "MT8163",
    },
    ChipDa {
        brom_hw_code: 0x8167,
        dacode: 0x8167,
        damode: DaMode::XFlash,
        name: "MT8167/MT8516/MT8362",
    },
    ChipDa {
        brom_hw_code: 0x8168,
        dacode: 0x8168,
        damode: DaMode::XFlash,
        name: "MT8168/MT6357",
    },
    ChipDa {
        brom_hw_code: 0x8172,
        dacode: 0x8173,
        damode: DaMode::Legacy,
        name: "MT8173",
    },
    ChipDa {
        brom_hw_code: 0x8176,
        dacode: 0x8173,
        damode: DaMode::Legacy,
        name: "MT8176",
    },
    ChipDa {
        brom_hw_code: 0x8512,
        dacode: 0x8512,
        damode: DaMode::XFlash,
        name: "MT8512",
    },
    ChipDa {
        brom_hw_code: 0x8518,
        dacode: 0x8518,
        damode: DaMode::XFlash,
        name: "MT8518 VoiceAssistant",
    },
    ChipDa {
        brom_hw_code: 0x8590,
        dacode: 0x8590,
        damode: DaMode::Legacy,
        name: "MT8590/MT7683/MT8521/MT7623",
    },
    ChipDa {
        brom_hw_code: 0x8695,
        dacode: 0x8695,
        damode: DaMode::XFlash,
        name: "MT8695",
    },
];

// Ficha del chip para un hw_code BROM, o None si no está
// en la tabla (chip nuevo o no cubierto por mtkclient).
pub fn chip_for_brom_hw_code(brom_hw_code: u16) -> Option<&'static ChipDa> {
    CHIP_DA_TABLE
        .binary_search_by_key(&brom_hw_code, |chip| chip.brom_hw_code)
        .ok()
        .map(|index| &CHIP_DA_TABLE[index])
}

/// Dacode de la entrada DA para un hw_code BROM.
pub fn dacode_for_brom_hw_code(brom_hw_code: u16) -> Option<u16> {
    chip_for_brom_hw_code(brom_hw_code).map(|chip| chip.dacode)
}

/// Protocolo DA para un hw_code BROM.
pub fn damode_for_brom_hw_code(brom_hw_code: u16) -> Option<DaMode> {
    chip_for_brom_hw_code(brom_hw_code).map(|chip| chip.damode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_without_duplicates() {
        assert_eq!(CHIP_DA_TABLE.len(), 88);
        let mut prev: Option<u16> = None;
        for chip in CHIP_DA_TABLE {
            if let Some(p) = prev {
                assert!(
                    chip.brom_hw_code > p,
                    "tabla desordenada o duplicada en 0x{:04x}",
                    chip.brom_hw_code
                );
            }
            prev = Some(chip.brom_hw_code);
        }
    }

    #[test]
    fn known_chips_map_to_dacode_and_damode() {
        let mt6765 = chip_for_brom_hw_code(0x0766).expect("MT6765 en la tabla");
        assert_eq!(mt6765.dacode, 0x6765);
        assert_eq!(mt6765.damode, DaMode::XFlash);
        let mt6768 = chip_for_brom_hw_code(0x0707).expect("MT6768 en la tabla");
        assert_eq!(mt6768.dacode, 0x6768);
        assert_eq!(mt6768.damode, DaMode::XFlash);
        let mt6789 = chip_for_brom_hw_code(0x1208).expect("MT6789 en la tabla");
        assert_eq!(mt6789.dacode, 0x1208);
        assert_eq!(mt6789.damode, DaMode::Xml);
        assert_eq!(
            chip_for_brom_hw_code(0x6572).unwrap().damode,
            DaMode::Legacy
        );
        assert!(chip_for_brom_hw_code(0xffff).is_none());
        assert_eq!(dacode_for_brom_hw_code(0x0766), Some(0x6765));
        assert_eq!(damode_for_brom_hw_code(0x1208), Some(DaMode::Xml));
    }
}
