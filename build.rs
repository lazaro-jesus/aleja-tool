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
// PowerShell (Invoke-WebRequest). Extracción con el crate `zip`
// (Rust puro) en Windows — el Expand-Archive de windows-latest
// falla con "Cannot find an overload for ExtractToDirectory"
// (CI run #21, 2026-12-08) — y con `unzip` en Linux (si falta,
// python3 -m zipfile). Expand-Archive queda solo como respaldo
// en Windows. Si todo falla, el build se detiene con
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
use std::io;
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
    println!("cargo:rerun-if-changed=assets/qualcomm-firehose");
    println!("cargo:rerun-if-changed=assets/libimobiledevice");
    println!("cargo:rerun-if-changed=assets/huawei-bootloaders");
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

    // Loaders Qualcomm: opcionales (el tool funciona con un
    // loader elegido a mano) y el repo de alojamiento aún no
    // existe, así que un fallo NO rompe la compilación: solo
    // avisa. Cuando el repo exista, la descarga verificada
    // funciona igual que la de MTK.
    let qcom_dir = manifest_dir.join("assets").join("qualcomm-firehose");
    if let Err(error) = ensure_qualcomm_loaders(&qcom_dir) {
        println!(
            "cargo:warning=build.rs: loaders Qualcomm no preparados: {error} (súbelos al repo qualcomm-loaders o ponlos en {} y recompila)",
            qcom_dir.display(),
        );
    }

    // Motores iPhone: opcionales. Un fallo de descarga no
    // rompe la compilación; el panel informa qué herramientas
    // faltan. Se prepara el motor base desde el zip jrjr y el
    // motor de apps desde paquetes MSYS2 UCRT64 verificados.
    let iphone_dir = manifest_dir.join("assets").join("libimobiledevice");
    if let Err(error) = ensure_libimobiledevice_core(&iphone_dir) {
        println!(
            "cargo:warning=build.rs: motor base iPhone no preparado: {error} (descarga el zip jrjr a mano y pon los 14 ficheros base en {} y recompila)",
            iphone_dir.display(),
        );
    }
    if let Err(error) = ensure_libimobiledevice_apps(&iphone_dir) {
        println!(
            "cargo:warning=build.rs: motor de apps iPhone no preparado: {error} (gestión de apps no disponible; ver docs/iphone-engine.md)"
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

/// Extrae un zip con el crate `zip` (Rust puro, sin PowerShell):
/// solo las entradas para las que `keep` devuelve true. Las rutas
/// inseguras (`../`, absolutas) se ignoran, y los directorios se
/// crean al extraer el primer fichero que los usa.
fn extract_with_zip_crate(
    zip_path: &Path,
    tmp_dir: &Path,
    keep: impl Fn(&Path) -> bool,
) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|error| format!("abrir {zip_path:?}: {error}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("leer {zip_path:?} como zip: {error}"))?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("leer entrada {index} de {zip_path:?}: {error}"))?;
        if entry.is_dir() {
            continue;
        }
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        if !keep(&name) {
            continue;
        }
        let to = tmp_dir.join(&name);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("crear {parent:?}: {error}"))?;
        }
        let mut out = fs::File::create(&to).map_err(|error| format!("crear {to:?}: {error}"))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|error| format!("extraer {name:?} a {to:?}: {error}"))?;
    }
    Ok(())
}

