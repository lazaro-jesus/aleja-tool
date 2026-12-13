// assets.rs — binarios de libimobiledevice en disco
// (modelo zip, igual que platform-tools en adb/assets.rs).
//
// El motor iPhone son CLIs de libimobiledevice compilados
// para Windows (MinGW/UCRT64) que viajan en el zip junto
// al .exe (carpeta `libimobiledevice/`), y se resuelven
// en disco por presencia (existen y no están vacíos), SIN
// verificar tamaño ni SHA-256: la fuente es un zip
// "latest" que cambia cada semana y fijar hashes rompería
// la resolución con cada versión nueva (misma razón que
// platform-tools).
//
// Dos grupos (ver ENGINE.md en el repo, con las fuentes
// exactas y los hashes verificados):
// - Base (zip jrjr/libimobiledevice-windows, 45 ficheros):
//   para resolverla bastan los 8 ejecutables que usa el
//   módulo (ideviceinfo, idevice_id,
//   ideviceenterrecovery, idevicediagnostics,
//   idevicescreenshot, idevicesyslog, idevicecrashreport,
//   idevicebackup2)
//   + las 6 DLLs de su cierre de dependencias verificado
//   con objdump (ver el encabezado de BASE_FILES).
// - Extendida (paquetes MSYS2 UCRT64, 15 ficheros):
//   idevicerestore + irecovery y sus DLLs. Sin ella no
//   hay restore ni DFU por irecovery: el panel lo dice
//   claro en vez de fallar a ciegas.
// - Apps (paquete MSYS2 UCRT64, 1 fichero):
//   ideviceinstaller. Sin él no hay gestión de apps: el
//   panel lo dice claro. Su única DLL fuera de la base,
//   libzip.dll, ya está en el grupo extendido (la usa
//   también idevicerestore).
//
// Los binarios de Apple (Apple Mobile Device Support, el
// driver usbaapl64) NO se empaquetan: son software
// propietario de Apple y los instala el usuario (ver
// cli::apple_mobile_device_status). Tampoco se empaquetan
// IPSW (firmware firmado por Apple, uno por modelo).

use std::path::{Path, PathBuf};

use crate::core::assets::{bundled_dirs, resolve_present, verify_present};

/// Carpeta del motor iPhone junto al .exe / en el repo.
pub const LIBIMOBILEDEVICE_DIR: &str = "libimobiledevice";

/// Ejecutables del motor que usa el módulo.
pub const CORE_TOOLS: &[&str] = &[
    "ideviceinfo.exe",
    "idevice_id.exe",
    "ideviceenterrecovery.exe",
    "idevicediagnostics.exe",
    "idevicescreenshot.exe",
    "idevicesyslog.exe",
    "idevicecrashreport.exe",
    "idevicebackup2.exe",
];

/// Ejecutables del motor extendido (restore y DFU).
pub const RESTORE_TOOLS: &[&str] = &["idevicerestore.exe", "irecovery.exe"];

/// Ejecutables de la gestión de apps (MSYS2 UCRT64,
/// paquete mingw-w64-ucrt-x86_64-ideviceinstaller-1.1.1-2).
/// Cierre verificado con objdump: libimobiledevice-1.0,
/// libplist-2.0 (base), libzip, libbz2-1, liblzma-5 y zlib1.
pub const APPS_TOOLS: &[&str] = &["ideviceinstaller.exe"];

/// DLLs adicionales necesarias para cargar ideviceinstaller.
pub const APPS_DLLS: &[&str] = &["libzip.dll", "libbz2-1.dll", "liblzma-5.dll", "zlib1.dll"];

/// DLLs del cierre de dependencias de los 8 ejecutables
/// base, verificado con objdump sobre el zip jrjr
/// v20261206-74585f8:
/// - ideviceinfo.exe → libimobiledevice-1.0, libplist-2.0
/// - idevice_id.exe, ideviceenterrecovery.exe →
///   libimobiledevice-1.0
/// - idevicediagnostics.exe → libimobiledevice-1.0,
///   libplist-2.0
/// - idevicescreenshot.exe → libimobiledevice-1.0
/// - idevicesyslog.exe → libimobiledevice-1.0,
///   libimobiledevice-glue-1.0, libplist-2.0
/// - idevicecrashreport.exe → libimobiledevice-1.0,
///   libimobiledevice-glue-1.0, libplist-2.0
/// - idevicebackup2.exe → libimobiledevice-1.0,
///   libimobiledevice-glue-1.0, libplist-2.0
/// - libimobiledevice-1.0.dll → glue, plist, ssl-4,
///   usbmuxd-2.0
/// - libusbmuxd-2.0.dll → glue, plist
/// - libssl-4-x64.dll va con libcrypto-4-x64.dll (par
///   OpenSSL del mismo bundle).
/// libtatsu.dll NO está aquí: la carga dinámica
/// idevicerestore (TSS), así que es del grupo extendido.
pub const BASE_DLLS: &[&str] = &[
    "libimobiledevice-1.0.dll",
    "libplist-2.0.dll",
    "libimobiledevice-glue-1.0.dll",
    "libssl-4-x64.dll",
    "libcrypto-4-x64.dll",
    "libusbmuxd-2.0.dll",
];

