// assets.rs — assets MTK en disco (modelo zip).
//
// Los 81 binarios (74 DA + 7 payloads Penumbra) los descarga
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

use std::fs;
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
    (
        "da/DA_BR_MT6877.bin",
        1_032_514,
        "0f88ed6f7359bc0d4b3185eac0ba5509e664ea3260e642dd630170fdb35389c8",
    ),
    (
        "da/DA_PL_M6765_HONOR.bin",
        533_442,
        "c298a06e130e90251aade3f6ae7cc6eeedbfa96a6b482a5bb1da34a99550cfdf",
    ),
    (
        "da/DA_PL_M6768_HONOR.bin",
        657_330,
        "00ea348744fcdb87d380aa422bed8628f369a631298f18ba3405af3769c42f01",
    ),
    (
        "da/DA_PL_M6833_HONOR.bin",
        763_968,
        "2e6baf9685be3a5a57075cccc835f0ab6c27d3a3d3afcb55452be10de450231c",
    ),
    (
        "da/MT6739_2.bin",
        410_928,
        "08c62ba3fd3fb4762e7d8bbf3f79c28956ccb733c6f5eac103e30dfe36ef2ce4",
    ),
    (
        "da/MT6761_2.bin",
        587_280,
        "a24bd24106517109d363a3fe7ae9c512bd979fc72f7d8aae603a8d5d94c4ea58",
    ),
    (
        "da/MT6765_2.bin",
        584_896,
        "8855b0a951dc534f570f676ea2981fbf1adc9248c8e424d788ec45fb7dd55e75",
    ),
    (
        "da/MT6765_2_NEW_LOADER.bin",
        588_640,
        "1114f5efa60216c7cf56bec5ef973fe5a6ccb6088dc933c95e692a3eae4cddf9",
    ),
    (
        "da/MT6765_MOTO_G20.bin",
        562_336,
        "15b35ca44c1cae705f1e8ee73cf2760e354567b7ab5d0947719ec02f81b2f8b2",
    ),
    (
        "da/MT6765_Redmi_A3.bin",
        584_784,
        "571b856f43b6d84560fa52135c5ebf68ca931f91e2895eb1f49b2f394b681558",
    ),
    (
        "da/MT6765_XT2229.bin",
        563_008,
        "b75001dec3d72a0592ad5332a8818715448044911726e260cf449801619324b2",
    ),
    (
        "da/MT6765_XT2231.bin",
        584_544,
        "e120cc0dab70e18852cc8f204a66efce2813055887f8727e829251cba1db014f",
    ),
    (
        "da/MT6765_moto_xt2055.bin",
        529_152,
        "ff49d868352ca50652f45283ce2e0943ea51adfd98873c3d9da32bb5d4244c68",
    ),
    (
        "da/MT6768_2.bin",
        635_776,
        "cd9feebfb727ca41ea2e4eaac35a0ac54833d688be250cf085b86957ba00e768",
    ),
    (
        "da/MT6768_2316_p325a.bin",
        634_992,
        "4c35a2bb9fdd922da9e34e726d0fbe648fcfcf5733fc43d9b3c942608cccf9d2",
    ),
    (
        "da/MT6768_2316_p325a_dl_forbidden3.bin",
        635_200,
        "2167ba44a48f0f1c87e2c7eb68414e28e8f71264940b2775a3335ae284373932",
    ),
    (
        "da/MT6768_2404_lamu_dl_forbidden.bin",
        635_216,
        "cabb578c7371c5ee41c3c01215c10c1f82ea4320dc63e2c7ee70930fe7080d25",
    ),
    (
        "da/MT6768_2404_lamu_lite_go_dl_forbidden.bin",
        635_232,
        "e800f12fc4967e1e62685436f99831c62aa3b5ed596be0e275ec748158f28063",
    ),
    (
        "da/MT6768_2_NEW_LOADER.bin",
        640_592,
        "4ca160c831a3201be8a227d1b23f3415f5827bb2fce23a4442331296483867c2",
    ),
    (
        "da/MT6768_A14_lamulg.bin",
        635_232,
        "7a77f6b9d859a13a1827f6e309e479e65aa767e1278e09afc139acc56e82bbff",
    ),
    (
        "da/MT6768_A15_lamu.bin",
        634_224,
        "0afb5e733abf3e2e5824c98a7401edc8585cdca071f2e321d6162912fc28fddd",
    ),
    (
        "da/MT6768_A15_lamu_v1.bin",
        639_072,
        "9c1d1c881551d3d08cdf4aa14b74eaf209fbe81307f0b42b6086f46e995a6e8e",
    ),
    (
        "da/MT6768_A15_lamuc_FORBID_SIGNED.bin",
        639_072,
        "37063f5d5e7c6fd7da22dfaffb473333052553e10de320fe0a9a5e37b3b1cb74",
    ),
    (
        "da/MT6768_Moto_G13_G23_V6.bin",
        637_376,
        "77ae575005f2cde1613fea88a11ed7d92f3170984c1ec566f2586ad847466992",
    ),
    (
        "da/MT6768_PENANG.bin",
        634_032,
        "9aa4516da041960cd166b95bcd18c162fa899db9f2a77ec2b4f9eae90170ae06",
    ),
    (
        "da/MT6768_Redmi_13C.bin",
        634_480,
        "f6d2c91c1fd1966690049ed2bb47d537a0950d4735d0da510e2f07cf0423f16a",
    ),
    (
        "da/MT6768_Redmi_13C_Gale_ENG.bin",
        633_984,
        "df9057675f3557102da78012908a17829397102c5c653b9e81e622a2640848e4",
    ),
    (
        "da/MT6768_Redmi_14C.bin",
        634_352,
        "9d9e0967ff375849822612eaec1b3a410e045d6aab1dd0de29cee1aaa32c4205",
    ),
    (
        "da/MT6768_SLA.bin",
        634_000,
        "4fc43ed51728f1d76992079fd6676cdc4e4df89037a8817633a0ef026f42b1f6",
    ),
    (
        "da/MT6768_USER.bin",
        634_497,
        "5fce44cc54451997159d3fd78564d1ddafdfda02341fedcadeee8780004258a9",
    ),
    (
        "da/MT6768_efuse.bin",
        634_032,
        "b32720d5c83f00028e82e51cbd09244e9dccfd9fdb406406d89f17d5fe2b9a60",
    ),
    (
        "da/MT6768_fogorow.bin",
        599_546,
        "e74dfe815aa1611895fd77850ba4ea0456fe4cd2b568940136fecdc1f0c8ae4e",
    ),
    (
        "da/MT6781_2.bin",
        551_856,
        "ea77d68e0f0314e4f138aa950e7c13654e23ac417504163bbe1d83c074da0d2e",
    ),
    (
        "da/MT6785_2.bin",
        587_040,
        "dd924763e43d750d467d84069ce2a968223de7ff1d6899cf300c28cdd874332e",
    ),
    (
        "da/MT6785_MOTO_G70.bin",
        576_656,
        "d7fcdd47eefe2e82b2e9291c59fac4aaa46b6823ca81ba0e07794d0a6ae00db9",
    ),
    (
        "da/MT6789_0.bin",
        752_712,
        "cdd1ea53ba64af8f38f921f4fcceebab49d77afb9c9516f7e4db316b888b84e8",
    ),
    (
        "da/MT6789_0_dooge.bin",
        732_464,
        "b52138d4a09007ca8e8881c87b6b87bcffcf1505090c8d9e77cc22ec75726fd4",
    ),
    (
        "da/MT6789_2.bin",
        759_848,
        "514c8bb225746d2ffd9c812323ea87c5adea7898a9764df074c0f891546d884a",
    ),
    (
        "da/MT6789_3.bin",
        762_720,
        "e76cae22c56723711e125c2176390035139b4c4b4225d2b1a9e7400b36466cc0",
    ),
    (
        "da/MT6789_REALME.bin",
        759_508,
        "024d01b80a0ef2e50d4dae83ca90f3594c9879586163421d0f2fcb7bd6abb811",
    ),
    (
        "da/MT6789_Xiaomi_Poco_M5_rock_OS1.0.5.0.bin",
        763_396,
        "9fbe2e9a55ddf0d2c9f325814b174e60e5758ee59f44511da4ede1aa6e8ef3f3",
    ),
    (
        "da/MT6789_patched.bin",
        748_312,
        "9e14857ec40a4e94808d068c9652b428615fbd9043e047de23d1664504587fec",
    ),
    (
        "da/MT6789_transsion.bin",
        766_328,
        "9092b7c0bd56b274584681ba9caa369b8a4e91691fba1f0eeac4057c67e30927",
    ),
    (
        "da/MT6833_1.bin",
        765_552,
        "3d3b463eba3a01d7e97d674c9c5ba25aeebc0331d0d5e65db2a42e4d9e23ad91",
    ),
    (
        "da/MT6833_2.bin",
        771_152,
        "fd05df0a1b8f96b137e886bd84e37ccf9749b562353e04ded316caa4f9153d02",
    ),
    (
        "da/MT6835_1.bin",
        874_776,
        "6793c1f6e652770ed17e3344c10fc1cf9cd8496f69aebb07fe0266e907178a48",
    ),
    (
        "da/MT6855.bin",
        969_172,
        "e1c03b04ccfb1440e59088b891a0349164ba30f8e65e10f9bf33cb052a551f0e",
    ),
    (
        "da/MT6855_0.bin",
        949_344,
        "fdc981132b991bf4b5852c9fbe2f00940a0d1093f0c43b6ce52c9dac058e6a0d",
    ),
    (
        "da/MT6877_2.bin",
        1_011_392,
        "df3a278a9207806b97e7ae29162a36fb47dd0ba920f5b64662a184d313c92631",
    ),
    (
        "da/MT6878.bin",
        1_277_812,
        "d31d7740a23d92bc96cf9c942cb3d671d5f51e38dc07ba8a46a1b3c9a109b94e",
    ),
    (
        "da/MT6878_0.bin",
        1_278_540,
        "5db78991c56d997c48185975d00b7561432a09d6083e5aad7e7c6e1c1d9f4ad4",
    ),
    (
        "da/MT6878_1.bin",
        1_264_804,
        "c222a373612bf81a8b8c635ca9ba390b67df02e34f00c5723161c6fe3af045f4",
    ),
    (
        "da/MT6886.bin",
        996_620,
        "628c4ce229c3beeaea98ddbb178a78dc17ee5e6e4149f4d0624b36d394286942",
    ),
    (
        "da/MT6886_Pacman.bin",
        985_068,
        "a6b213c395c01580fb0dfa586580dd793e80b4d54c4d4d56359bfc196c19adcd",
    ),
    (
        "da/MT6886_PacmanPro.bin",
        1_604_204,
        "6faeeb393c8457d607e4d0179cecbff640c553616b2ca199774d17891e40ef3a",
    ),
    (
        "da/MT6893_0.bin",
        802_704,
        "0bc34545b704b160e9998e0523c322a50246399f800e554283b0171be14d0ec7",
    ),
    (
        "da/MT6895_0.bin",
        999_144,
        "88721ba6bd7af9bc7828cec98dcccea632baf9d6774e4926b42380a8bdf11eba",
    ),
    (
        "da/MT6895_2.bin",
        1_009_968,
        "beed6510f3395e43b78d6c228d8a7b8e7b12961256cbf52645cade63ef0e9bd6",
    ),
    (
        "da/MT6897_0.bin",
        1_238_284,
        "31a15125bc587f2a9b985733119f24fbf6458302927972f707b52abee3fff1c9",
    ),
    (
        "da/MT6983_0.bin",
        963_740,
        "cabb2c019186ab955a186e76a143b45b4abdb22cca0a4fa3f6b9a8f9ed37e6dc",
    ),
    (
        "da/MT6983_2.bin",
        964_724,
        "b4b8bcb9c0ea4d28ae393acf64930497505bf40d5a62b1b5c6fa6c495f7c6f97",
    ),
    (
        "da/MTK_AllInOne_DA.bin",
        1_285_108,
        "6aa3e9796f27bf2ac7a15c217e3de0f87b301f10d32cb1cf7c9094c3dd44d218",
    ),
    (
        "da/MTK_AllInOne_DA_MDC_Optima.bin",
        4_415_908,
        "6149cbc869100d9c3c0a1eda7dcce2fbdddbaf2b8305681a1b10ae1be2a7b7c7",
    ),
    (
        "da/MTK_AllInOne_DA_v3.3001_2021-05-09.bin",
        18_258_268,
        "66d9e1c1263a9de49513e36bb87bbf1349283bc33a5f1ff3e7f4697a597f95fa",
    ),
    (
        "da/MTK_AllInOne_DA_v3.3001_2022-10-04_35soc.bin",
        18_555_332,
        "74b39ffd53842ceb70825cfa97a510cac2d95714f56d8cc22fdc2df8e246f740",
    ),
    (
        "da/MTK_AllInOne_DA_v3.3001_2022-10-04_35soc_CRYPTO20.bin",
        18_555_332,
        "271ab2a1768073ce2b8089e47e12aa7801e42bc0995d172833e2689ce5d2fc68",
    ),
    (
        "da/MTK_AllInOne_DA_v3.3001_2022-10-04_35soc_Motorola.bin",
        18_621_596,
        "eb9e016b8f6da1c0a22ae9c7d5760ac2728a1cdc2f44747141dc862cf3300f3d",
    ),
    (
        "da/MTK_AllInOne_DA_v3.3001_2022-10-04_7soc_CRYPTO20.bin",
        2_195_360,
        "cbf92dba6709dd3dc182f9ed02e3ce6922d62f1c76cb989f757504e5af140e89",
    ),
    (
        "da/MTK_AllInOne_DA_v3.3001_2022-10-04_7soc_Motorola.bin",
        2_195_360,
        "4ec8670cadf5954ea528ab089615abe07921b632b761457ece5df9cbeabc20ff",
    ),
    (
        "da/MTK_AllInOne_DA_v3.3001_2024-01-05.bin",
        8_920_648,
        "a6fe364b674b9373ae606effaf25ba7cb397f857bb2941ff036fd455ebd7d286",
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

/// Entrada de la tabla por ruta relativa (`da/<nombre>` o
/// `<nombre>`), para verificar un DA suelto del paso 3 del
/// selector cuando está en la tabla. None si no está.
pub fn asset_entry_for_rel(rel: &str) -> Option<(&'static str, u64, &'static str)> {
    ASSET_FILES
        .iter()
        .find(|(name, _, _)| *name == rel)
        .copied()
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

/// Estado de un asset tras verificarlo en disco (tamaño +
/// SHA-256 contra la tabla).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetStatus {
    /// Tamaño y SHA-256 coinciden con la tabla.
    Ok,
    /// No está en ninguna carpeta base.
    Missing,
    /// Existe, pero su tamaño no coincide con la tabla.
    SizeMismatch,
    /// El tamaño coincide, pero el SHA-256 no: cambiado o
    /// corrupto.
    HashMismatch,
    /// No se pudo leer (permiso, error de E/S...).
    ReadError,
}

impl AssetStatus {
    /// Etiqueta corta para el informe (consola y GUI).
    pub fn label(&self) -> &'static str {
        match self {
            AssetStatus::Ok => "OK",
            AssetStatus::Missing => "FALTA",
            AssetStatus::SizeMismatch => "TAMAÑO DISTINTO",
            AssetStatus::HashMismatch => "HASH DISTINTO",
            AssetStatus::ReadError => "ERROR DE LECTURA",
        }
    }
}