fn extract(zip_path: &Path, tmp_dir: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(tmp_dir);
    fs::create_dir_all(tmp_dir).map_err(|error| format!("crear {tmp_dir:?}: {error}"))?;
    if cfg!(windows) {
        // Primero Rust puro (crate zip): el Expand-Archive de
        // windows-latest falla con "Cannot find an overload for
        // ExtractToDirectory" (CI run #21, 2026-12-08) y el build
        // muere antes de compilar nada. Expand-Archive queda
        // solo como respaldo.
        match extract_with_zip_crate(zip_path, tmp_dir, |name| {
            EMBEDDED_FILES
                .iter()
                .any(|member| name == Path::new("platform-tools").join(member))
        }) {
            Ok(()) => return Ok(()),
            Err(error) => println!(
                "cargo:warning=extracción con el crate zip falló ({error}); probando Expand-Archive"
            ),
        }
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
const MTK_ASSETS_BASE_URL: &str = "https://raw.githubusercontent.com/lazaro-jesus/mtk-assets/main/";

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
            fs::create_dir_all(parent).map_err(|error| format!("crear {parent:?}: {error}"))?;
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
        fs::rename(&tmp, &dest).map_err(|error| format!("mover {tmp:?} a {dest:?}: {error}"))?;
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

/// Base del repo público con los programmers Firehose
/// (pendiente de crear por el usuario: el conector de GitHub no
/// acepta binarios y los 84 ficheros hay que subirlos a mano).
/// Hasta que el repo exista, la descarga falla y build.rs solo
/// avisa: el tool compila igual y funciona con un loader
/// elegido a mano (la GUI y la consola lo piden por ruta).
const QUALCOMM_LOADERS_BASE_URL: &str =
    "https://raw.githubusercontent.com/lazaro-jesus/qualcomm-loaders/main/";

/// (ruta relativa en qualcomm-firehose/, tamaño en bytes,
/// SHA-256 en minúsculas). Los hashes son los verificados en
/// 2026-12-02 (los mismos de src/qualcomm/loaders.rs): si un
/// fichero cambia, hay que actualizar su hash aquí y en
/// loaders.rs; si no, la verificación lo rechaza.
const QUALCOMM_LOADERS: &[(&str, u64, &str)] = &[
    ("0000000000000000_9fa110bffe90e4e9_fhprg_peek.bin", 283552, "bd2a76412dd2d7e9f24a1b1df358497695c3291fcf2d7820c717b6ecbabb17bb"),
    ("0000000000000000_3d988ce2e52b1213_fhprg_peek.bin", 283910, "bd43ff02e7c3b47da1baab3e566078d452a18c212c60b9515ae293680747c005"),
    ("000520e100000000_cc3153a80293939b_fhprg_peek.bin", 153728, "417ed617d6cdb1be7b2d1321287acc5397ba578d4ac861b35321e909c7936f1e"),
    ("000550e100000000_92242cf8f6fad111_fhprg_peek.bin", 380636, "4cdcac4d42dd1060c7a7d2801a896b39b77b1e69be992de6c0bd2ae837dbdff1"),
    ("000480e100000000_cc3153a80293939b_enprg_peek.bin", 97176, "8cd89982f77721021572d05aad0d9b1c5e822e8c8f4828abc5aaeb23fa4f5fcd"),
    ("001070e100000000_d40eee56f3194665_prog_firehose_nand_mdm9x05.elf", 454688, "dc0dac535eccd14c9fcd29e92a3c95e268d36e79271e99efb255044d3f870bc2"),
    ("prog_firehose_nand_SARA-R422.elf", 446976, "ca72406ff497f274745f15bbce9ffcb8689957b6eed121c9713824e033263166"),
    ("prog_nand_firehose_9x06_LARA-R6001.mbn", 143860, "b5ecb447a5a560aec233037a798ba097f4c1fc9d2596976eb2d4073f1e9d943c"),
    ("000480e100000000_cc3153a80293939b_fhprg_9x07.mbn", 132016, "5bfdaffeac9d308f02da146cf04e671e157ccfaf20875d4b702697cc0a3b3a31"),
    ("NPRG9x07.mbn", 96372, "2b1e6c7733ce7a2af46ba7884d6b550ea5bfcda7b9a42b51c46b2f4a47b5cae5"),
    ("000320e100000000_cc3153a80293939b_fhprg_nand_sim7080.elf", 456816, "5dbdf1e73c7bd5874d0ce7366e604d3dfd893e3d341edabc597a761c0248405e"),
    ("0007f0e100000000_cc3153a80293939b_fhprg_9x65_sdx20_quectel_em12_peek.bin", 123484, "a114ef6477fd3a580769dde069b210a827d569598614933408ff44b80848afa4"),
    ("009600e100000000_3767512bcb320b2b_fhprg_peek.bin", 283368, "2dd6d53709f433b79f82a7fd97f0804595668d40f57c240414bf9024c4383c6e"),
    ("007050e100000000_394a2e47cf830150_fhprg_peek.bin", 97972, "53f193500c03248f0d671ab57bfe9ca8a42967e97f28403294b4b3f854075aca"),
    ("prog_emmc_firehose_8916_gucci_peek.mbn", 89028, "081b5fa07a28fd9702a54980a149fd4430e3686eb82e530181571c3f73bc0771"),
    ("000560e100000000_49d087ca08c6e2ca_fhprg_peek.bin", 219032, "d7e761dd8f9f0c3bfe9af79f64fb9014e42ca3f5e64e3b737e57acb01397f309"),
    ("0091b0e100000000_b4d82bcacd882b72_fhprg_peek.bin", 100840, "aec0073835361a9d2891a7159882b1652ff17a3641acd6b6cd2ce5eafb4da2c6"),
    ("0004f0e100000000_49d087ca08c6e2ca_fhprg_peek.bin", 220604, "6ad34b5a64fffe86917aba0afe15a311e38577913549ccf2d561f49edcae4cd8"),
    ("0004f0e100000000_57158eaf1814d78f_fhprg_peek.bin", 411692, "cb8272685fe7efd54af8752b0617cbeb63bafe8a90ab9f92558b1334545fabf5"),
    ("0090b0e100000000_33a5b123f8ee0a74_fhprg_peek.bin", 101592, "72f674c5b607509f8b0a0e8d21b8ffe180b1d66540d3924877eaafc26e71d04d"),
    ("0006b0e100007705_adcb7c0b68663755_fhprg_peek.bin", 410980, "1aa02757af4c4cceaf01d133aba4bb1eb206c005cf6e3d3c42a336ff47dce856"),
    ("0006b0e100150062_6bc369511da9cadb_fhprg_peek.bin", 196680, "194b89c8f94b0821783493b0a0d5444f55e60dc84989f24f1bc24cea26a34fd9"),
    ("000460e100000000_60be3e96593bd105_fhprg_peek.bin", 360840, "ece0d5f3fa6e0228890af653ba62494ec77735fe3dea63943c83222a0966c34d"),
    ("daisy_prog_emmc_firehose_8953_ddr.mbn", 375912, "a64276cf84375aa0fecd91adf27eb291da80693772e78ee8bf34f85bdf0bc85b"),
    ("rosy_prog_emmc_firehose_8953_ddr.mbn", 381672, "1358dd6a3b2e22a37563b957474a7486c8b728730a826c8ad78a7bbc9eff2d44"),
    ("009900e100000000_cc3153a80293939b_fhprg_bqx5_peek.bin", 357176, "94d089780408ad70fd7cfa0076333b76cbeac1f09c657ebb30978ed7d507631c"),
    ("009470e100000021_c3251d67b89a7c3a_fhprg_peek.bin", 489040, "4067730708b9db7828fcda5873af63799dcfbe5013c08e5b2edb8ce344c92b14"),
    ("0005f0e100000000_b155b8bf19297f47_fhprg_peek.bin", 453540, "c4bd40edddb9568574619210990119dcbf344413ca8b636dfe2774cff3b9e414"),
    ("0005e0e100010000_a7b8b82545a98eca_fhprg_peek.bin", 597616, "347ac636ef3e81bf39c41d45bbacb3eb9f28aee15d63ad71fae74e4f9437bd2d"),
    ("0005e0e100010000_d6ab87bc95c89389_fhprg.bin", 597168, "749f41caff3405f4d3aa8e7cf31099a184bf7e49cb7ae85efabf00344c8dfcf9"),
    ("0005e0e12a7041db_de7a7d5af049e2a6_fhprg_peek_op5.bin", 600192, "02ffdaa49cf25f7ff287cab82da0e4f943cabf6e6a4bfe31c3198d1c2cfa1185"),
    ("3002000000010000_e1ee7e62029e7837_fhprg_peek.bin", 599136, "3f8fb7a2c7a924b385e58239fa73713e73a5e8c83121ccab3021398ed1947cf1"),
    ("prog_spinor_firehose_qca4020_lite_m4_threadx.mbn", 121020, "15f7c87e34b9375418107cb4f7dc3ce1f26270585ee178bbcc9d75036434fb0f"),
    ("001860e100000000_d9357db88795b5a8_Qcm2290_ddr_fhprg.elf", 603348, "31bfaa2f66db4b722f50c412023d14c603886a0edee3768fe9ae428d5fa9cc5c"),
    ("001750e100000000_d40eee56f3194665574109a39267724ae7944134cd53cb767e293d3c40497955bc8a4519ff992b031fadc6355015ac87.bin", 602588, "2a2123157b81d78701a54822305749d751d789e1cd83c15cea5bf891efab30e0"),
    ("000b80e100000000_d40eee56f3194665_FHPRG.bin", 705080, "d6bb8b4fa548dd65865c228aac12e41b29b353f4982c43ccea7e874f9d05e993"),
    ("0008e0e100000000_afca69d4235117e5_fhprg.bin", 683636, "90ebb0851cad183e867fa56108757681d47f00f199faacfa1180cc434e7cea60"),
    ("000ac0e100000000_7be49b72f9e43372_fhprg_asus_peek.bin", 634384, "b3e409558677f9b280fed7851e8cc66f0079ad78ef0b07519a3a98d86c14d41b"),
    ("3006000000010000_54736aebeaaf4167_fhprg.bin", 629216, "b6323ea4532996d82251bec9d3a71f86af444861bbc200bc48fc2eb387401aea"),
    ("jasmine_prog_emmc_firehose_Sdm660_ddr.elf", 629136, "ab5e4cf367f9d64bb9f7d70dac8803915cf8706f21c969b4aed90e9889c259e4"),
    ("jasmine_prog_emmc_firehose_Sdm660_lite.elf", 628848, "ac209a1656cfccb347c7ee13587ed278ae6b6752df7fbc8b9408ac8ef7da1d2c"),
    ("0014d0e100000000_d40eee56f3194665_FHPRG.bin", 672124, "ebe49143d97005bbc0e1d47560a461a8f6692367493084cfb378cdaa43094217"),
    ("6004000000010000_f8ab20526358c4fa_fhprg.bin", 717460, "0cf0a2bd1f4fba5581e44bc485e0e48d665187939da5e09f53438ccee6a7304d"),
    ("0008b0e100310000_1030cd12ce708f29_fhprg.bin", 666737, "82808c5e09cd6a0743e8bde37d72177fa4fdd6612af4637191f264667ee1da13"),
    ("0008b0e10051459b_dd7c5f2e53176bee_fhprg_op6t.bin", 680769, "fbaa5b48e29b232fd7d4bb8e4ff64933efbbd8d3be67e084cb14611cae519043"),
    ("0008b0e100720000_c924a35f39ce1cdd_fhprg_edlauth_poco_f1.bin", 719652, "81d83dfbb6264c84c717c1b17ed087f5198140c775b4d6a5b313cce044e962c0"),
    ("0007f0e100000000_d9357db88795b5a8_fhprg_sdx20_mdm9x65.bin", 278016, "e4296bb5ee5a775239c7e16e8fccc60dbafa2c5690a897dd46fb4bf3bdbbe562"),
    ("prog_firehose_sdx24_poorwills_em120r.mbn", 278400, "4c07a2b5f315e6f2ac270c06b82f6b84bedc868a067874a19aebbab3d03c2eec"),
    ("000970e100000000_3e84b8be95bb4d18_fhprg.bin", 278400, "a8559f8f77f9ad1c311c0a085da3f61519c3b9d0bd589b5d3950bb625f051e0c"),
    ("prog_firehose_sdx35_rg255c.elf", 1386920, "23918be9425a0d957a563378e4529d664cf944762e3169df70732f639c81e9ee"),
    ("000CF0E100000000_d9357db88795b5a8_fhprg.bin", 274304, "4819b3419dbc0beebfcb8965fa866ec6faa85869c7aefba60140bb05fe68141d"),
    ("prog_firehose_lite_olympicle_rm520fg.elf", 684032, "8e784adff4f481768da5fbf65477b5603b0a19aed9248ef9b7d6122bad291691"),
    ("prog_firehose_sdx7x_pinnaclesle_rm551eg_rm550v.elf", 2015016, "96d65a2f4d8c2efcc2a6254ab9a41cce37e7a8784bb8b72f2e3b7422ba6675e8"),
    ("0016F0E100000000_d9357db88795b5a8_fhprg.bin", 698440, "0cb39acb5655224368bd56f221da139cc3a89c296d9fc7f670a6504e0848b14c"),
    ("mannar_prog_firehose_lite.elf", 698312, "1f36fc8d9e6ce81539954f361855c112885b89ee2d9255b46864c55121e84306"),
    ("prog_firehose_life_ddr_patched_Kamorta.elf", 668796, "2012d145fcdc863b9cdd7eeecf81543cf66a2a8302f39898561fccd92368edc6"),
    ("prog_ufs_firehose_sm6250_ddr.elf", 683644, "8049a15991cb8a07f7a056dbdf67d1d8190a8df6fd822505d2d3f0f06517db67"),
    ("0000000000510000_22f415bec935e3cb_fhprg_rmx3471_695_SM6375.bin", 710044, "bd2efc763b080df767fa3b61a9a7d94ecd989dbc1a4d99617ea1442b5f866763"),
    ("000e60e100720000_1bebe3863a6781db_fhprg_edlauth.bin", 672252, "ef74d89bebebbd256f302bbcf665ff89bdca012715459ae2da46f41159c0de7a"),
    ("000e60e102e80000_0910896970477138_fhprg.bin", 680316, "7dab284c8c72d048022070839d871d7b6e417958754b7f90d1be3c217d047282"),
    ("a525f_bitc.elf", 691820, "e13978a7011e5d2471ca1750c5ae046b628b71e66055d81c1c4861d20aae984e"),
    ("0000000000720000_1bebe3863a6781db_fhprg.bin", 685368, "a54ba76fd0b2daab425037d1bc94e5eb0f1452e09edab80e947f675bb1dc6005"),
    ("0011e0e100515141_e5d0b832cebbf1c6_fhprg_opnord.bin", 700416, "e18ea7d86d69b82fb6330aa2747074ef17ffbd31671ed0114c2de786f9119903"),
    ("000a50e100290025_7e5acfff90370967_fhprg_zs660kl.bin", 716392, "6353db47ba9ef8bd46516a9bd501cbbf9be9718fe55569e751401a16561be022"),
    ("000a50e10029003c_ec70ff124179a138_fhprg.bin", 692944, "c4bec8f29e36d11ca134780c9c9adb850f72c81e123029f56fea8333fdcd0b3a"),
    ("000a50e100514985_2acf3a85fde334e2_fhprg_op7t.bin", 740576, "a8b335c049523b0d10d2f91c05c802d7a2b4859386bc93745abd06940060ac78"),
    ("000a50e100720000_1bebe3863a6781db_fhprg_sdm855_edlauth_xiaomi.bin", 744768, "61aab8f2ee515624203abefd3ac0834af9d8a61d1792e308cb841af4866dbde6"),
    ("0000000000200000_18f91cb107db16e7_fhprg.bin", 737056, "6c0f373c0be9bf5bb54c10953dfce69a575dc92501365b1cbc625b5ef575d74d"),
    ("000c30e100310000_e746e34f737403f4_fhprg.bin", 1048576, "9393b1c0f190d5e96f562676db26e31782d130780cc5ef1326d032b0e846e84e"),
    ("000c30e100514d6d_7c15a98db4e70963_fhprg_op8_op8tmo_op8t_op8ttmo.bin", 715264, "549073e67f582c1b2ba502ba94525efd8cdf0f148d9c7eb8997b9c0fd85f09e2"),
    ("0000000000200000_57221a57066a14e0_fhprg.bin", 980616, "ff74536ddbb124fe8d5b086a393e2b6398a4a6b9c9149f69ec0da7b233a26550"),
    ("0000000000200000_585960a380533c2c_fhprg.bin", 984720, "0240c3f69656f3b05fa0de3aab776d7100c2a16ecbb9fe2f9f2e9782bccc4d68"),
    ("001350e100514d67_a26bc25799770106_fhprg_op9.bin", 976504, "3c2cf2433413f4dde81c641c142739c7839d6bb06927d993c4f09bb9a90288fc"),
    ("001350e102e80000_61a5edda27fb2850_fhprg.bin", 923360, "7445eb694086bf17ae0c94ab040aad0a9da7a87be019d73023e163323c19e3d2"),
    ("firehoseRM6R.elf", 956040, "a144ddc47efcefaaf12ab1da7a146659f22c78dd441dadf3f25ce038ecc0b22a"),
    ("prog_firehose_ddr.elf", 947952, "15f67c8c89471ba07301723ff89e578fc2441bf8c1156ec7f926c7692087682b"),
    ("0000000000020000_467f3020c4cc788d_fhprg_op10pro.bin", 1546780, "507c587588580fc24827b19a1d474434ab796bc0d6464387dc9b5e2295fb5fde"),
    ("0000000000020000_467f3020c4cc788d_fhprg.bin", 1715044, "772fd7db7ae6ae8173cfa15981b32f585a1a5ce33e8408a192e6e8d861dfd718"),
    ("0000000000030000_467f3020c4cc788d_fhprg_8E_noauth.bin", 1697740, "95bd33db724706db5da03882c65783d01338df6159ce563be0ce1b963d83668d"),
    ("000b80e100200000_bd0eb2e36a4b2881_fhprg_sc8180xp.bin", 711396, "2dc17257688b8a7d43efcca5eaa6e84129820ccf2973cd01088e1c9aa6c87530"),
    ("001920E100200000_4A14C27B518909E1_fhprg.elf", 1011056, "50a072d990e7087e74d75d33afc60942c00e8d5065aa929b984c3777ea673953"),
    ("001A90E100000000_d9357db88795b5a8_fhprg.bin", 704012, "77ce896ffc1d2bd178cb45e3e4b00051a2b77e434f8df96ef387752f8ebc73d7"),
    ("strait_prog_firehose_lite.elf", 703948, "168b3566edb3b373c0a6a83a548598d2adf82e4f0f7838629418bd5e2450d70a"),
    ("0000000000000000_0adf1fda0f90b53a_fhprg_peek.bin", 100896, "0573edb45ce1a0d9994b3f26cd7769a916476b0cfb143ec9a50a4813e9650385"),
];

/// Descarga (solo los que falten o no coincidan) y verifica
/// los 84 loaders Qualcomm en `assets/qualcomm-firehose/`. No
/// toca la red si todos están ya con su tamaño y SHA-256
/// correctos. A diferencia de MTK, un fallo NO rompe la
/// compilación: en el primer fichero que no se pueda descargar
/// o verificar se avisa una sola vez y se dejan los demás para
/// la próxima compilación (los loaders son opcionales: el tool
/// funciona con un loader elegido a mano).
fn ensure_qualcomm_loaders(dir: &Path) -> Result<(), String> {
    let marker = dir.join(".ok");
    let mut changed = false;
    for (rel, size, sha256) in QUALCOMM_LOADERS {
        let dest = dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("crear {parent:?}: {error}"))?;
        }
        if file_verified(&dest, *size, sha256) {
            continue;
        }
        changed = true;
        let url = format!("{QUALCOMM_LOADERS_BASE_URL}{rel}");
        let tmp = PathBuf::from(format!("{}.download", dest.display()));
        if let Err(error) = download(&url, &tmp) {
            println!(
                "cargo:warning=build.rs: no se pudo descargar {rel}: {error} (repo qualcomm-loaders aún sin crear o sin red; los loaders que falten se descargan en la próxima compilación)"
            );
            return Ok(());
        }
        if !file_verified(&tmp, *size, sha256) {
            let _ = fs::remove_file(&tmp);
            println!(
                "cargo:warning=build.rs: {rel}: el fichero descargado no coincide (tamaño o SHA-256); revisa el repo o actualiza el hash en build.rs"
            );
            return Ok(());
        }
        fs::rename(&tmp, &dest).map_err(|error| format!("mover {tmp:?} a {dest:?}: {error}"))?;
    }
    // El marcador solo se escribe si todo está verificado:
    // si faltó algo, la próxima compilación lo reintenta.
    if changed || !marker.is_file() {
        fs::write(&marker, format!("{QUALCOMM_LOADERS_BASE_URL}\n"))
            .map_err(|error| format!("escribir marcador {marker:?}: {error}"))?;
    }
    Ok(())
}

