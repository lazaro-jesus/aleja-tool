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
/// del repo mtk-assets). Si un fichero cambia en el repo,
/// hay que actualizar su hash aquí; si no, el build falla.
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
];

/// Descarga (solo los que falten o no coincidan) y verifica
/// los 11 assets MTK en `assets/mtk-da/`. No toca la red si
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
