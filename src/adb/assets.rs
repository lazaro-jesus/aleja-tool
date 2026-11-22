// assets.rs — platform-tools en disco (modelo zip).
//
// Los 4 binarios (adb.exe, fastboot.exe, AdbWinApi.dll,
// AdbWinUsbApi.dll) los descarga build.rs del zip oficial de
// Google (si faltan en assets/platform-tools/) y aquí ya NO
// se incrustan en el .exe: viajan en el zip junto a él
// (aleja-tool.exe + platform-tools/) y se resuelven en disco
// con verificación de tamaño + SHA-256 contra la tabla de
// abajo. Si un fichero falta o está cambiado/corrupto, la
// resolución falla con un error que dice qué fichero y dónde
// se buscó, y el llamador (cli.rs) pasa a buscar una
// instalación existente de platform-tools.
//
// Las DLLs van JUNTO a adb.exe en la misma carpeta:
// adb.exe no arranca sin AdbWinApi.dll al lado, y esta
// necesita AdbWinUsbApi.dll para hablar con el USB por
// WinUSB. Por eso `bundled_dir()` exige los 4 ficheros
// verificados en la misma carpeta antes de devolverla.

use std::path::PathBuf;

use crate::core::assets::{bundled_dirs, resolve_in, verify_file};

/// (nombre, tamaño en bytes, SHA-256 en minúsculas). Hashes
/// calculados en 2026-11-22 de los ficheros que build.rs
/// descarga del zip oficial de Google. Si platform-tools se
/// actualiza, hay que actualizar esta tabla; si no, la
/// resolución rechaza los ficheros nuevos.
pub const PLATFORM_TOOLS_FILES: &[(&str, u64, &str)] = &[
    (
        "adb.exe",
        8_273_560,
        "b4a6b455702684652cccf7b46258b29e653538904359a58fd4931cf3ef286b3f",
    ),
    (
        "fastboot.exe",
        2_429_080,
        "b2d9cbff4ce9ae7eb448cfc831bafc867935f50f5be38f8f81057fd7eb3b8d86",
    ),
    (
        "AdbWinApi.dll",
        108_184,
        "c1d653030b4bde65d3e07e4d0b0979e17be56df1436cdd15528630f27808050d",
    ),
    (
        "AdbWinUsbApi.dll",
        73_368,
        "0710e894d9b40f71a670c13c694079d564c92c1279da382cfe4850983aaebe1b",
    ),
];

/// Carpetas base donde buscar `platform-tools/`: junto al
/// .exe primero (el layout del zip) y luego
/// `assets/platform-tools/` del repo (para correr el .exe
/// compilado por cargo).
pub fn asset_dirs() -> Vec<PathBuf> {
    bundled_dirs("platform-tools")
}

/// Primera carpeta base donde están TODOS los ficheros de la
/// tabla verificados (tamaño + SHA-256). Err con lo que
/// falló en cada sitio si ninguna sirve.
fn dir_with_all_files_in(
    bases: &[PathBuf],
    files: &[(&str, u64, &str)],
) -> Result<PathBuf, String> {
    let mut tried: Vec<String> = Vec::new();
    for base in bases {
        let mut failures: Vec<String> = Vec::new();
        for (name, size, sha256) in files {
            if let Err(error) = verify_file(&base.join(name), *size, sha256) {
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
        "no se encontró platform-tools verificado en: {}",
        tried.join(" | ")
    ))
}

/// Carpeta platform-tools del zip (o del repo) con los 4
/// ficheros verificados.
pub fn bundled_dir() -> Result<PathBuf, String> {
    dir_with_all_files_in(&asset_dirs(), PLATFORM_TOOLS_FILES)
}

/// Ruta de un fichero de platform-tools (por nombre), con
/// verificación de tamaño + SHA-256. Err si el nombre no
/// está en la tabla o si el fichero falta o no coincide.
pub fn tool_path(name: &str) -> Result<PathBuf, String> {
    let Some((_, size, sha256)) = PLATFORM_TOOLS_FILES
        .iter()
        .find(|(file_name, _, _)| *file_name == name)
    else {
        return Err(format!("{name} no está en la tabla de platform-tools"));
    };
    resolve_in(&asset_dirs(), name, *size, sha256)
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

    // Tabla pequeña con hashes conocidos, para probar la
    // resolución sin los binarios reales.
    const TEST_FILES: &[(&str, u64, &str)] = &[
        (
            "adb.exe",
            3,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "fastboot.exe",
            0,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
    ];

    #[test]
    fn platform_tools_table_is_sane() {
        // 4 entradas, nombres únicos, tamaños > 0 y hashes
        // de 64 hex en minúsculas.
        assert_eq!(PLATFORM_TOOLS_FILES.len(), 4);
        let mut names: Vec<&str> = PLATFORM_TOOLS_FILES
            .iter()
            .map(|(name, _, _)| *name)
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 4);
        for (name, size, sha256) in PLATFORM_TOOLS_FILES {
            assert!(*size > 0, "{name} sin tamaño");
            assert_eq!(sha256.len(), 64, "{name} sin hash de 64 hex");
            assert!(
                sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "{name} con hash no-hex o en mayúsculas"
            );
        }
    }

    #[test]
    fn dir_with_all_files_needs_every_file_verified() {
        let dir = test_dir("dir-all");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bases = vec![dir.clone()];
        // Vacía: no sirve.
        assert!(dir_with_all_files_in(&bases, TEST_FILES).is_err());
        // Solo un fichero: no sirve.
        write_file(&dir, "adb.exe", b"abc");
        assert!(dir_with_all_files_in(&bases, TEST_FILES).is_err());
        // Los dos, pero uno corrupto: no sirve.
        write_file(&dir, "fastboot.exe", b"xyz");
        assert!(dir_with_all_files_in(&bases, TEST_FILES).is_err());
        // Los dos bien: sirve.
        write_file(&dir, "fastboot.exe", b"");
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
        write_file(&second, "fastboot.exe", b"");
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
    fn bundled_dir_checks_real_files_against_the_table() {
        // La tabla contra los ficheros reales que build.rs
        // descarga en assets/platform-tools/: si un hash de
        // la tabla está mal, este test lo caza. No usa el
        // fallback por ruta del .exe; resuelve contra la raíz
        // del repo en tiempo de compilación.
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let base = manifest.join("assets").join("platform-tools");
        assert!(
            base.is_dir(),
            "assets/platform-tools no existe: build.rs debería haberlo descargado"
        );
        for (name, size, sha256) in PLATFORM_TOOLS_FILES {
            let path = base.join(name);
            assert!(path.is_file(), "{name} no está en assets/platform-tools");
            verify_file(&path, *size, sha256)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
        }
    }
}