/// Motor base iPhone (libimobiledevice): zip prebuilt de
/// jrjr/libimobiledevice-windows (LGPL-2.1, rebuilds
/// semanales). URL VERSIONADA para que la descarga sea
/// reproducible; SHA-256 y tamaño verificados el
/// 2026-12-06 por descarga directa. El zip trae 45
/// ficheros planos (sin carpeta interior); de ellos solo
/// se copian los 14 del motor base (los 8 ejecutables de
/// CORE_TOOLS + las 6 DLLs de BASE_DLLS en
/// src/iphone/assets.rs). El resto (idevicepair,
/// idevicebackup, ...) no lo usa el tool. libtatsu.dll
/// también viene en el zip pero pertenece al grupo
/// extendido (la carga idevicerestore en runtime), así que
/// no se copia aquí.
const LIBIMOBILE_ZIP_URL: &str = "https://github.com/jrjr/libimobiledevice-windows/releases/download/v20261206-74585f8/libimobile-suite-latest_w64.zip";
const LIBIMOBILE_ZIP_SIZE: u64 = 8_361_754;
const LIBIMOBILE_ZIP_SHA256: &str =
    "66118d7a2bc991dfa1a978b89f7ea1df92d775df83e41cd9ac8d23c078283de9";

const MSYS2_UCRT64_BASE_URL: &str = "https://repo.msys2.org/mingw/ucrt64/";

