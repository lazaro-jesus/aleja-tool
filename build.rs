// build.rs — platform-tools y assets MTK en disco (modelo zip).
//
// ALEJA Tool ejecuta ADB y Fastboot mediante platform-tools. Los 4
// ficheros (adb.exe + fastboot.exe + AdbWinApi.dll +
// AdbWinUsbApi.dll) ya NO van embebidos en el .exe: en runtime se
// resuelven desde disco — `platform-tools/` junto al .exe (el zip
// de distribución) o `assets/platform-tools/` en el repo — por
// presencia (ver src/adb/assets.rs): existen y no están vacíos,
// sin verificar tamaño ni SHA-256 — la fuente es siempre el
// sitio oficial y el zip "latest" cambia de versión; un zip
// corrupto lo caza su propio CRC al descomprimir.
//
// Este build.rs descarga el zip OFICIAL de Google solo si los 4
// ficheros no están ya en assets/platform-tools/ (con marcador
// `.ok`): en un clon fresco descarga una vez (~8 MB) y en las
// compilaciones siguientes no toca la red. Los binarios NO se
// suben a GitHub (assets/platform-tools/ está en .gitignore):
// quien compile desde el repo los descarga aquí mismo.
//
// Descarga con `curl` (Linux y Windows 10+, donde curl.exe viene
// con el sistema); en Windows, si curl falla, se prueba con
// PowerShell (Invoke-WebRequest). Extracción con `unzip`
// (Linux; si falta, python3 -m zipfile) o Expand-Archive
// (PowerShell, Windows). Si todo falla, el build se detiene con
// un mensaje claro: descargar el zip a mano y poner los 4
// ficheros en assets/platform-tools/.
//
// Licencia (una frase, ver README): adb/fastboot son componentes
// Apache 2.0 del AOSP; los términos del SDK (§3.4) prohíben
// redistribuir el SDK, pero §3.5 remite los componentes open
// source a su propia licencia.
//
// Además descarga los assets MTK (Download Agents y payloads
// Penumbra) desde el repo público mtk-assets, con verificación
// de tamaño + SHA-256 por fichero (esa sí se mantiene: son
// binarios propios con hash fijado): solo si faltan o si el
// SHA-256 no coincide, una vez por fichero, en assets/mtk-da/
// (también en .gitignore).
// Cada fichero tiene su SHA-256 fijado aquí: si un fichero
// cambia en el repo, el build falla con un mensaje claro en
// vez de usar un binario distinto sin avisar. Para actualizar
// un fichero hay que subirlo al repo Y actualizar su hash aquí.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PLATFORM_TOOLS_URL: &str =
    "https://dl.google.com/android/repository/platform-tools-latest-windows.zip";

/// Los 4 ficheros que se embeben (nombres dentro del zip, bajo
/// platform-tools/). adb.exe y fastboot.exe solo necesitan
/// AdbWinApi.dll al lado (verificado con objdump: ningún otro
/// DLL propio; AdbWinUsbApi.dll la carga AdbWinApi.dll para
/// los dispositivos WinUSB).
const EMBEDDED_FILES: &[&str] = &[
    "adb.exe",
    "fastboot.exe",
    "AdbWinApi.dll",
    "AdbWinUsbApi.dll",
];

