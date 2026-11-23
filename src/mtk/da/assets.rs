// assets.rs — assets MTK en disco (modelo zip).
//
// Los 11 binarios (4 DA + 7 payloads Penumbra) los descarga
// build.rs del repo público mtk-assets (si faltan en
// assets/mtk-da/) y aquí ya NO se incrustan en el .exe: viajan
// en el zip junto a él (aleja-tool.exe + mtk-da/) y se
// resuelven en disco con verificación de tamaño + SHA-256
// contra la tabla de abajo (los hashes verificados en
// 2026-11-21, los mismos de build.rs). Si un fichero falta o
// está cambiado/corrupto, la resolución falla con un error
// que dice qué fichero y dónde se buscó: hay que volver a
// descomprimir el zip o recompilar para que build.rs los
// vuelva a bajar. Nada se extrae, no hay carpetas caché.
//
// La DA por defecto es la MTK_DA_V5 (MTK_DA_V5.bin): 50
// entradas, la cobertura más amplia de los 4 DA del paquete.
// La AllInOne de Oppo solo trae MT6779 y era un mal valor por
// defecto. Las rutas de las extensiones da_x.bin y
// da_xml.bin las pide el panel DA (con validación en el
// host, sin USB: la tabla PTRT en da_x y el contenedor v6
// en da_xml); el extloader sigue sin pedirlo ningún panel.

use std::path::PathBuf;

use super::extensions::{EXT_BINARY_XFLASH_FILE, EXT_BINARY_XML_FILE};
use crate::core::assets::{bundled_dirs, resolve_in};

/// (ruta relativa en mtk-da/, tamaño en bytes, SHA-256 en
/// minúsculas). Los hashes son los verificados en 2026-11-21
/// (ver README del repo mtk-assets y build.rs): si un fichero
/// cambia, hay que actualizar su hash aquí y en build.rs; si
/// no, la resolución lo rechaza.
pub const ASSET_FILES: &[(&str, u64, &str)] = &[
    (
        "da/MTK_DA_V5.bin",
        22_483_280,
        "aef234190ccb8145d2e3b8459741e9adb70f2caa8481aa216c1b25152afaca1f",
    ),
    (
        "da/MTK_DA_V6.bin",
        9_905_212,
        "96471e726fe2df28a2f16f73c1ed0dc0029aaa85e0fee55bfcd842712774c911",
    ),
    (
        "da/oppo_2_MTK_AllInOne_DA.bin",
        546_508,
        "4464c61ed2d2222a538a14a5eb09ca73ca36dbe6eeb6bfff28b924d6a72881f0",
    ),
    (
        "da/xiaomi_9_DA_6765_6785_6768_6873_6885_6853.bin",
        3_866_852,
        "7404e6f1930b09f19a8afce94d7226dc9d13e392249fc68848ab56d3afd30ca9",
    ),
    (
        "payloads/da_x.bin",
        31_500,
        "d0c8c9c736d94cc86cbfa50f584a6a05b0ef4126c053ea8fd4c8e980dcedc239",
    ),
    (
        "payloads/da_xml.bin",
        111_916,
        "a33dff65aeba7434415284dd45c84ea283a60bbe6c874516bc035bf634ec3aa1",
    ),
    (
        "payloads/extloader_v5.bin",
        66,
        "c49ef064673887fe0cebd6a2980db9b5dea0161beb1e297662a0d50afbebe846",
    ),
    (
        "payloads/extloader_v6.bin",
        3_832,
        "8e9e7649f610461d8167feed2c3542d590698c73eac3eb5d5db67f7d57f28043",
    ),
    (
        "payloads/brom_defuse.bin",
        878,
        "bb71a9fd9ab62acf3ca5b51b620087d5f5bce675278f038bc877df25f102f47e",
    ),
    (
        "payloads/hakujoudai.bin",
        29_492,
        "b9f92f6f65f16fcd2a51d2d184c550a5593f7e1c3348297ae9c4e81cdda813d2",
    ),
    (
        "payloads/sla_xml.bin",
        232,
        "de003cf9125c9026c52d6c598d2ab007c48bca326f56a10c73ed5423fc5095df",
    ),
];