#[derive(Clone, Copy)]
struct VerifiedAsset {
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

struct Msys2Package {
    archive: &'static str,
    size: u64,
    sha256: &'static str,
    files: &'static [VerifiedAsset],
}

const IPHONE_APP_INSTALLER: &[VerifiedAsset] = &[VerifiedAsset {
    name: "ideviceinstaller.exe",
    size: 81_407,
    sha256: "b2c4e0ffe4964b14eb806dfa313478b7aa5f86a49c75e1eade0a953f2fba23bd",
}];
const IPHONE_APP_LIBZIP: &[VerifiedAsset] = &[VerifiedAsset {
    name: "libzip.dll",
    size: 169_044,
    sha256: "f55da9e1f87309b7f882c9f08839595b6732af783771b4d378ca2ffe75218815",
}];
const IPHONE_APP_BZIP2: &[VerifiedAsset] = &[VerifiedAsset {
    name: "libbz2-1.dll",
    size: 107_741,
    sha256: "1790bf6473c9d48db14c1f0ee8124142327556d281299ea2a72ee361118ee01a",
}];
const IPHONE_APP_XZ: &[VerifiedAsset] = &[VerifiedAsset {
    name: "liblzma-5.dll",
    size: 190_842,
    sha256: "90c5bf14d5d4effd1539807758553e0cf6cb843ef496f067dba05a216fc9980d",
}];
const IPHONE_APP_ZLIB: &[VerifiedAsset] = &[VerifiedAsset {
    name: "zlib1.dll",
    size: 190_835,
    sha256: "aa658771fb152b095eda1614d8bde798efb92324b6f4a0c99c743cd96b67ac90",
}];

const IPHONE_APP_PACKAGES: &[Msys2Package] = &[
    Msys2Package {
        archive: "mingw-w64-ucrt-x86_64-ideviceinstaller-1.1.1-2-any.pkg.tar.zst",
        size: 38_500,
        sha256: "9316914c76a8cdfb33ac8d1e8bf63dfbe5db9a1badbe035459abc6365e4bb509",
        files: IPHONE_APP_INSTALLER,
    },
    Msys2Package {
        archive: "mingw-w64-ucrt-x86_64-libzip-1.12.1-1-any.pkg.tar.zst",
        size: 334_152,
        sha256: "77fd59f31beb00bd7871a387bd0610c863d3c6cf9505344b4a6cd90e7521063e",
        files: IPHONE_APP_LIBZIP,
    },
    Msys2Package {
        archive: "mingw-w64-ucrt-x86_64-bzip2-1.0.8-4-any.pkg.tar.zst",
        size: 94_396,
        sha256: "f03a2174034ddd2d96cecd34f617c5f8e2ef86c812b8d2bb3b8875257f2c8bfa",
        files: IPHONE_APP_BZIP2,
    },
    Msys2Package {
        archive: "mingw-w64-ucrt-x86_64-xz-5.8.5-1-any.pkg.tar.zst",
        size: 1_136_875,
        sha256: "7e4c5483916e2e8419c0804a570ddc1cf1e437f4ec88e245d8c4ebad8e30102d",
        files: IPHONE_APP_XZ,
    },
    Msys2Package {
        archive: "mingw-w64-ucrt-x86_64-zlib-1.4-2-any.pkg.tar.zst",
        size: 889_083,
        sha256: "172541cf5e2391a402f092104988699b0163129d22be1d6b4b201bfb84af6fcf",
        files: IPHONE_APP_ZLIB,
    },
];

/// Ficheros base del zip jrjr que se copian a
/// assets/libimobiledevice/ (mismo orden y nombres que
/// src/iphone/assets.rs: CORE_TOOLS + BASE_DLLS).
const LIBIMOBILE_CORE_FILES: &[&str] = &[
    "ideviceinfo.exe",
    "idevice_id.exe",
    "ideviceenterrecovery.exe",
    "idevicediagnostics.exe",
    "idevicescreenshot.exe",
    "idevicesyslog.exe",
    "idevicecrashreport.exe",
    "idevicebackup2.exe",
    "libimobiledevice-1.0.dll",
    "libplist-2.0.dll",
    "libimobiledevice-glue-1.0.dll",
    "libssl-4-x64.dll",
    "libcrypto-4-x64.dll",
    "libusbmuxd-2.0.dll",
];

/// Descarga el zip jrjr (si hace falta), lo verifica por
/// tamaño y SHA-256 y copia los 14 ficheros base. Fail-soft:
/// el llamador solo avisa con cargo:warning.
fn ensure_libimobiledevice_core(dir: &Path) -> Result<(), String> {
    let marker = dir.join(".ok");
    let ready = marker.is_file()
        && LIBIMOBILE_CORE_FILES.iter().all(|name| {
            dir.join(name)
                .metadata()
                .map(|meta| meta.len() > 0)
                .unwrap_or(false)
        });
    if ready {
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|error| format!("crear {dir:?}: {error}"))?;
    let zip_path = dir.join("libimobile-suite-latest_w64.zip");
    let tmp_dir = dir.join("tmp-extract");
    download(LIBIMOBILE_ZIP_URL, &zip_path)?;
    if !file_verified(&zip_path, LIBIMOBILE_ZIP_SIZE, LIBIMOBILE_ZIP_SHA256) {
        let _ = fs::remove_file(&zip_path);
        return Err(
            "el zip descargado no coincide (tamaño o SHA-256); revisa la versión o actualiza el hash en build.rs"
                .to_string(),
        );
    }
    extract_zip_all(&zip_path, &tmp_dir)?;
    for name in LIBIMOBILE_CORE_FILES {
        let from = tmp_dir.join(name);
        let to = dir.join(name);
        fs::copy(&from, &to).map_err(|error| format!("copiar {from:?} a {to:?}: {error}"))?;
    }
    let _ = fs::remove_dir_all(&tmp_dir);
    let _ = fs::remove_file(&zip_path);
    fs::write(&marker, format!("{LIBIMOBILE_ZIP_URL}\n"))
        .map_err(|error| format!("escribir marcador {marker:?}: {error}"))?;
    Ok(())
}

/// Descarga y extrae solo el cierre runtime de
/// ideviceinstaller desde paquetes oficiales MSYS2 UCRT64.
/// Los paquetes y cada DLL extraída se validan por tamaño y
/// SHA-256; cualquier error es fail-soft en el llamador.
fn ensure_libimobiledevice_apps(dir: &Path) -> Result<(), String> {
    let required_files: Vec<VerifiedAsset> = IPHONE_APP_PACKAGES
        .iter()
        .flat_map(|package| package.files.iter().copied())
        .collect();
    if required_files
        .iter()
        .all(|asset| file_verified(&dir.join(asset.name), asset.size, asset.sha256))
    {
        return Ok(());
    }

    fs::create_dir_all(dir).map_err(|error| format!("crear {dir:?}: {error}"))?;
    let tmp_dir = dir.join("tmp-msys2-app-engine");
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).map_err(|error| format!("crear {tmp_dir:?}: {error}"))?;

