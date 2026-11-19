// build.rs — platform-tools embebido (adb.exe + fastboot.exe +
// AdbWinApi.dll + AdbWinUsbApi.dll).
//
// ALEJA Tool habla ADB por dos vías: USB propio (nusb) y, desde
// este lote, el adb.exe de platform-tools. Para que el .exe sea
// autocontenido (sin depender de platform-tools instalado ni del
// PATH), los 4 binarios van EMBEBIDOS en el binario con
// include_bytes! (ver src/adb/embedded.rs) y en runtime se
// extraen a una carpeta caché junto al .exe.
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
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dir = manifest_dir.join("assets").join("platform-tools");
    let marker = dir.join(".ok");

    if embedded_ready(&dir, &marker) {
        return;
    }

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

    download(&zip_path)?;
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

fn download(zip_path: &Path) -> Result<(), String> {
    // curl: mismo comando en Linux y Windows 10+.
    let curl = Command::new("curl")
        .args(["-sS", "-L", "--max-time", "300", "-o"])
        .arg(zip_path)
        .arg(PLATFORM_TOOLS_URL)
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
            "Invoke-WebRequest -Uri '{PLATFORM_TOOLS_URL}' -OutFile '{}'",
            zip_path.display()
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