fn main() {
    // Sin esto, Cargo no vuelve a correr el build.rs aunque
    // desaparezcan los ficheros embebidos: el fingerprint solo
    // mira el build.rs y lo declarado aquí. Con la carpeta
    // declarada, borrar o cambiar assets/platform-tools/
    // vuelve a disparar la descarga.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/platform-tools");
    println!("cargo:rerun-if-changed=assets/mtk-da");
    println!("cargo:rerun-if-changed=assets/aleja-icon.ico");
    let target_os =
        std::env::var("CARGO_CFG_TARGET_OS").expect("Cargo provides CARGO_CFG_TARGET_OS");
    if target_os == "windows" {
        let mut resource = winres::WindowsResource::new();
        resource.set_icon("assets/aleja-icon.ico");
        resource
            .compile()
            .unwrap_or_else(|error| panic!("build.rs: no se pudo incorporar el icono: {error}"));
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dir = manifest_dir.join("assets").join("platform-tools");
    let marker = dir.join(".ok");

    if !embedded_ready(&dir, &marker) {
        if let Err(error) = ensure_platform_tools(&dir, &marker) {
            panic!(
                "build.rs: no se pudo preparar platform-tools embebido: {error}\n\
                 Descarga el zip oficial a mano y extrae estos 4 ficheros en {}:\n\
                 {}\n\
                 URL: {PLATFORM_TOOLS_URL}",
                dir.display(),
                EMBEDDED_FILES.join(", "),
            );
        }
    }

    let mtk_dir = manifest_dir.join("assets").join("mtk-da");
    if let Err(error) = ensure_mtk_assets(&mtk_dir) {
        panic!(
            "build.rs: no se pudo preparar los assets MTK: {error}\n\
             Descarga los ficheros a mano desde {MTK_ASSETS_BASE_URL} y ponlos en {}",
            mtk_dir.display(),
        );
    }
}

/// ¿Están los 4 ficheros (no vacíos) y el marcador? Entonces no
/// se toca la red.
fn embedded_ready(dir: &Path, marker: &Path) -> bool {
    if !marker.is_file() {
        return false;
    }
    EMBEDDED_FILES.iter().all(|name| {
        dir.join(name)
            .metadata()
            .map(|meta| meta.len() > 0)
            .unwrap_or(false)
    })
}

fn ensure_platform_tools(dir: &Path, marker: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("crear {dir:?}: {error}"))?;
    let zip_path = dir.join("platform-tools.zip");
    let tmp_dir = dir.join("tmp-extract");

    download(PLATFORM_TOOLS_URL, &zip_path)?;
    extract(&zip_path, &tmp_dir)?;
    // El zip trae una carpeta platform-tools/ dentro.
    let inner = tmp_dir.join("platform-tools");
    for name in EMBEDDED_FILES {
        let from = inner.join(name);
        let to = dir.join(name);
        fs::copy(&from, &to).map_err(|error| format!("copiar {from:?} a {to:?}: {error}"))?;
    }
    let _ = fs::remove_dir_all(&tmp_dir);
    let _ = fs::remove_file(&zip_path);
    fs::write(marker, format!("{PLATFORM_TOOLS_URL}\n"))
        .map_err(|error| format!("escribir marcador {marker:?}: {error}"))?;
    Ok(())
}

fn download(url: &str, dest: &Path) -> Result<(), String> {
    // curl: mismo comando en Linux y Windows 10+.
    let curl = Command::new("curl")
        .args(["-sS", "-L", "--max-time", "300", "-o"])
        .arg(dest)
        .arg(url)
        .status();
    match curl {
        Ok(status) if status.success() => return Ok(()),
        Ok(status) => {
            // curl existe pero falló (red, proxy...): en Windows
            // se prueba PowerShell antes de rendirse.
            if !cfg!(windows) {
                return Err(format!("curl terminó con {status}"));
            }
        }
        Err(_) => {
            if !cfg!(windows) {
                return Err("curl no está disponible".to_string());
            }
        }
    }
    // Windows: Invoke-WebRequest como respaldo.
    let ps = Command::new("powershell")
        .args(["-NoProfile", "-Command"])
        .arg(format!(
            "Invoke-WebRequest -Uri '{url}' -OutFile '{}'",
            dest.display()
        ))
        .status()
        .map_err(|error| format!("PowerShell no disponible: {error}"))?;
    if ps.success() {
        Ok(())
    } else {
        Err(format!("Invoke-WebRequest terminó con {ps}"))
    }
}

fn extract(zip_path: &Path, tmp_dir: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(tmp_dir);
    fs::create_dir_all(tmp_dir).map_err(|error| format!("crear {tmp_dir:?}: {error}"))?;
    if cfg!(windows) {
        let ps = Command::new("powershell")
            .args(["-NoProfile", "-Command"])
            .arg(format!(
                "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                zip_path.display(),
                tmp_dir.display()
            ))
            .status()
            .map_err(|error| format!("PowerShell no disponible: {error}"))?;
        return if ps.success() {
            Ok(())
        } else {
            Err(format!("Expand-Archive terminó con {ps}"))
        };
    }
    // Linux: unzip solo los 4 miembros que hacen falta.
    let mut args: Vec<String> = vec![
        "-o".to_string(),
        "-q".to_string(),
        zip_path.to_string_lossy().into_owned(),
    ];
    for name in EMBEDDED_FILES {
        args.push(format!("platform-tools/{name}"));
    }
    args.push("-d".to_string());
    args.push(tmp_dir.to_string_lossy().into_owned());
    let unzip = Command::new("unzip").args(&args).status();
    match unzip {
        Ok(status) if status.success() => return Ok(()),
        Ok(status) => {
            // unzip existe pero falló: probar python3 antes de
            // rendirse (extrae el zip entero, se copian solo
            // los 4 ficheros después).
            let _ = status;
        }
        Err(_) => {}
    }
    let py = Command::new("python3")
        .args([
            "-m",
            "zipfile",
            "-e",
            &zip_path.to_string_lossy(),
            &tmp_dir.to_string_lossy(),
        ])
        .status()
        .map_err(|error| format!("ni unzip ni python3 disponibles ({error})"))?;
    if py.success() {
        Ok(())
    } else {
        Err(format!("python3 -m zipfile terminó con {py}"))
    }
}