    let result = (|| {
        let extracted_dir = tmp_dir.join("files");
        fs::create_dir_all(&extracted_dir)
            .map_err(|error| format!("crear {extracted_dir:?}: {error}"))?;

        for package in IPHONE_APP_PACKAGES {
            let archive_path = tmp_dir.join(package.archive);
            let url = format!("{MSYS2_UCRT64_BASE_URL}{}", package.archive);
            download(&url, &archive_path)?;
            if !file_verified(&archive_path, package.size, package.sha256) {
                let _ = fs::remove_file(&archive_path);
                return Err(format!(
                    "el paquete {} no coincide (tamaño o SHA-256)",
                    package.archive
                ));
            }
            extract_msys2_package(&archive_path, &extracted_dir, package)?;
        }

        for asset in &required_files {
            let from = extracted_dir.join(asset.name);
            if !file_verified(&from, asset.size, asset.sha256) {
                let actual_size = fs::metadata(&from)
                    .map(|metadata| metadata.len())
                    .unwrap_or_default();
                let actual_sha256 =
                    sha256_hex(&from).unwrap_or_else(|_| "no disponible".to_string());
                return Err(format!(
                    "el fichero extraído {} no coincide (esperado: {} bytes, {}; obtenido: {} bytes, {})",
                    asset.name, asset.size, asset.sha256, actual_size, actual_sha256
                ));
            }
        }
        for asset in &required_files {
            let from = extracted_dir.join(asset.name);
            let to = dir.join(asset.name);
            fs::copy(&from, &to).map_err(|error| format!("copiar {from:?} a {to:?}: {error}"))?;
        }
        Ok(())
    })();