/// Resultado de verificar un asset: su entrada de la tabla,
/// el estado y el detalle (ruta donde se encontró, tamaño
/// real, hash real o motivo del error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetCheck {
    /// Ruta relativa en mtk-da/ (la de la tabla).
    pub rel: &'static str,
    /// Tamaño esperado en bytes (el de la tabla).
    pub expected_size: u64,
    /// Estado tras la verificación.
    pub status: AssetStatus,
    /// Detalle legible: ruta encontrada, tamaño/hash real o
    /// motivo del error.
    pub detail: String,
}

impl AssetCheck {
    /// Una línea del informe: "OK da/...: <ruta>" o el
    /// problema con su detalle.
    pub fn line(&self) -> String {
        format!("{} {}: {}", self.status.label(), self.rel, self.detail)
    }

    /// True si tamaño y SHA-256 coinciden con la tabla.
    pub fn is_ok(&self) -> bool {
        self.status == AssetStatus::Ok
    }
}

/// Informe de verificar todos los assets: un resultado por
/// entrada de la tabla, en el mismo orden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetVerificationReport {
    /// Un resultado por entrada de la tabla verificada.
    pub checks: Vec<AssetCheck>,
}

impl AssetVerificationReport {
    /// Número de assets verificados (entradas de la tabla).
    pub fn total(&self) -> usize {
        self.checks.len()
    }