/// Nombre de DA que se pedía antes de existir la carpeta
/// mtk-da: el valor por defecto de los campos de ruta cuando
/// la resolución falla (o no hay carpeta que sirva).
pub const LEGACY_DEFAULT_DA_FILE: &str = "MTK_AllInOne_DA.bin";

/// Un asset MTK: la llave para pedir su ruta en disco con
/// `asset_path` / `resolve_asset`. El DA por defecto es
/// OppoAllInOneDa; DaX y DaXml son los valores por defecto
/// de los campos de extensión del panel DA; el resto es la
/// API para cablear las demás rutas cuando se haga
/// (XFlash/XML solo arrancan sus extensiones con el binario
/// ya cargado por load_from_file).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MtkAsset {
    /// DA XFlash V5 (MTK_DA_V5.bin).
    DaV5,
    /// DA XML V6 (MTK_DA_V6.bin).
    DaV6,
    /// AllInOne DA de Oppo (solo MT6779: no usar como DA por
    /// defecto ni para el A125U1).
    OppoAllInOneDa,
    /// AllInOne DA de Xiaomi (6765/6785/6768/6873/6885/6853).
    XiaomiAllInOneDa,
    /// Extensión SEJ XFlash (da_x.bin).
    DaX,
    /// Extensión SEJ XML (da_xml.bin).
    DaXml,
    /// Extloader V5 (extloader_v5.bin).
    ExtloaderV5,
    /// Extloader V6 (extloader_v6.bin).
    ExtloaderV6,
    /// Payload BROM (brom_defuse.bin).
    BromDefuse,
    /// Payload XML (hakujoudai.bin).
    Hakujoudai,
    /// Payload XML (sla_xml.bin).
    SlaXml,
}

impl MtkAsset {
    /// Nombre del asset en la carpeta mtk-da/ (con
    /// subcarpeta, como en el repo mtk-assets).
    pub fn rel_path(&self) -> &'static str {
        match self {
            MtkAsset::DaV5 => "da/MTK_DA_V5.bin",
            MtkAsset::DaV6 => "da/MTK_DA_V6.bin",
            MtkAsset::OppoAllInOneDa => "da/oppo_2_MTK_AllInOne_DA.bin",
            MtkAsset::XiaomiAllInOneDa => {
                "da/xiaomi_9_DA_6765_6785_6768_6873_6885_6853.bin"
            }
            MtkAsset::DaX => "payloads/da_x.bin",
            MtkAsset::DaXml => "payloads/da_xml.bin",
            MtkAsset::ExtloaderV5 => "payloads/extloader_v5.bin",
            MtkAsset::ExtloaderV6 => "payloads/extloader_v6.bin",
            MtkAsset::BromDefuse => "payloads/brom_defuse.bin",
            MtkAsset::Hakujoudai => "payloads/hakujoudai.bin",
            MtkAsset::SlaXml => "payloads/sla_xml.bin",
        }
    }

    /// Entrada de la tabla (ruta, tamaño, SHA-256) del asset.
    /// None si la variante no está en la tabla (no debería
    /// pasar: el test `asset_table_is_sane` lo cubre).
    fn entry(&self) -> Option<(&'static str, u64, &'static str)> {
        let rel = self.rel_path();
        ASSET_FILES
            .iter()
            .find(|(name, _, _)| *name == rel)
            .copied()
    }
}

/// Carpetas base donde buscar `mtk-da/`: junto al .exe
/// primero (el layout del zip) y luego `assets/mtk-da/` del
/// repo (para correr el .exe compilado por cargo).
pub fn asset_dirs() -> Vec<PathBuf> {
    bundled_dirs("mtk-da")
}

/// Resuelve un asset en disco, verificando tamaño + SHA-256.
/// Err con el fichero y los sitios probados si falta o no
/// coincide.
pub fn resolve_asset(asset: MtkAsset) -> Result<PathBuf, String> {
    let Some((rel, size, sha256)) = asset.entry() else {
        return Err(format!(
            "{} sin entrada en la tabla de assets MTK",
            asset.rel_path()
        ));
    };
    resolve_in(&asset_dirs(), rel, size, sha256)
}