/// Assets MTK: Download Agents y payloads Penumbra, desde el
/// repo público mtk-assets (rama main). Cada fichero se
/// verifica por tamaño y SHA-256: un fichero corrupto o
/// distinto nunca se da por bueno, y el build falla con un
/// mensaje claro en vez de seguir con un binario que no es
/// el esperado (un DA corrupto puede brickear un equipo).
const MTK_ASSETS_BASE_URL: &str =
    "https://raw.githubusercontent.com/lazaro-jesus/mtk-assets/main/";

/// (ruta en el repo, tamaño en bytes, SHA-256 en minúsculas).
/// Los hashes son los verificados en 2026-11-21 (ver README
/// del repo mtk-assets; los 67 DA extra se añadieron en
/// 2026-11-24 (verificados contra disco y plan5.json, 0
/// discrepancias) y 3 DA de Telegram (Redmi 13C, Redmi 14C,
/// Redmi A3) el 2026-12-02 (verificados con el parser del
/// tool: 1 entrada cada uno, dacodes 0x6768/0x6768/0x6765).
/// Si un fichero cambia en el repo, hay que actualizar su
/// hash aquí; si no, el build falla.
const MTK_ASSETS: &[(&str, u64, &str)] = &[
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

/// Descarga (solo los que falten o no coincidan) y verifica
/// los 81 assets MTK en `assets/mtk-da/`. No toca la red si
/// todos están ya con su tamaño y SHA-256 correctos.
fn ensure_mtk_assets(dir: &Path) -> Result<(), String> {
    let marker = dir.join(".ok");
    let mut changed = false;
    for (rel, size, sha256) in MTK_ASSETS {
        let dest = dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("crear {parent:?}: {error}"))?;
        }
        if file_verified(&dest, *size, sha256) {
            continue;
        }
        changed = true;
        let url = format!("{MTK_ASSETS_BASE_URL}{rel}");
        let tmp = PathBuf::from(format!("{}.download", dest.display()));
        download(&url, &tmp)?;
        if !file_verified(&tmp, *size, sha256) {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "{rel}: el fichero descargado no coincide (tamaño o SHA-256); \
                 revisa el repo o actualiza el hash en build.rs"
            ));
        }
        fs::rename(&tmp, &dest)
            .map_err(|error| format!("mover {tmp:?} a {dest:?}: {error}"))?;
    }
    // El marcador solo se escribe si algo cambió (o si falta):
    // si se reescribiera en cada build, `rerun-if-changed` sobre
    // assets/mtk-da/ dispararía el build.rs en cada compilación.
    if changed || !marker.is_file() {
        fs::write(&marker, format!("{MTK_ASSETS_BASE_URL}\n"))
            .map_err(|error| format!("escribir marcador {marker:?}: {error}"))?;
    }
    Ok(())
}

/// ¿Existe el fichero con el tamaño y el SHA-256 esperados?
fn file_verified(path: &Path, size: u64, sha256: &str) -> bool {
    let meta = match path.metadata() {
        Ok(meta) => meta,
        Err(_) => return false,
    };
    if meta.len() != size {
        return false;
    }
    match sha256_hex(path) {
        Ok(hex) => hex == sha256,
        Err(_) => false,
    }
}

/// SHA-256 de un fichero con herramientas del sistema:
/// `certutil -hashfile` (Windows, viene con el sistema) o
/// `sha256sum` (Linux); en Windows, PowerShell Get-FileHash
/// como respaldo. Devuelve el hash en minúsculas.
fn sha256_hex(path: &Path) -> Result<String, String> {
    if cfg!(windows) {
        let out = Command::new("certutil")
            .args(["-hashfile"])
            .arg(path)
            .arg("SHA256")
            .output()
            .map_err(|error| format!("certutil no disponible: {error}"))?;
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.len() == 64
                    && trimmed.chars().all(|c| c.is_ascii_hexdigit())
                {
                    return Ok(trimmed.to_lowercase());
                }
            }
        }
        // Respaldo: PowerShell.
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command"])
            .arg(format!(
                "(Get-FileHash -Algorithm SHA256 '{}').Hash",
                path.display()
            ))
            .output()
            .map_err(|error| format!("PowerShell no disponible: {error}"))?;
        if out.status.success() {
            let hex = String::from_utf8_lossy(&out.stdout).trim().to_lowercase();
            if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(hex);
            }
        }
        return Err("no se pudo calcular el SHA-256 en Windows".to_string());
    }
    let out = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|error| format!("sha256sum no disponible: {error}"))?;
    if !out.status.success() {
        return Err("sha256sum terminó con error".to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .next()
        .map(|hex| hex.to_lowercase())
        .filter(|hex| hex.len() == 64)
        .ok_or_else(|| "sha256sum devolvió una salida inesperada".to_string())
}
