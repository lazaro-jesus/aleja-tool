// devices.rs — Catálogo de dispositivos MTK por marca y modelo.
//
// Cada entrada dice qué ficheros usa la herramienta para ese
// equipo (DA, preloader, EMI) y, si se conoce, el conjunto de
// particiones de "Wipe data" de ese modelo. Al elegir un
// dispositivo del catálogo, los procedimientos MTK usan esos
// ficheros sin pedirlos a mano.
//
// REGLA (2026-11-22, Lachi): "Wipe data" borra SOLO
// userdata por el momento. Los conjuntos por modelo (cache,
// metadata, etc.) se agregan después, según lo que se observe
// en la vida real en el recovery de cada modelo. El campo
// `wipe_data_partitions` está preparado para eso: si un modelo
// lo tiene, ese es su conjunto; si está en null (pendiente),
// el valor por defecto es solo userdata (ver
// procedures::DEFAULT_WIPE_DATA_PARTITIONS).
//
// CÓMO SE CURA UN CONJUNTO "WIPE DATA": la fuente de verdad
// es el RECOVERY del propio teléfono — al darle wipe data en
// el recovery, dice qué particiones borró/formateó; esas son
// las que van en `wipe_data_partitions`, con
// `wipe_data_source` diciendo dónde se vio. Nunca se inventa
// un conjunto. La tabla de particiones leída del teléfono
// (GPT/PMT) solo confirma que esas particiones existen antes
// de borrarlas; nunca define el conjunto.
//
// El catálogo va embebido con include_str! (mismo patrón que
// core/tested_devices.rs): assets/mtk-devices.json. Si el
// JSON no parsea, la herramienta sigue con el catálogo
// vacío (sin dispositivo seleccionado) en vez de no arrancar.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::da::assets::{asset_path, MtkAsset};

const EMBEDDED_CATALOG: &str = include_str!("../../assets/mtk-devices.json");

/// Un dispositivo MTK del catálogo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MtkDevice {
    /// Marca (p. ej. "Samsung").
    pub brand: String,
    /// Modelo comercial (p. ej. "Galaxy A12").
    pub model: String,
    /// Código de modelo (p. ej. "SM-A125U1").
    pub model_code: String,
    /// Variante de firmware (p. ej. "A125U1UES8CWL1").
    /// Vacía si no se conoce.
    #[serde(default)]
    pub variant: String,
    /// Chipset (p. ej. "MTK6765").
    pub chipset: String,
    /// HW code del chip, en texto ("0x6765").
    #[serde(default)]
    pub hw_code: String,
    /// DA que le corresponde, ruta relativa en mtk-da/ (p. ej.
    /// "da/oppo_2_MTK_AllInOne_DA.bin"). None = sin DA
    /// catalogado (se usa el DA por defecto).
    #[serde(default)]
    pub da: Option<String>,
    /// Otras DA que también valen para este equipo (rutas
    /// relativas en mtk-da/).
    #[serde(default)]
    pub da_alternatives: Vec<String>,
    /// Preloader del firmware stock, si se conoce (ruta o
    /// nombre). None = pendiente (el preloader no viaja en
    /// el zip; sale del firmware del equipo).
    #[serde(default)]
    pub preloader: Option<String>,
    /// Blob EMI, si se conoce. None = pendiente (el EMI se
    /// extrae del preloader cuando lo hay).
    #[serde(default)]
    pub emi: Option<String>,
    /// Conjunto de particiones de "Wipe data" de este modelo,
    /// curado desde su recovery. None = pendiente: el valor
    /// por defecto es solo userdata (ver procedures.rs).
    /// NUNCA se rellena por suposición.
    #[serde(default)]
    pub wipe_data_partitions: Option<Vec<String>>,
    /// Dónde se confirmó el conjunto (p. ej. "Recovery wipe
    /// data en A125U1UES8CWL1"). None = sin confirmar.
    #[serde(default)]
    pub wipe_data_source: Option<String>,
    /// Notas del laboratorio.
    #[serde(default)]
    pub notes: String,
}