    /// Cuántos pasaron la verificación (tamaño + SHA-256).
    pub fn ok_count(&self) -> usize {
        self.checks.iter().filter(|check| check.is_ok()).count()
    }

    /// Cuántos hay en cada estado que no es Ok.
    pub fn count_by_status(&self, status: AssetStatus) -> usize {
        self.checks
            .iter()
            .filter(|check| check.status == status)
            .count()
    }

    /// True si todos los assets pasaron la verificación.
    /// (La usan los tests; la consola y la GUI se bastan con
    /// `problems()` + `summary_line()`.)
    #[allow(dead_code)]
    pub fn is_ok(&self) -> bool {
        self.checks.iter().all(|check| check.is_ok())
    }

    /// Los assets con problema, en el orden de la tabla.
    pub fn problems(&self) -> Vec<&AssetCheck> {
        self.checks
            .iter()
            .filter(|check| !check.is_ok())
            .collect()
    }

    /// Resumen en una línea, p. ej. "81 assets: 81
    /// correctos" o "81 assets: 78 correctos, 2 faltan, 1
    /// con hash distinto".
    pub fn summary_line(&self) -> String {
        let total = self.total();
        let ok = self.ok_count();
        let mut summary = format!("{total} assets: {ok} correctos");
        let missing = self.count_by_status(AssetStatus::Missing);
        if missing > 0 {
            summary.push_str(&format!(", {missing} faltan"));
        }
        let size = self.count_by_status(AssetStatus::SizeMismatch);
        if size > 0 {
            summary.push_str(&format!(", {size} con tamaño distinto"));
        }
        let hash = self.count_by_status(AssetStatus::HashMismatch);
        if hash > 0 {
            summary.push_str(&format!(", {hash} con hash distinto"));
        }
        let errors = self.count_by_status(AssetStatus::ReadError);
        if errors > 0 {
            summary.push_str(&format!(", {errors} con error de lectura"));
        }
        summary
    }
}