    let _ = fs::remove_dir_all(&tmp_dir);
    result
}

/// Extrae únicamente ficheros explícitamente permitidos desde
/// ucrt64/bin; nunca desempaqueta rutas del archivo directamente.
fn extract_msys2_package(
    archive_path: &Path,
    destination: &Path,
    package: &Msys2Package,
) -> Result<(), String> {
    let file = fs::File::open(archive_path)
        .map_err(|error| format!("abrir paquete {archive_path:?}: {error}"))?;
    let decoder = ruzstd::decoding::StreamingDecoder::new(file)
        .map_err(|error| format!("descomprimir {}: {error}", package.archive))?;
    let mut archive = tar::Archive::new(decoder);
    let mut found = vec![false; package.files.len()];
    let entries = archive
        .entries()
        .map_err(|error| format!("leer tabla tar de {}: {error}", package.archive))?;

    for entry in entries {
        let mut entry =
            entry.map_err(|error| format!("leer entrada de {}: {error}", package.archive))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|error| format!("leer ruta de {}: {error}", package.archive))?;
        let normalized_path = path.to_string_lossy().replace('\\', "/");
        for (index, asset) in package.files.iter().enumerate() {
            if normalized_path != format!("ucrt64/bin/{}", asset.name) {
                continue;
            }
            if found[index] {
                return Err(format!(
                    "{} aparece más de una vez en {}",
                    asset.name, package.archive
                ));
            }
            let output_path = destination.join(asset.name);
            let mut output = fs::File::create(&output_path)
                .map_err(|error| format!("crear {output_path:?}: {error}"))?;
            io::copy(&mut entry, &mut output)
                .map_err(|error| format!("extraer {}: {error}", asset.name))?;
            found[index] = true;
        }
    }

    let missing: Vec<&str> = package
        .files
        .iter()
        .zip(found)
        .filter_map(|(asset, found)| (!found).then_some(asset.name))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "faltan {} en {}",
            missing.join(", "),
            package.archive
        ));
    }
    Ok(())
}

/// Extrae un zip ENTERO (sin filtrar miembros): en
/// Windows primero el crate `zip` (Expand-Archive falla en
/// windows-latest, ver extract()) y en Linux unzip o python3
/// -m zipfile. A diferencia de extract(), que solo saca
/// los 4 miembros de platform-tools.
fn extract_zip_all(zip_path: &Path, tmp_dir: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(tmp_dir);
    fs::create_dir_all(tmp_dir).map_err(|error| format!("crear {tmp_dir:?}: {error}"))?;
    if cfg!(windows) {
        match extract_with_zip_crate(zip_path, tmp_dir, |_| true) {
            Ok(()) => return Ok(()),
            Err(error) => println!(
                "cargo:warning=extracción con el crate zip falló ({error}); probando Expand-Archive"
            ),
        }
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
    let unzip = Command::new("unzip")
        .args([
            "-o",
            "-q",
            &zip_path.to_string_lossy(),
            "-d",
            &tmp_dir.to_string_lossy(),
        ])
        .status();
    match unzip {
        Ok(status) if status.success() => return Ok(()),
        Ok(_) => {}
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
                if trimmed.len() == 64 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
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