/// Ruta en disco de un asset, o None si no se pudo resolver
/// (el llamador usa su propio fichero o avisa).
pub fn asset_path(asset: MtkAsset) -> Option<PathBuf> {
    resolve_asset(asset).ok()
}

/// Estado de una ruta por defecto: fichero real en disco, o
/// solo el nombre de fallback (que no existe en disco). La
/// GUI y la consola deben mostrar el fallback con aviso, no
/// presentarlo como un fichero seleccionado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultAssetPath {
    /// El asset resolvió en disco: ruta real del fichero.
    Found(PathBuf),
    /// No resolvió: queda el nombre histórico, que no existe
    /// en disco.
    Missing(&'static str),
}

/// Clasifica una ruta por defecto a partir de lo resuelto en
/// disco. Pura, para poder probarla sin los assets reales.
pub fn classify_default_path(
    resolved: Option<PathBuf>,
    fallback: &'static str,
) -> DefaultAssetPath {
    match resolved {
        Some(path) => DefaultAssetPath::Found(path),
        None => DefaultAssetPath::Missing(fallback),
    }
}

/// Estado de la ruta por defecto del fichero DA.
pub fn default_da_status() -> DefaultAssetPath {
    classify_default_path(
        asset_path(MtkAsset::DaV5),
        LEGACY_DEFAULT_DA_FILE,
    )
}

/// Estado de la ruta por defecto de la extensión XFlash.
pub fn default_da_x_status() -> DefaultAssetPath {
    classify_default_path(asset_path(MtkAsset::DaX), EXT_BINARY_XFLASH_FILE)
}

/// Estado de la ruta por defecto de la extensión XML.
pub fn default_da_xml_status() -> DefaultAssetPath {
    classify_default_path(asset_path(MtkAsset::DaXml), EXT_BINARY_XML_FILE)
}

/// Ruta por defecto del fichero DA para los paneles y el menú
/// de consola: la MTK_DA_V5 en disco (mtk-da/ junto al .exe o
/// assets/mtk-da/ del repo): 50 entradas, la cobertura más
/// amplia de los 4 DA del paquete. La AllInOne de Oppo solo
/// trae MT6779 y era un mal valor por defecto. Si no se
/// encuentra, el nombre histórico ("MTK_AllInOne_DA.bin"),
/// para que el usuario pueda poner su propio fichero a mano
/// como antes. Ese nombre NO existe en disco: quien lo muestre
/// debe avisar (ver `default_da_status()`). En cualquier caso,
/// la cadena DA ya no depende solo de esta ruta: si no cubre
/// el chip, se busca solo otro DA (ver select_da_for_hw_code).
pub fn default_da_path() -> String {
    match default_da_status() {
        DefaultAssetPath::Found(path) => path.to_string_lossy().into_owned(),
        DefaultAssetPath::Missing(name) => name.to_string(),
    }
}

/// Ruta por defecto de la extensión XFlash (da_x.bin) para el
/// panel DA: payloads/da_x.bin en disco (mtk-da/ junto al
/// .exe o assets/mtk-da/ del repo). Si no se encuentra, el
/// nombre del fichero, para que el usuario pueda poner su
/// propio fichero a mano como antes. Ese nombre NO existe en
/// disco: quien lo muestre debe avisar (ver
/// `default_da_x_status()`).
pub fn default_da_x_path() -> String {
    match default_da_x_status() {
        DefaultAssetPath::Found(path) => path.to_string_lossy().into_owned(),
        DefaultAssetPath::Missing(name) => name.to_string(),
    }
}