impl MtkDevice {
    /// HW code como u16 ("0x6765" -> 0x6765). None si el
    /// campo no es un hexadecimal válido.
    // HW code como u16: se conserva para la búsqueda por chip en el catálogo.
    #[allow(dead_code)]
    pub fn hw_code_u16(&self) -> Option<u16> {
        let text = self.hw_code.trim();
        let hex = text
            .strip_prefix("0x")
            .or_else(|| text.strip_prefix("0X"))?;
        u16::from_str_radix(hex, 16).ok()
    }

    /// El asset DA de la entrada, si su ruta relativa es uno
    /// de los DA conocidos de la tabla de assets. None si no
    /// hay DA catalogado o la ruta no es un asset conocido
    /// (el llamador usa entonces el DA por defecto).
    fn da_asset(&self) -> Option<MtkAsset> {
        let rel = self.da.as_deref()?;
        [
            MtkAsset::DaV5,
            MtkAsset::DaV6,
            MtkAsset::OppoAllInOneDa,
            MtkAsset::XiaomiAllInOneDa,
        ]
        .into_iter()
        .find(|asset| asset.rel_path() == rel)
    }

    /// Ruta en disco del DA de este equipo, resuelta y
    /// verificada contra la tabla de assets. None si no hay
    /// DA catalogado, no es un asset conocido o no resolvió
    /// en disco.
    pub fn da_path(&self) -> Option<PathBuf> {
        asset_path(self.da_asset()?)
    }

    /// Resumen en una línea (para los desplegables).
    pub fn display(&self) -> String {
        format!(
            "{} {} ({} · {})",
            self.brand, self.model, self.model_code, self.chipset
        )
    }

    /// Detalle en una línea (para el selector y el log):
    /// incluye la variante de firmware cuando se conoce.
    pub fn detail(&self) -> String {
        if self.variant.trim().is_empty() {
            self.display()
        } else {
            format!(
                "{} {} ({} · {} · {})",
                self.brand, self.model, self.model_code, self.chipset, self.variant
            )
        }
    }
}

/// El catálogo entero, tal cual en el JSON.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MtkDeviceCatalog {
    pub version: u32,
    /// Guía de curado (cómo se averigua el conjunto "Wipe
    /// data" de un modelo). Documentación, no datos: el
    /// cargador la ignora.
    #[serde(default)]
    pub guide: String,
    pub devices: Vec<MtkDevice>,
}

/// Carga el catálogo embebido. Err con el motivo si el JSON
/// no parsea o la versión no es 1.
pub fn load_embedded() -> Result<MtkDeviceCatalog, String> {
    parse_catalog(EMBEDDED_CATALOG)
}

/// Parsea un catálogo desde su texto JSON. Pura, para poder
/// probarla sin el fichero real.
pub fn parse_catalog(text: &str) -> Result<MtkDeviceCatalog, String> {
    let catalog: MtkDeviceCatalog =
        serde_json::from_str(text).map_err(|error| format!("mtk-devices.json: {error}"))?;
    if catalog.version != 1 {
        return Err(format!(
            "mtk-devices.json: versión {} no soportada (se esperaba 1)",
            catalog.version
        ));
    }
    Ok(catalog)
}

/// Los dispositivos del catálogo embebido. Si el JSON no
/// parsea, catálogo vacío (sin dispositivo seleccionado) en
/// vez de no arrancar: el error queda en el log del
/// llamador.
pub fn embedded_devices() -> Vec<MtkDevice> {
    match load_embedded() {
        Ok(catalog) => catalog.devices,
        Err(_) => Vec::new(),
    }
}

/// Busca un dispositivo por su código de modelo
/// ("SM-A125U1"). La comparación no distingue mayúsculas.
// Búsqueda en el catálogo por modelo: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn find_by_model_code<'a>(devices: &'a [MtkDevice], model_code: &str) -> Option<&'a MtkDevice> {
    let wanted = model_code.trim();
    if wanted.is_empty() {
        return None;
    }
    devices
        .iter()
        .find(|device| device.model_code.eq_ignore_ascii_case(wanted))
}

