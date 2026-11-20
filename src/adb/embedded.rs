// embedded.rs — platform-tools embebido (adb.exe, fastboot.exe,
// AdbWinApi.dll, AdbWinUsbApi.dll).
//
// Los 4 binarios los descarga build.rs del zip oficial de Google
// (si faltan en assets/platform-tools/) y aquí se incrustan en
// el .exe con include_bytes!. En runtime se extraen a una
// carpeta caché y se reutilizan si coinciden en tamaño y hash
// SHA-256 con lo embebido; si la extracción junto al .exe falla
// (permisos), se prueba %LOCALAPPDATA%\ALEJA Tool\platform-tools
// (en Linux, ~/.local/share/aleja-tool/platform-tools).
//
// Las DLLs van JUNTO a adb.exe en la misma carpeta caché:
// adb.exe no arranca sin AdbWinApi.dll al lado, y esta necesita
// AdbWinUsbApi.dll para hablar con el USB por WinUSB. Sin
// platform-tools instalado, la copia embebida es la primera
// opción; si la extracción falla, cli.rs busca una instalación
// existente (PATH, ANDROID_HOME, %USERPROFILE%\platform-tools).

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use sha2::{Digest, Sha256};

/// Candado para que dos hilos (o dos tests) no extraigan a la
/// vez a la misma carpeta caché: la extracción es idempotente,
/// pero un lector a mitad de escritura vería un fichero a
/// medias y lo reescribiría en bucle.
static EXTRACT_LOCK: Mutex<()> = Mutex::new(());

/// adb.exe embebido (platform-tools, PE32).
pub const ADB_EXE: &[u8] = include_bytes!("../../assets/platform-tools/adb.exe");
/// fastboot.exe embebido (platform-tools, PE32).
pub const FASTBOOT_EXE: &[u8] = include_bytes!("../../assets/platform-tools/fastboot.exe");
/// AdbWinApi.dll embebida: sin ella adb.exe ni arranca.
pub const ADB_WIN_API_DLL: &[u8] = include_bytes!("../../assets/platform-tools/AdbWinApi.dll");
/// AdbWinUsbApi.dll embebida: puente WinUSB de AdbWinApi.dll.
pub const ADB_WIN_USB_API_DLL: &[u8] =
    include_bytes!("../../assets/platform-tools/AdbWinUsbApi.dll");

/// Los 4 ficheros embebidos, con su nombre en la carpeta caché.
pub const EMBEDDED_FILES: &[(&str, &[u8])] = &[
    ("adb.exe", ADB_EXE),
    ("fastboot.exe", FASTBOOT_EXE),
    ("AdbWinApi.dll", ADB_WIN_API_DLL),
    ("AdbWinUsbApi.dll", ADB_WIN_USB_API_DLL),
];

/// SHA-256 en hex de unos bytes (para comparar la caché con lo
/// embebido sin leer los 8 MB dos veces en memoria: se lee el
/// fichero y se hashea por bloques).
fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// ¿El fichero de la caché coincide con lo embebido? Tamaño
/// primero (barato) y luego SHA-256. Un fichero a medias o de
/// otra versión no pasa: se reescribe.
fn file_matches(path: &std::path::Path, embedded: &[u8]) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() != embedded.len() as u64 {
        return false;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    sha256_hex(&bytes) == sha256_hex(embedded)
}

/// Carpetas caché, en orden: junto al .exe primero (portable:
/// la herramienta en un USB lleva sus platform-tools consigo)
/// y la carpeta de datos del usuario como respaldo si no se
/// puede escribir junto al .exe.
pub fn cache_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(2);
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("platform-tools"));
        }
    }
    if cfg!(windows) {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            dirs.push(
                PathBuf::from(local)
                    .join("ALEJA Tool")
                    .join("platform-tools"),
            );
        }
    } else if let Ok(home) = std::env::var("HOME") {
        dirs.push(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("aleja-tool")
                .join("platform-tools"),
        );
    }
    dirs
}

/// Extrae la copia embebida a la primera carpeta caché que se
/// pueda escribir, reutilizando los ficheros que ya coincidan
/// (tamaño + SHA-256). Devuelve la carpeta con los 4 ficheros.
/// Si ninguna carpeta sirve, Err con el motivo (el llamador
/// pasa a buscar platform-tools instalado).
pub fn ensure_extracted() -> Result<PathBuf, String> {
    // Serializa extracciones concurrentes (dos tests, dos jobs):
    // la extracción es idempotente, pero un lector a mitad de
    // escritura vería un fichero a medias.
    let _lock = EXTRACT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut failures = Vec::new();
    for dir in cache_dirs() {
        match extract_to(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) => failures.push(format!("{}: {error}", dir.display())),
        }
    }
    Err(format!(
        "no se pudo extraer platform-tools embebido en ninguna carpeta caché ({})",
        failures.join("; ")
    ))
}

fn extract_to(dir: &std::path::Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("crear carpeta: {error}"))?;
    for (name, embedded) in EMBEDDED_FILES {
        let path = dir.join(name);
        if file_matches(&path, embedded) {
            continue;
        }
        fs::write(&path, embedded).map_err(|error| format!("escribir {name}: {error}"))?;
        if !file_matches(&path, embedded) {
            return Err(format!("{name} quedó distinto tras escribirlo"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn file_matches_detects_size_and_content() {
        let dir = std::env::temp_dir().join("aleja-tool-test-embedded");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("adb.exe");
        // Ausente: no coincide.
        assert!(!file_matches(&path, ADB_EXE));
        // Contenido distinto (aunque el tamaño coincida, el hash no).
        fs::write(&path, vec![0u8; ADB_EXE.len()]).unwrap();
        assert!(!file_matches(&path, ADB_EXE));
        // Contenido idéntico: coincide.
        fs::write(&path, ADB_EXE).unwrap();
        assert!(file_matches(&path, ADB_EXE));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_dirs_has_at_least_one() {
        // Junto al .exe siempre se propone (current_exe existe
        // en los tests); el respaldo depende del entorno.
        assert!(!cache_dirs().is_empty());
    }

    #[test]
    fn ensure_extracted_writes_all_four() {
        // Extrae a la primera carpeta caché (junto al .exe de
        // test, en target/debug/platform-tools) y comprueba que
        // los 4 ficheros quedan con el contenido embebido.
        let dir = ensure_extracted().unwrap();
        for (name, embedded) in EMBEDDED_FILES {
            assert!(
                file_matches(&dir.join(name), embedded),
                "{name} no coincide tras extraer"
            );
        }
    }
}