/// DLLs del motor extendido (paquetes MSYS2 UCRT64),
/// cierre verificado con objdump:
/// - idevicerestore.exe → libcurl-4, libirecovery-1.0,
///   libz-1, libzip (+ base: imobiledevice, plist,
///   crypto-4)
/// - libcurl-4.dll → libngtcp2-16,
///   libngtcp2_crypto_ossl-0, libz-1 (+ DLLs del bundle
///   jrjr: brotlidec, idn2, nghttp2/3, psl, ssh2, ssl-4,
///   zstd)
/// - libngtcp2_crypto_ossl-0.dll → libssl-3-x64 (OpenSSL
///   3, distinto del 4 del bundle: el paquete ngtcp2 no
///   se recompiló tras el cambio a OpenSSL 4)
/// - libzip.dll → libbz2-1, liblzma-5, zlib1
/// - irecovery.exe → libirecovery-1.0, libreadline8
/// - libreadline8.dll → libtermcap-0
/// - libtatsu.dll la carga idevicerestore en runtime (TSS).
pub const EXTENDED_DLLS: &[&str] = &[
    "libirecovery-1.0.dll",
    "libcurl-4.dll",
    "libngtcp2-16.dll",
    "libngtcp2_crypto_ossl-0.dll",
    "libz-1.dll",
    "libzip.dll",
    "libbz2-1.dll",
    "liblzma-5.dll",
    "libreadline8.dll",
    "libtermcap-0.dll",
    "libssl-3-x64.dll",
    "libcrypto-3-x64.dll",
    "libtatsu.dll",
];

/// Todos los ficheros base (ejecutables + DLLs).
pub fn base_files() -> Vec<&'static str> {
    let mut files: Vec<&'static str> = Vec::new();
    files.extend_from_slice(CORE_TOOLS);
    files.extend_from_slice(BASE_DLLS);
    files
}

/// Todos los ficheros extendidos (ejecutables + DLLs).
pub fn extended_files() -> Vec<&'static str> {
    let mut files: Vec<&'static str> = Vec::new();
    files.extend_from_slice(RESTORE_TOOLS);
    files.extend_from_slice(EXTENDED_DLLS);
    files
}

/// Ejecutable y cierre de DLLs del motor de apps.
pub fn apps_files() -> Vec<&'static str> {
    APPS_TOOLS.iter().chain(APPS_DLLS).copied().collect()
}

/// Ficheros de apps que FALTAN en la carpeta base (por
/// nombre). Vacío = gestión de apps disponible.
pub fn missing_apps_files() -> Vec<&'static str> {
    let Ok(dir) = bundled_dir() else {
        // Sin base no hay apps que comprobar: el
        // llamador ya informa de la base.
        return Vec::new();
    };
    missing_apps_files_in(&dir)
}

fn missing_apps_files_in(dir: &Path) -> Vec<&'static str> {
    apps_files()
        .into_iter()
        .filter(|name| verify_present(&dir.join(name)).is_err())
        .collect()
}

/// True si la gestión de apps está disponible
/// (ideviceinstaller.exe y sus DLLs presentes).
pub fn apps_ready() -> bool {
    bundled_dir().is_ok() && missing_apps_files().is_empty()
}

/// Carpetas base donde buscar `libimobiledevice/`: junto
/// al .exe primero (el layout del zip) y luego
/// `assets/libimobiledevice/` del repo (para correr el
/// .exe compilado por cargo).
pub fn asset_dirs() -> Vec<PathBuf> {
    bundled_dirs(LIBIMOBILEDEVICE_DIR)
}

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
        return Err("sin carpetas base donde buscar libimobiledevice".to_string());
    }
    Err(format!(
        "no se encontró libimobiledevice presente en: {}",
        tried.join(" | ")
    ))
}

/// Carpeta libimobiledevice del zip (o del repo) con los
/// ficheros base presentes.
pub fn bundled_dir() -> Result<PathBuf, String> {
    dir_with_all_files_in(&asset_dirs(), &base_files())
}

/// Herramientas base que FALTAN (por nombre). Vacío =
/// motor base completo. A diferencia de
/// missing_extended_files, aquí la ausencia de la carpeta
/// base significa que faltan TODAS (el informe no debe
/// afirmar que el motor está completo sin haberlo
/// comprobado): cada herramienta se busca en todas las
/// carpetas base, no solo en la que tiene todos los
/// ficheros.
pub fn missing_core_tools() -> Vec<&'static str> {
    missing_core_tools_in(&asset_dirs())
}

/// Variante testeable de missing_core_tools con las
/// carpetas dadas (ver dir_with_all_files_in).
fn missing_core_tools_in(dirs: &[PathBuf]) -> Vec<&'static str> {
    CORE_TOOLS
        .iter()
        .copied()
        .filter(|name| resolve_present(dirs, name).is_err())
        .collect()
}

