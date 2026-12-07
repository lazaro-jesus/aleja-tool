// assets.rs — assets en disco (modelo zip): búsqueda y
// verificación.
//
// Los binarios que la herramienta necesita (DA/payloads MTK,
// platform-tools) ya no van embebidos en el .exe: viajan en
// el zip junto a él (carpetas `mtk-da/` y `platform-tools/`).
// Este módulo es la parte compartida: dónde buscarlos y cómo
// verificar que el fichero es el esperado (tamaño + SHA-256)
// antes de usarlo. Un fichero cambiado, corrupto o a medias
// se rechaza con un error claro, nunca se usa a ciegas.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// SHA-256 en hex de unos bytes. Solo para los tests (en
/// producción se hashea el fichero con `sha256_hex_file`).
#[cfg(test)]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// SHA-256 en hex de un fichero, leyéndolo por bloques (sin
/// cargarlo entero en memoria: hay DA de 22 MB).
pub fn sha256_hex_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|error| format!("abrir {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|error| format!("leer {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Carpetas base donde buscar una carpeta de assets (`mtk-da`,
/// `platform-tools`), en orden: junto al .exe primero (el
/// layout del zip) y luego `assets/` del repo (para correr el
/// .exe compilado por cargo sin empaquetar). El .exe de cargo
/// vive en `target/debug/` (2 niveles hasta la raíz) o en
/// `target/<triple>/release/` (3 niveles): se prueban las dos
/// subidas, así el mismo código vale para los dos layouts.
pub fn bundled_dirs(folder: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(3);
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            dirs.push(exe_dir.join(folder));
            if let Some(root) = exe_dir.ancestors().nth(2) {
                dirs.push(root.join("assets").join(folder));
            }
            if let Some(root) = exe_dir.ancestors().nth(3) {
                dirs.push(root.join("assets").join(folder));
            }
        }
    }
    dirs
}

/// Verifica que el fichero es el esperado: tamaño primero
/// (barato) y luego SHA-256. Un fichero a medias, corrupto o
/// de otra versión se rechaza con el motivo.
pub fn verify_file(path: &Path, expected_size: u64, expected_sha256: &str) -> Result<(), String> {
    let meta = fs::metadata(path)
        .map_err(|error| format!("{}: no se pudo leer ({error})", path.display()))?;
    if meta.len() != expected_size {
        return Err(format!(
            "{}: tamaño {} (esperado {})",
            path.display(),
            meta.len(),
            expected_size
        ));
    }
    let actual = sha256_hex_file(path)?;
    if actual != expected_sha256 {
        return Err(format!(
            "{}: SHA-256 {} (esperado {}) — fichero cambiado o corrupto",
            path.display(),
            actual,
            expected_sha256
        ));
    }
    Ok(())
}

/// Resuelve un fichero en las carpetas base, en orden: la
/// primera donde exista y pase la verificación (tamaño +
/// SHA-256). Un fichero presente pero que no coincide no
/// bloquea la búsqueda: se sigue con la siguiente base (por
/// ejemplo, la copia del zip está corrupta pero la del repo
/// está bien). Si ninguna sirve, Err con el fichero y lo que
/// falló en cada sitio, para que el mensaje diga dónde se
/// buscó y por qué no valió.
pub fn resolve_in(
    bases: &[PathBuf],
    rel: &str,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<PathBuf, String> {
    let mut tried: Vec<String> = Vec::new();
    for base in bases {
        let path = base.join(rel);
        match verify_file(&path, expected_size, expected_sha256) {
            Ok(()) => return Ok(path),
            Err(error) => tried.push(error),
        }
    }
    if tried.is_empty() {
        return Err(format!(
            "no se encontró {rel}: sin carpetas base donde buscar"
        ));
    }
    Err(format!(
        "no se encontró {rel} verificado en: {}",
        tried.join("; ")
    ))
}

/// Verifica que el fichero existe y no está vacío, sin mirar
/// su contenido: para assets cuya fuente es siempre el sitio
/// oficial (platform-tools de Google), donde fijar tamaño y
/// SHA-256 rompería la resolución con cada versión nueva del
/// zip. Un fichero a medias o corrupto lo caza el CRC del zip
/// al descargar (build.rs), no esta comprobación.
pub fn verify_present(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path)
        .map_err(|error| format!("{}: no se pudo leer ({error})", path.display()))?;
    if meta.len() == 0 {
        return Err(format!("{}: fichero vacío", path.display()));
    }
    Ok(())
}

/// Resuelve un fichero en las carpetas base, en orden: la
/// primera donde exista y no esté vacío. Como `resolve_in`
/// pero sin verificar tamaño ni SHA-256 (ver
/// `verify_present`).
pub fn resolve_present(bases: &[PathBuf], rel: &str) -> Result<PathBuf, String> {
    let mut tried: Vec<String> = Vec::new();
    for base in bases {
        let path = base.join(rel);
        match verify_present(&path) {
            Ok(()) => return Ok(path),
            Err(error) => tried.push(error),
        }
    }
    if tried.is_empty() {
        return Err(format!(
            "no se encontró {rel}: sin carpetas base donde buscar"
        ));
    }
    Err(format!(
        "no se encontró {rel} presente en: {}",
        tried.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aleja-tool-test-core-assets-{name}-{}",
            std::process::id()
        ))
    }

    fn write_file(dir: &Path, rel: &str, content: &[u8]) -> PathBuf {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
        path
    }

    // "abc": SHA-256 ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad.
    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(sha256_hex(b"abc"), ABC_SHA256);
    }

    #[test]
    fn bundled_dirs_has_at_least_one() {
        // Junto al .exe siempre se propone (current_exe existe
        // en los tests); los respaldos del repo dependen de
        // dónde viva el binario de test.
        assert!(!bundled_dirs("mtk-da").is_empty());
    }

    #[test]
    fn verify_file_accepts_matching_file() {
        let dir = test_dir("verify-ok");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = write_file(&dir, "a.bin", b"abc");
        assert!(verify_file(&path, 3, ABC_SHA256).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_file_rejects_wrong_size_and_hash_and_missing() {
        let dir = test_dir("verify-bad");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = write_file(&dir, "a.bin", b"abc");
        // Tamaño distinto.
        assert!(verify_file(&path, 4, ABC_SHA256).is_err());
        // Hash distinto (mismo tamaño).
        let wrong = "00".repeat(32);
        assert!(verify_file(&path, 3, &wrong).is_err());
        // Ausente.
        assert!(verify_file(&dir.join("nope.bin"), 3, ABC_SHA256).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_in_finds_first_base() {
        let first = test_dir("resolve-first-a");
        let second = test_dir("resolve-first-b");
        for dir in [&first, &second] {
            let _ = fs::remove_dir_all(dir);
            fs::create_dir_all(dir).unwrap();
        }
        write_file(&first, "a.bin", b"abc");
        write_file(&second, "a.bin", b"abc");
        let bases = vec![first.clone(), second.clone()];
        assert_eq!(
            resolve_in(&bases, "a.bin", 3, ABC_SHA256).unwrap(),
            first.join("a.bin")
        );
        let _ = fs::remove_dir_all(&first);
        let _ = fs::remove_dir_all(&second);
    }

    #[test]
    fn resolve_in_falls_back_to_second_base() {
        let first = test_dir("resolve-fallback-a");
        let second = test_dir("resolve-fallback-b");
        for dir in [&first, &second] {
            let _ = fs::remove_dir_all(dir);
            fs::create_dir_all(dir).unwrap();
        }
        // En la primera base el fichero está corrupto: se
        // sigue con la segunda, donde está bien.
        write_file(&first, "a.bin", b"xyz");
        write_file(&second, "a.bin", b"abc");
        let bases = vec![first.clone(), second.clone()];
        assert_eq!(
            resolve_in(&bases, "a.bin", 3, ABC_SHA256).unwrap(),
            second.join("a.bin")
        );
        let _ = fs::remove_dir_all(&first);
        let _ = fs::remove_dir_all(&second);
    }

    #[test]
    fn resolve_in_missing_names_all_locations() {
        let first = test_dir("resolve-missing-a");
        let second = test_dir("resolve-missing-b");
        for dir in [&first, &second] {
            let _ = fs::remove_dir_all(dir);
            fs::create_dir_all(dir).unwrap();
        }
        let bases = vec![first.clone(), second.clone()];
        let error = resolve_in(&bases, "a.bin", 3, ABC_SHA256).unwrap_err();
        // El error nombra el fichero y los dos sitios.
        assert!(error.contains("a.bin"), "{error}");
        assert!(error.contains(&first.display().to_string()), "{error}");
        assert!(error.contains(&second.display().to_string()), "{error}");
        let _ = fs::remove_dir_all(&first);
        let _ = fs::remove_dir_all(&second);
    }

    #[test]
    fn resolve_in_mismatch_everywhere_is_an_error() {
        let first = test_dir("resolve-mismatch-a");
        let _ = fs::remove_dir_all(&first);
        fs::create_dir_all(&first).unwrap();
        write_file(&first, "a.bin", b"xyz");
        let bases = vec![first.clone()];
        let error = resolve_in(&bases, "a.bin", 3, ABC_SHA256).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        let _ = fs::remove_dir_all(&first);
    }

    #[test]
    fn verify_present_accepts_non_empty_and_rejects_empty_or_missing() {
        let dir = test_dir("present");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let present = write_file(&dir, "a.bin", b"abc");
        assert!(verify_present(&present).is_ok());
        let empty = write_file(&dir, "b.bin", b"");
        assert!(verify_present(&empty).is_err());
        assert!(verify_present(&dir.join("nope.bin")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_present_finds_first_base_with_a_non_empty_file() {
        let first = test_dir("present-first-a");
        let second = test_dir("present-first-b");
        for dir in [&first, &second] {
            let _ = fs::remove_dir_all(dir);
            fs::create_dir_all(dir).unwrap();
        }
        // En la primera base el fichero está vacío: se sigue
        // con la segunda, donde está con contenido.
        write_file(&first, "a.bin", b"");
        write_file(&second, "a.bin", b"abc");
        let bases = vec![first.clone(), second.clone()];
        assert_eq!(
            resolve_present(&bases, "a.bin").unwrap(),
            second.join("a.bin")
        );
        let _ = fs::remove_dir_all(&first);
        let _ = fs::remove_dir_all(&second);
    }
}