/// Verifica un asset en las carpetas base, en orden: la
/// primera donde exista y pase tamaño + SHA-256 vale (igual
/// que `resolve_in`). Si ninguna sirve, el problema de la
/// primera base donde se encontró el fichero; si no está en
/// ninguna, Falta.
fn verify_one_asset(
    dirs: &[PathBuf],
    rel: &'static str,
    expected_size: u64,
    expected_sha256: &str,
) -> AssetCheck {
    let mut first_problem: Option<AssetCheck> = None;
    for base in dirs {
        let path = base.join(rel);
        let meta = match fs::metadata(&path) {
            Ok(meta) => meta,
            // No está en esta base: se sigue con la siguiente.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                let check = AssetCheck {
                    rel,
                    expected_size,
                    status: AssetStatus::ReadError,
                    detail: format!("{}: {error}", path.display()),
                };
                if first_problem.is_none() {
                    first_problem = Some(check);
                }
                continue;
            }
        };
        if meta.len() != expected_size {
            let check = AssetCheck {
                rel,
                expected_size,
                status: AssetStatus::SizeMismatch,
                detail: format!(
                    "tamaño {} (esperado {expected_size}) en {}",
                    meta.len(),
                    path.display()
                ),
            };
            if first_problem.is_none() {
                first_problem = Some(check);
            }
            continue;
        }
        match crate::core::assets::sha256_hex_file(&path) {
            Ok(actual) if actual == expected_sha256 => {
                return AssetCheck {
                    rel,
                    expected_size,
                    status: AssetStatus::Ok,
                    detail: path.display().to_string(),
                };
            }
            Ok(actual) => {
                let check = AssetCheck {
                    rel,
                    expected_size,
                    status: AssetStatus::HashMismatch,
                    detail: format!(
                        "SHA-256 {actual} (esperado {expected_sha256}) en {}",
                        path.display()
                    ),
                };
                if first_problem.is_none() {
                    first_problem = Some(check);
                }
                continue;
            }
            Err(error) => {
                let check = AssetCheck {
                    rel,
                    expected_size,
                    status: AssetStatus::ReadError,
                    detail: format!("{}: {error}", path.display()),
                };
                if first_problem.is_none() {
                    first_problem = Some(check);
                }
                continue;
            }
        }
    }
    first_problem.unwrap_or(AssetCheck {
        rel,
        expected_size,
        status: AssetStatus::Missing,
        detail: "no encontrado en las carpetas mtk-da".to_string(),
    })
}