/// Ficheros extendidos que FALTAN en la carpeta base (por
/// nombre). Vacío = motor completo (restore y DFU
/// disponibles).
pub fn missing_extended_files() -> Vec<&'static str> {
    let Ok(dir) = bundled_dir() else {
        // Sin base no hay extendido que comprobar: el
        // llamador ya informa de la base.
        return Vec::new();
    };
    extended_files()
        .into_iter()
        .filter(|name| verify_present(&dir.join(name)).is_err())
        .collect()
}

/// True si el motor extendido está completo (restore y DFU
/// por irecovery disponibles).
pub fn extended_ready() -> bool {
    bundled_dir().is_ok() && missing_extended_files().is_empty()
}

/// Ruta de un ejecutable del motor (base, extendido o
/// apps), por presencia. Err si el nombre no está en las
/// tablas o si el fichero falta o está vacío.
pub fn tool_path(name: &str) -> Result<PathBuf, String> {
    if !CORE_TOOLS.contains(&name) && !RESTORE_TOOLS.contains(&name) && !APPS_TOOLS.contains(&name)
    {
        return Err(format!("{name} no está en la tabla de libimobiledevice"));
    }
    resolve_present(&asset_dirs(), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aleja-tool-test-iphone-assets-{name}-{}",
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

    #[test]
    fn base_and_extended_tables_have_no_duplicates() {
        let mut base = base_files();
        base.sort_unstable();
        base.dedup();
        assert_eq!(base.len(), CORE_TOOLS.len() + BASE_DLLS.len());
        let mut extended = extended_files();
        extended.sort_unstable();
        extended.dedup();
        assert_eq!(extended.len(), RESTORE_TOOLS.len() + EXTENDED_DLLS.len());
        // Ningún fichero en los dos grupos.
        for name in &base {
            assert!(!extended.contains(name), "{name} está en los dos grupos");
        }
        // El ejecutable de apps no comparte archivos con
        // los otros grupos; sus DLLs son dependencias runtime.
        let apps = apps_files();
        assert_eq!(apps.len(), APPS_TOOLS.len() + APPS_DLLS.len());
        for name in &apps {
            assert!(!base.contains(name), "{name} está en base y en apps");
            if APPS_TOOLS.contains(name) {
                assert!(!extended.contains(name), "{name} está en apps y extendido");
            }
        }
    }

    #[test]
    fn dir_with_all_files_needs_every_file_present() {
        let dir = test_dir("dir-all");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bases = vec![dir.clone()];
        let files = ["ideviceinfo.exe", "libplist-2.0.dll"];
        assert!(dir_with_all_files_in(&bases, &files).is_err());
        write_file(&dir, "ideviceinfo.exe", b"abc");
        assert!(dir_with_all_files_in(&bases, &files).is_err());
        write_file(&dir, "libplist-2.0.dll", b"");
        assert!(dir_with_all_files_in(&bases, &files).is_err());
        write_file(&dir, "libplist-2.0.dll", b"x");
        assert_eq!(dir_with_all_files_in(&bases, &files).unwrap(), dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_path_rejects_unknown_name() {
        assert!(tool_path("nope.exe").is_err());
        assert!(tool_path("adb.exe").is_err());
    }

    #[test]
    fn core_tools_are_eight_and_restore_tools_are_two() {
        assert_eq!(CORE_TOOLS.len(), 8);
        assert_eq!(RESTORE_TOOLS.len(), 2);
        assert_eq!(APPS_TOOLS.len(), 1);
        assert_eq!(APPS_TOOLS[0], "ideviceinstaller.exe");
        assert_eq!(APPS_DLLS.len(), 4);
    }

    #[test]
    fn missing_apps_files_requires_the_full_runtime_dependency_set() {
        let dir = test_dir("missing-app-deps");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(missing_apps_files_in(&dir), apps_files());

        for name in apps_files() {
            write_file(&dir, name, b"x");
        }
        assert!(missing_apps_files_in(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_core_tools_lists_absent_tools_only() {
        let dir = test_dir("missing-core");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dirs = vec![dir.clone()];
        // Sin nada: faltan las 8.
        assert_eq!(missing_core_tools_in(&dirs).len(), CORE_TOOLS.len());
        // Con una presente: faltan 7 y no está en la lista.
        write_file(&dir, "ideviceinfo.exe", b"x");
        let missing = missing_core_tools_in(&dirs);
        assert_eq!(missing.len(), CORE_TOOLS.len() - 1);
        assert!(!missing.contains(&"ideviceinfo.exe"));
        assert!(missing.contains(&"idevice_id.exe"));
        // Sin carpetas: faltan todas (el informe no afirma
        // que el motor está completo sin comprobarlo).
        assert_eq!(missing_core_tools_in(&[]).len(), CORE_TOOLS.len());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
