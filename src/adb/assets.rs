// assets.rs — platform-tools en disco (modelo zip).
//
// Los 4 binarios (adb.exe, fastboot.exe, AdbWinApi.dll,
// AdbWinUsbApi.dll) los descarga build.rs del zip oficial de
// Google (si faltan en assets/platform-tools/) y aquí ya NO
// se incrustan en el .exe: viajan en el zip junto a él
// (aleja-tool.exe + platform-tools/) y se resuelven en disco
// por presencia (existen y no están vacíos), SIN verificar
// tamaño ni SHA-256: la fuente es siempre el sitio oficial,
// y fijar tamaño y hash rompería la resolución con cada
// versión nueva de platform-tools (el zip "latest" cambia).
// Un zip corrupto lo caza su propio CRC al descomprimir en
// build.rs. Si un fichero falta o está vacío, la resolución
// falla con un error que dice qué fichero y dónde se buscó,
// y el llamador (cli.rs) pasa a buscar una instalación
// existente de platform-tools.
//
// Las DLLs van JUNTO a adb.exe en la misma carpeta:
// adb.exe no arranca sin AdbWinApi.dll al lado, y esta
// necesita AdbWinUsbApi.dll para hablar con el USB por
// WinUSB. Por eso `bundled_dir()` exige los 4 ficheros
// presentes en la misma carpeta antes de devolverla.

use std::path::PathBuf;

use crate::core::assets::{bundled_dirs, resolve_present, verify_present};

/// Los 4 ficheros de platform-tools (solo nombres). Sin
/// tamaño ni SHA-256 fijados (ver el encabezado): una versión
/// nueva del zip oficial no debe romper la resolución.
pub const PLATFORM_TOOLS_FILES: &[&str] = &[
    "adb.exe",
    "fastboot.exe",
    "AdbWinApi.dll",
    "AdbWinUsbApi.dll",
];

/// Carpetas base donde buscar `platform-tools/`: junto al
/// .exe primero (el layout del zip) y luego
/// `assets/platform-tools/` del repo (para correr el .exe
/// compilado por cargo).
pub fn asset_dirs() -> Vec<PathBuf> {
    bundled_dirs("platform-tools")
}

/// Primera carpeta base donde están TODOS los ficheros de la
/// tabla presentes (existen y no están vacíos). Err con lo
/// que falló en cada sitio si ninguna sirve.
fn dir_with_all_files_in(bases: &[PathBuf], files: &[&str]) -> Result<PathBuf, String> {
    let mut tried: Vec<String> = Vec::new();
    for base in bases {
        let mut failures: Vec<String> = Vec::new();
        for name in files {
            if let Err(error) = verify_present(&base.join(name)) {
                failures.push(error);
            }
        }
        if failures.is_empty() {
            return Ok(base.clone());
        }
        tried.push(format!("{}: {}", base.display(), failures.join("; ")));
    }
    if tried.is_empty() {
        return Err("sin carpetas base donde buscar platform-tools".to_string());
    }
    Err(format!(
        "no se encontró platform-tools presente en: {}",
        tried.join(" | ")
    ))
}

/// Carpeta platform-tools del zip (o del repo) con los 4
/// ficheros presentes.
pub fn bundled_dir() -> Result<PathBuf, String> {
    dir_with_all_files_in(&asset_dirs(), PLATFORM_TOOLS_FILES)
}

/// Ruta de un fichero de platform-tools (por nombre), por
/// presencia (existe y no está vacío). Err si el nombre no
/// está en la tabla o si el fichero falta o está vacío.
pub fn tool_path(name: &str) -> Result<PathBuf, String> {
    if !PLATFORM_TOOLS_FILES.contains(&name) {
        return Err(format!("{name} no está en la tabla de platform-tools"));
    }
    resolve_present(&asset_dirs(), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aleja-tool-test-adb-assets-{name}-{}",
            std::process::id()
        ))
    }

    fn write_file(dir: &PathBuf, name: &str, content: &[u8]) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, content).unwrap();
    }

    // Nombres de la tabla, para probar la resolución sin
    // los binarios reales.
    const TEST_FILES: &[&str] = &["adb.exe", "fastboot.exe"];

    #[test]
    fn platform_tools_table_is_sane() {
        // 4 entradas, nombres únicos (sin tamaños ni hashes:
        // la resolución es por presencia, ver el encabezado).
        assert_eq!(PLATFORM_TOOLS_FILES.len(), 4);
        let mut names: Vec<&str> = PLATFORM_TOOLS_FILES.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 4);
    }

    #[test]
    fn dir_with_all_files_needs_every_file_present() {
        let dir = test_dir("dir-all");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bases = vec![dir.clone()];
        // Vacía: no sirve.
        assert!(dir_with_all_files_in(&bases, TEST_FILES).is_err());
        // Solo un fichero: no sirve.
        write_file(&dir, "adb.exe", b"abc");
        assert!(dir_with_all_files_in(&bases, TEST_FILES).is_err());
        // Los dos, pero uno vacío: no sirve (vacío no es
        // un fichero presente).
        write_file(&dir, "fastboot.exe", b"");
        assert!(dir_with_all_files_in(&bases, TEST_FILES).is_err());
        // Los dos con contenido: sirve.
        write_file(&dir, "fastboot.exe", b"x");
        assert_eq!(
            dir_with_all_files_in(&bases, TEST_FILES).unwrap(),
            dir
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_with_all_files_falls_back_to_second_base() {
        let first = test_dir("dir-fallback-a");
        let second = test_dir("dir-fallback-b");
        for dir in [&first, &second] {
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
        }
        write_file(&first, "adb.exe", b"abc");
        write_file(&second, "adb.exe", b"abc");
        write_file(&second, "fastboot.exe", b"x");
        let bases = vec![first.clone(), second.clone()];
        assert_eq!(
            dir_with_all_files_in(&bases, TEST_FILES).unwrap(),
            second
        );
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn tool_path_rejects_unknown_name() {
        assert!(tool_path("nope.exe").is_err());
    }

    #[test]
    fn bundled_dir_checks_real_files_are_present() {
        // Los 4 ficheros reales que build.rs descarga en
        // assets/platform-tools/: existen y no están vacíos.
        // No se comprueba tamaño ni hash (la resolución es
        // por presencia: el zip oficial cambia de versión).
        // No usa el fallback por ruta del .exe; resuelve
        // contra la raíz del repo en tiempo de compilación.
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let base = manifest.join("assets").join("platform-tools");
        assert!(
            base.is_dir(),
            "assets/platform-tools no existe: build.rs debería haberlo descargado"
        );
        for name in PLATFORM_TOOLS_FILES {
            let path = base.join(name);
            assert!(path.is_file(), "{name} no está en assets/platform-tools");
            verify_present(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        }
    }
}