/// Verifica TODA la tabla de assets (las 81 entradas, no
/// solo las 11 variantes del enum) en las carpetas base y la
/// tabla dadas. Pura y testeable: los tests la llaman con
/// carpetas temporales y una tabla pequeña; el uso real pasa
/// por `verify_all_assets()`.
pub fn verify_all_assets_in(
    dirs: &[PathBuf],
    table: &[(&'static str, u64, &'static str)],
) -> AssetVerificationReport {
    let checks = table
        .iter()
        .map(|(rel, size, sha256)| verify_one_asset(dirs, rel, *size, sha256))
        .collect();
    AssetVerificationReport { checks }
}

/// Verifica TODA la tabla de assets MTK DA en disco (tamaño
/// + SHA-256 contra `ASSET_FILES`). Solo bajo demanda: no se
/// llama al arrancar, hashear 81 ficheros (~150 MB) en cada
/// inicio es demasiado lento. La consola y el panel DA la
/// lanzan cuando el usuario la pide.
pub fn verify_all_assets() -> AssetVerificationReport {
    verify_all_assets_in(&asset_dirs(), ASSET_FILES)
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
        // 81 entradas, rutas únicas, tamaños > 0 y hashes de
        // 64 hex en minúsculas.
        assert_eq!(ASSET_FILES.len(), 81);
        let mut rels: Vec<&str> = ASSET_FILES.iter().map(|(rel, _, _)| *rel).collect();
        rels.sort_unstable();
        rels.dedup();
        assert_eq!(rels.len(), 81);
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

    // "abc": SHA-256 ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad.
    const ABC_SHA256: &str =
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    // "xyz": SHA-256 3608bca1e44ea6c4d268eb6db02260269892c0b42b86bbfe7e906a9e3f8217.
    const XYZ_SHA256: &str =
        "3608bca1e44ea6c4d268eb6db02260269892c0b42b86bbfe7e906a9e3f8217";

    fn verify_test_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aleja-tool-test-verify-assets-{name}-{}",
            std::process::id()
        ))
    }

    fn write_verify_file(dir: &std::path::Path, rel: &str, content: &[u8]) -> PathBuf {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, content).unwrap();
        path
    }

    /// Tabla de prueba con un asset de cada estado: ok, uno
    /// que falta, uno con tamaño distinto y uno con hash
    /// distinto.
    const TEST_TABLE: &[(&str, u64, &str)] = &[
        ("da/ok.bin", 3, ABC_SHA256),
        ("da/missing.bin", 3, ABC_SHA256),
        ("da/size.bin", 4, ABC_SHA256),
        ("da/hash.bin", 3, XYZ_SHA256),
    ];

    #[test]
    fn verify_all_assets_in_reports_each_status() {
        let dir = verify_test_dir("each-status");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_verify_file(&dir, "da/ok.bin", b"abc");
        // missing.bin no se crea a propósito.
        write_verify_file(&dir, "da/size.bin", b"abc");
        write_verify_file(&dir, "da/hash.bin", b"abc");
        let dirs = vec![dir.clone()];
        let report = verify_all_assets_in(&dirs, TEST_TABLE);
        assert_eq!(report.total(), 4);
        assert_eq!(report.ok_count(), 1);
        assert!(report.checks[0].is_ok());
        assert_eq!(report.checks[0].status, AssetStatus::Ok);
        assert_eq!(report.checks[1].status, AssetStatus::Missing);
        assert_eq!(report.checks[2].status, AssetStatus::SizeMismatch);
        assert_eq!(report.checks[3].status, AssetStatus::HashMismatch);
        // El detalle dice el motivo: tamaño real y hash real.
        assert!(report.checks[2].detail.contains("3 (esperado 4)"));
        assert!(report.checks[3].detail.contains(ABC_SHA256));
        assert!(report.checks[3].detail.contains(XYZ_SHA256));
        // Resumen: 1 correcto y un problema de cada clase.
        assert_eq!(report.problems().len(), 3);
        assert!(!report.is_ok());
        assert_eq!(
            report.summary_line(),
            "4 assets: 1 correctos, 1 faltan, 1 con tamaño distinto, 1 con hash distinto"
        );
        // Las líneas del informe nombran el asset y su estado.
        assert!(report.checks[0].line().starts_with("OK da/ok.bin: "));
        assert!(report.checks[1].line().starts_with("FALTA da/missing.bin: "));
        assert!(report.checks[2]
            .line()
            .starts_with("TAMAÑO DISTINTO da/size.bin: "));
        assert!(report.checks[3]
            .line()
            .starts_with("HASH DISTINTO da/hash.bin: "));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_all_assets_in_falls_back_to_second_base() {
        let first = verify_test_dir("fallback-first");
        let second = verify_test_dir("fallback-second");
        for dir in [&first, &second] {
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
        }
        // En la primera base el fichero está corrupto (hash
        // distinto) y en la segunda está bien: vale la segunda,
        // igual que resolve_in.
        write_verify_file(&first, "da/ok.bin", b"xyz");
        write_verify_file(&second, "da/ok.bin", b"abc");
        let dirs = vec![first.clone(), second.clone()];
        let report = verify_all_assets_in(&dirs, &[("da/ok.bin", 3, ABC_SHA256)]);
        assert!(report.is_ok());
        assert_eq!(report.checks[0].status, AssetStatus::Ok);
        assert!(report.checks[0].detail.contains(&second.display().to_string()));
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn verify_all_assets_in_missing_when_no_base_has_it() {
        let dir = verify_test_dir("all-missing");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dirs = vec![dir.clone()];
        let report = verify_all_assets_in(&dirs, &[("da/nope.bin", 3, ABC_SHA256)]);
        assert_eq!(report.checks[0].status, AssetStatus::Missing);
        assert_eq!(report.summary_line(), "1 assets: 0 correctos, 1 faltan");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_all_assets_checks_the_real_table() {
        // La tabla completa contra los ficheros reales de
        // assets/mtk-da/: las 81 entradas deben pasar (es el
        // mismo chequeo que
        // resolve_asset_checks_real_files_against_the_table,
        // pero por el camino que usan la consola y la GUI).
        // Como ese test, resuelve contra la raíz del repo en
        // tiempo de compilación: el binario de test vive en
        // target/debug/build/.../out y asset_dirs() no llega
        // a la raíz desde ahí.
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let base = manifest.join("assets").join("mtk-da");
        assert!(
            base.is_dir(),
            "assets/mtk-da no existe: build.rs debería haberlo descargado"
        );
        let report = verify_all_assets_in(&[base], ASSET_FILES);
        assert_eq!(report.total(), 81);
        assert!(report.is_ok(), "{}", report.summary_line());
        assert_eq!(report.summary_line(), "81 assets: 81 correctos");
    }
}