/// Busca dispositivos por HW code (0x6765). Un equipo sin
/// hw_code válido no coincide con ninguno.
// Búsqueda en el catálogo por HW code: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn find_by_hw_code<'a>(devices: &'a [MtkDevice], hw_code: u16) -> Vec<&'a MtkDevice> {
    devices
        .iter()
        .filter(|device| device.hw_code_u16() == Some(hw_code))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CATALOG: &str = r#"{
        "version": 1,
        "guide": "guía de curado",
        "devices": [
            {
                "brand": "Samsung",
                "model": "Galaxy A12",
                "model_code": "SM-A125U1",
                "chipset": "MTK6765",
                "hw_code": "0x6765",
                "da": "da/oppo_2_MTK_AllInOne_DA.bin",
                "da_alternatives": ["da/xiaomi_9_DA_6765_6785_6768_6873_6885_6853.bin"],
                "preloader": null,
                "emi": null,
                "wipe_data_partitions": null,
                "wipe_data_source": null,
                "notes": "lab"
            },
            {
                "brand": "Samsung",
                "model": "Galaxy A12",
                "model_code": "SM-A125F",
                "chipset": "MTK6765",
                "hw_code": "0x6765",
                "da": "da/oppo_2_MTK_AllInOne_DA.bin",
                "wipe_data_partitions": ["userdata", "cache"],
                "wipe_data_source": "Recovery wipe data en A125FXXU1BUF9",
                "notes": ""
            }
        ]
    }"#;

    #[test]
    fn embedded_catalog_parses_with_all_devices() {
        let catalog = load_embedded().expect("el catálogo embebido debe parsear");
        assert_eq!(catalog.version, 1);
        assert!(
            !catalog.guide.is_empty(),
            "el catálogo debe llevar su guía de curado"
        );
        assert_eq!(catalog.devices.len(), 40);
        let codes: Vec<&str> = catalog
            .devices
            .iter()
            .map(|device| device.model_code.as_str())
            .collect();
        assert!(codes.contains(&"SM-A125U1"));
        assert!(codes.contains(&"SM-A125F"));
        // Entradas pobladas 2026-11-22 con marca/modelo/chipset
        // verificados (Samsung, Xiaomi, Oppo).
        assert!(codes.contains(&"SM-A075F"));
        assert!(codes.contains(&"SM-A155F"));
        assert!(codes.contains(&"SM-M066B"));
        assert!(codes.contains(&"SM-X130"));
        assert!(codes.contains(&"M2003J15SS"));
        assert!(codes.contains(&"M2006J10C"));
        assert!(codes.contains(&"CPH2185"));
        assert!(codes.contains(&"CPH2325"));
        // Códigos de modelo únicos.
        let mut sorted = codes.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), codes.len(), "códigos de modelo duplicados");
        // Variantes conocidas del laboratorio.
        let a125u1 = find_by_model_code(&catalog.devices, "SM-A125U1").unwrap();
        assert_eq!(a125u1.variant, "A125U1UES8CWL1");
        assert_eq!(
            a125u1.detail(),
            "Samsung Galaxy A12 (SM-A125U1 · MTK6765 · A125U1UES8CWL1)"
        );
        let a125f = find_by_model_code(&catalog.devices, "SM-A125F").unwrap();
        assert_eq!(a125f.variant, "A125FXXU1BUF9");
        // Muestras del catálogo poblado: chipset y hw_code
        // coinciden con lo verificado.
        let a07 = find_by_model_code(&catalog.devices, "SM-A075F").unwrap();
        assert_eq!(a07.chipset, "MTK6789");
        assert_eq!(a07.hw_code_u16(), Some(0x6789));
        let m06 = find_by_model_code(&catalog.devices, "SM-M066B").unwrap();
        assert_eq!(m06.chipset, "MTK6835");
        assert_eq!(m06.hw_code_u16(), Some(0x6835));
        let k30u = find_by_model_code(&catalog.devices, "M2006J10C").unwrap();
        assert_eq!(k30u.chipset, "MTK6885");
        assert_eq!(k30u.hw_code_u16(), Some(0x6885));
        // Solo los dos del laboratorio llevan DA catalogada.
        let with_da: Vec<&MtkDevice> = catalog
            .devices
            .iter()
            .filter(|device| device.da.is_some())
            .collect();
        assert_eq!(with_da.len(), 2);
    }

    #[test]
    fn lab_devices_have_no_invented_wipe_set() {
        // DECISIÓN (2026-11-22): Wipe data = solo userdata por
        // ahora; ningún modelo lleva cache/metadata inventados.
        let catalog = load_embedded().expect("el catálogo embebido debe parsear");
        for device in &catalog.devices {
            assert_eq!(
                device.wipe_data_partitions, None,
                "{} lleva un conjunto 'Wipe data' sin confirmar por recovery",
                device.model_code
            );
            assert_eq!(
                device.wipe_data_source, None,
                "{} lleva fuente de conjunto sin confirmar",
                device.model_code
            );
        }
    }

    #[test]
    fn catalog_hw_codes_are_valid_and_cataloged_da_is_known() {
        // Cada entrada lleva un hw_code verificado (el
        // catálogo no admite entradas sin hw_code), y la DA
        // catalogada — solo los dos equipos del laboratorio —
        // debe ser uno de los DA de la tabla de assets (si no,
        // el catálogo apuntaría a un fichero que la
        // herramienta no verifica).
        let catalog = load_embedded().expect("el catálogo embebido debe parsear");
        for device in &catalog.devices {
            assert!(
                device.hw_code_u16().is_some(),
                "{}: hw_code inválido: {:?}",
                device.model_code,
                device.hw_code
            );
            if device.da.is_some() {
                assert!(
                    device.da_asset().is_some(),
                    "{}: DA catalogada desconocida: {:?}",
                    device.model_code,
                    device.da
                );
            }
        }
    }

    #[test]
    fn parse_sample_catalog_and_lookups() {
        let catalog = parse_catalog(SAMPLE_CATALOG).expect("el catálogo de ejemplo debe parsear");
        assert_eq!(catalog.devices.len(), 2);
        let a125u1 = find_by_model_code(&catalog.devices, "sm-a125u1")
            .expect("la búsqueda no distingue mayúsculas");
        assert_eq!(a125u1.chipset, "MTK6765");
        assert_eq!(a125u1.hw_code_u16(), Some(0x6765));
        assert_eq!(a125u1.wipe_data_partitions, None);
        let a125f = find_by_model_code(&catalog.devices, "SM-A125F").unwrap();
        assert_eq!(
            a125f.wipe_data_partitions,
            Some(vec!["userdata".to_string(), "cache".to_string()])
        );
        assert_eq!(
            a125f.wipe_data_source.as_deref(),
            Some("Recovery wipe data en A125FXXU1BUF9")
        );
        assert!(find_by_model_code(&catalog.devices, "SM-XXXX").is_none());
        assert!(find_by_model_code(&catalog.devices, "").is_none());
        assert_eq!(find_by_hw_code(&catalog.devices, 0x6765).len(), 2);
        assert!(find_by_hw_code(&catalog.devices, 0x6789).is_empty());
        assert_eq!(a125u1.display(), "Samsung Galaxy A12 (SM-A125U1 · MTK6765)");
    }

    #[test]
    fn hw_code_parsing_rejects_garbage() {
        let mut device = MtkDevice {
            brand: "X".to_string(),
            model: "Y".to_string(),
            model_code: "Z".to_string(),
            variant: String::new(),
            chipset: "MTK6765".to_string(),
            hw_code: "6765".to_string(),
            da: None,
            da_alternatives: Vec::new(),
            preloader: None,
            emi: None,
            wipe_data_partitions: None,
            wipe_data_source: None,
            notes: String::new(),
        };
        assert_eq!(device.hw_code_u16(), None, "sin prefijo 0x no vale");
        device.hw_code = "0xZZZZ".to_string();
        assert_eq!(device.hw_code_u16(), None);
        device.hw_code = "0X6765".to_string();
        assert_eq!(device.hw_code_u16(), Some(0x6765));
    }

    #[test]
    fn parse_rejects_wrong_version_and_bad_json() {
        assert!(parse_catalog(r#"{"version": 2, "devices": []}"#).is_err());
        assert!(parse_catalog("no es json").is_err());
    }
}