/// Ruta por defecto de la extensión XML (da_xml.bin) para el
/// panel DA: payloads/da_xml.bin en disco (mtk-da/ junto al
/// .exe o assets/mtk-da/ del repo). Si no se encuentra, el
/// nombre del fichero, para que el usuario pueda poner su
/// propio fichero a mano como antes. Ese nombre NO existe en
/// disco: quien lo muestre debe avisar (ver
/// `default_da_xml_status()`).
pub fn default_da_xml_path() -> String {
    match default_da_xml_status() {
        DefaultAssetPath::Found(path) => path.to_string_lossy().into_owned(),
        DefaultAssetPath::Missing(name) => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_table_is_sane() {
        // 11 entradas, rutas únicas, tamaños > 0 y hashes de
        // 64 hex en minúsculas.
        assert_eq!(ASSET_FILES.len(), 11);
        let mut rels: Vec<&str> = ASSET_FILES.iter().map(|(rel, _, _)| *rel).collect();
        rels.sort_unstable();
        rels.dedup();
        assert_eq!(rels.len(), 11);
        for (rel, size, sha256) in ASSET_FILES {
            assert!(*size > 0, "{rel} sin tamaño");
            assert_eq!(sha256.len(), 64, "{rel} sin hash de 64 hex");
            assert!(
                sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "{rel} con hash no-hex o en mayúsculas"
            );
        }
        // Cada variante del enum tiene entrada en la tabla.
        for asset in [
            MtkAsset::DaV5,
            MtkAsset::DaV6,
            MtkAsset::OppoAllInOneDa,
            MtkAsset::XiaomiAllInOneDa,
            MtkAsset::DaX,
            MtkAsset::DaXml,
            MtkAsset::ExtloaderV5,
            MtkAsset::ExtloaderV6,
            MtkAsset::BromDefuse,
            MtkAsset::Hakujoudai,
            MtkAsset::SlaXml,
        ] {
            assert!(asset.entry().is_some(), "{asset:?} sin entrada en la tabla");
        }
    }

    #[test]
    fn resolve_asset_checks_real_files_against_the_table() {
        // La tabla contra los ficheros reales que build.rs
        // descarga en assets/mtk-da/: si un hash de la tabla
        // está mal, este test lo caza. No usa el fallback por
        // ruta del .exe (eso lo prueban los tests de
        // core::assets con carpetas temporales explícitas);
        // resuelve contra la raíz del repo en tiempo de
        // compilación.
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let base = manifest.join("assets").join("mtk-da");
        assert!(
            base.is_dir(),
            "assets/mtk-da no existe: build.rs debería haberlo descargado"
        );
        for (rel, size, sha256) in ASSET_FILES {
            let path = base.join(rel);
            assert!(path.is_file(), "{rel} no está en assets/mtk-da");
            crate::core::assets::verify_file(&path, *size, sha256)
                .unwrap_or_else(|error| panic!("{rel}: {error}"));
        }
    }

    #[test]
    fn default_da_path_is_the_mtk_da_v5() {
        let path = default_da_path();
        assert!(
            path.ends_with("MTK_DA_V5.bin"),
            "el DA por defecto no es la MTK_DA_V5: {path}"
        );
        assert!(std::path::Path::new(&path).is_file());
    }

    #[test]
    fn default_da_x_path_is_da_x() {
        let path = default_da_x_path();
        assert!(
            path.ends_with("da_x.bin"),
            "la extensión XFlash por defecto no es da_x.bin: {path}"
        );
        assert!(std::path::Path::new(&path).is_file());
    }

    #[test]
    fn default_da_xml_path_is_da_xml() {
        let path = default_da_xml_path();
        assert!(
            path.ends_with("da_xml.bin"),
            "la extensión XML por defecto no es da_xml.bin: {path}"
        );
        assert!(std::path::Path::new(&path).is_file());
    }

    #[test]
    fn classify_default_path_found_and_missing() {
        // Resuelto: la ruta real, tal cual.
        let dir = std::env::temp_dir().join(format!(
            "aleja-tool-test-default-path-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("da_x.bin");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            classify_default_path(Some(file.clone()), "da_x.bin"),
            DefaultAssetPath::Found(file)
        );
        // Sin resolver: el nombre de fallback, marcado como
        // inexistente (no se presenta como fichero).
        assert_eq!(
            classify_default_path(None, "da_x.bin"),
            DefaultAssetPath::Missing("da_x.bin")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
