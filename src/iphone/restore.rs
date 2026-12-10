// restore.rs — actualizar/restaurar un iPhone con IPSW
// firmado por Apple, vía `idevicerestore`.
//
// Solo IPSW firmado por Apple para el modelo exacto: no hay
// downgrade más allá de lo firmado ni IPSW modificado.
// La actualización por defecto PRESERVA los datos del
// usuario (sin `-e`); el borrado completo (`-e`) es una
// opción aparte que la GUI pide confirmar.
//
// El override del tamaño declarado del cryptex
// (IDEVICERESTORE_CRYPTEX_SIZE_MIB) es SOLO del fork con
// el parche de 3SENN, no del idevicerestore upstream: con
// el binario sin parchear la variable se ignora en
// silencio. El módulo la pasa como variable de entorno del
// proceso hijo solo cuando el usuario la activa (nunca
// forzada), y la confirmación es la línea del registro
// "Declaring Cryptex1,SystemOSSize as N MiB (real size M
// MiB)" (ver cryptex_override_confirmed): si esa línea no
// sale, el binario no tiene el parche y el override no se
// aplicó.
//
// El override solo tiene sentido cuando el registro de un
// intento anterior muestra `install_splat` con "Failed
// preallocation due to space" (error 100/1110, equipo casi
// lleno): declarar un tamaño MAYOR hace que el preflight
// de espacio del teléfono reporte poco espacio, el teléfono
// ejecuta su limpieza de poco espacio y la preasignación
// real (que usa el tamaño real de la imagen) cabe. Sin ese
// fallo en el registro, no se usa.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};

use crate::core::cancel::cancel_requested;

/// Variable de entorno del parche de 3SENN (solo en el
/// idevicerestore con el parche aplicado).
pub const CRYPTEX_SIZE_ENV: &str = "IDEVICERESTORE_CRYPTEX_SIZE_MIB";

/// Variante de restauración para la actualización que
/// preserva datos.
pub const RESTORE_VARIANT_UPDATE: &str = "Customer Upgrade Install (IPSW)";

/// Offset del cálculo de tamaño sugerido sin registro: el
/// tamaño real del cryptex + 748 MiB (el caso verificado de
/// 3SENN: real 5752 MiB, declarado 6500 MiB).
pub const CRYPTEX_SUGGEST_OFFSET_MIB: u64 = 748;

/// Margen del cálculo con registro: el tamaño declarado
/// deja el SpaceNeededForRestore 150 MiB por encima del
/// espacio libre, para que el preflight reporte poco
/// espacio y se dispare la limpieza.
///
/// La vía de sugerencia desde el registro de un intento
/// fallido (suggest_cryptex_size_from_log + parse_space_check
/// + parse_cryptex_real_size_mib) aún no la usa ningún
/// panel: es API para el seguimiento (leer el tamaño del
/// registro de un restore fallido) y está cubierta por
/// tests.
#[allow(dead_code)]
pub const CRYPTEX_LOG_MARGIN_MIB: u64 = 150;

/// Opciones de una actualización/restauración.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreOptions {
    /// Ruta al .ipsw firmado por Apple para el modelo.
    pub ipsw: PathBuf,
    /// ECID del equipo (hex "0x…" o decimal), si se conoce.
    /// Sin ECID, idevicerestore lo lee del equipo en
    /// Recovery.
    pub ecid: Option<String>,
    /// true = borrado completo (`-e`, DESTRUYE los datos).
    /// false = actualización que preserva datos (defecto).
    pub erase: bool,
    /// Tamaño declarado del cryptex en MiB (override del
    /// parche 3SENN). None = comportamiento upstream.
    pub cryptex_size_mib: Option<u64>,
    /// SHA-1 esperado del IPSW (40 hex), si el usuario lo
    /// teclea. None = solo se calcula y se muestra.
    pub expected_sha1: Option<String>,
}

/// Tamaño sugerido sin registro: real + 748 MiB.
pub fn suggest_cryptex_size_mib(real_mib: u64) -> u64 {
    real_mib.saturating_add(CRYPTEX_SUGGEST_OFFSET_MIB)
}

/// Tamaño sugerido con los números de un registro de
/// intento fallido: real + (libre − necesario) + 150 MiB,
/// de forma que el SpaceNeededForRestore declarado quede
/// 150 MiB por encima del espacio libre. None si el
/// resultado no supera el tamaño real (el equipo está tan
/// lleno que ni el override ayuda: no hay nada que
/// declarar).
#[allow(dead_code)]
pub fn suggest_cryptex_size_from_log(real_mib: u64, free_mib: u64, needed_mib: u64) -> Option<u64> {
    let declared =
        real_mib as i128 + free_mib as i128 - needed_mib as i128 + CRYPTEX_LOG_MARGIN_MIB as i128;
    if declared <= real_mib as i128 || declared <= 0 {
        return None;
    }
    Some(declared as u64)
}

/// Valida un tamaño declarado: tiene que ser mayor que
/// cero, y si se conoce el tamaño real, mayor que él
/// (declarar menos no dispara la limpieza y no sirve de
/// nada). Err con el motivo, para mostrarlo en el panel.
pub fn validate_cryptex_size_mib(value: u64, real_mib: Option<u64>) -> Result<(), String> {
    if value == 0 {
        return Err("el tamaño declarado tiene que ser mayor que 0 MiB".to_string());
    }
    if let Some(real) = real_mib {
        if value <= real {
            return Err(format!(
                "el tamaño declarado ({value} MiB) tiene que ser mayor que el tamaño real ({real} MiB): si no, la limpieza de poco espacio no se dispara"
            ));
        }
    }
    Ok(())
}

/// Nombre del manifiesto dentro del IPSW (en la raíz del
/// ZIP): sin él no es un IPSW válido.
pub const IPSW_MANIFEST: &str = "BuildManifest.plist";

/// Valida un .ipsw local ANTES de lanzar idevicerestore y
/// devuelve su SHA-1 calculado en minúsculas, para
/// mostrarlo en el log/panel. Si se pasa un SHA-1
/// esperado, tiene que coincidir con el calculado.
///
/// El único que comprobaba el IPSW hasta ahora era el
/// teléfono: idevicerestore fallaba a mitad del restore
/// con un IPSW malo o equivocado. Este chequeo evita
/// tocar el equipo con un fichero que ya se sabe malo.
///
/// El hash esperado NO se saca de ningún índice web (el
/// índice de ipsw.me es justo el del bug del aviso
/// `--latest`): solo vale si lo teclea el usuario o viene
/// de Apple.
pub fn validate_ipsw(path: &Path, expected_sha1: Option<&str>) -> Result<String, String> {
    if !path.is_file() {
        return Err(format!("no existe el fichero: {}", path.display()));
    }
    let file = File::open(path)
        .map_err(|error| format!("no se pudo abrir {}: {error}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("{} no es un ZIP válido: {error}", path.display()))?;
    if archive.by_name(IPSW_MANIFEST).is_err() {
        return Err(format!(
            "{} no trae {IPSW_MANIFEST}: no es un IPSW válido",
            path.display()
        ));
    }
    drop(archive);
    let sha1 = ipsw_sha1(path)?;
    if let Some(expected) = expected_sha1 {
        let expected: String = expected
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        if !expected.is_empty() {
            if expected.len() != 40 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(
                    "el SHA-1 esperado tiene que ser 40 caracteres hexadecimales".to_string(),
                );
            }
            if expected != sha1 {
                return Err(format!(
                    "el SHA-1 del IPSW no coincide con el esperado: calculado {sha1}, esperado {expected}"
                ));
            }
        }
    }
    Ok(sha1)
}

/// SHA-1 de un fichero por streaming (bloques de 1 MiB,
/// sin cargarlo entero en RAM: un IPSW son varios GB).
/// La cancelación del usuario se comprueba entre bloques.
fn ipsw_sha1(path: &Path) -> Result<String, String> {
    let mut file = File::open(path)
        .map_err(|error| format!("no se pudo abrir {}: {error}", path.display()))?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        if cancel_requested() {
            return Err("validación del IPSW cancelada por el usuario".to_string());
        }
        let n = file
            .read(&mut buffer)
            .map_err(|error| format!("no se pudo leer {}: {error}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(to_hex(hasher.finalize().as_slice()))
}

/// Bytes a hexadecimal en minúsculas.
fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Argumentos de `idevicerestore` para estas opciones, sin
/// el binario. El IPSW va al final. La actualización que
/// preserva datos lleva `--variant "Customer Upgrade
/// Install (IPSW)"`; el borrado lleva `-e` y no lleva
/// variante.
pub fn idevicerestore_args(options: &RestoreOptions) -> Vec<String> {
    let mut args: Vec<String> = vec!["-y".to_string(), "-P".to_string()];
    if let Some(ecid) = &options.ecid {
        if !ecid.is_empty() {
            args.push("-i".to_string());
            args.push(ecid.clone());
        }
    }
    if options.erase {
        args.push("-e".to_string());
    } else {
        args.push("--variant".to_string());
        args.push(RESTORE_VARIANT_UPDATE.to_string());
    }
    args.push(options.ipsw.to_string_lossy().into_owned());
    args
}

/// ¿Confirmó el registro que el override se aplicó? El
/// idevicerestore con el parche escribe la línea
/// "Declaring Cryptex1,SystemOSSize as N MiB (real size M
/// MiB)". Devuelve (declarado, real) si aparece, o None si
/// el binario no tiene el parche (o el override no se
/// activó).
pub fn cryptex_override_confirmed(output: &str) -> Option<(u64, u64)> {
    for line in output.lines() {
        if let Some(rest) = line.split("Declaring Cryptex1,SystemOSSize as ").nth(1) {
            let mut parts = rest.split_whitespace();
            let declared: u64 = parts.next()?.parse().ok()?;
            // "... MiB (real size M MiB)".
            let real_part = rest.split("(real size ").nth(1)?;
            let real: u64 = real_part.split_whitespace().next()?.parse().ok()?;
            return Some((declared, real));
        }
    }
    None
}

/// Espacio del preflight de un registro: la línea
/// "SpaceNeededForRestore: 6040 MB ContainerFreeSpace:
/// 6634 MB" devuelve (necesario, libre) en MiB.
#[allow(dead_code)]
pub fn parse_space_check(output: &str) -> Option<(u64, u64)> {
    for line in output.lines() {
        if let Some(rest) = line.split("SpaceNeededForRestore: ").nth(1) {
            let mut parts = rest.split_whitespace();
            let needed: u64 = parts.next()?.parse().ok()?;
            let free_part = rest.split("ContainerFreeSpace: ").nth(1)?;
            let free: u64 = free_part.split_whitespace().next()?.parse().ok()?;
            return Some((needed, free));
        }
    }
    None
}

/// Tamaño real del cryptex del registro: la línea
/// "Size of Cryptex1,SystemOS is 5752 MB" devuelve 5752.
#[allow(dead_code)]
pub fn parse_cryptex_real_size_mib(output: &str) -> Option<u64> {
    for line in output.lines() {
        if let Some(rest) = line.split("Size of Cryptex1,SystemOS is ").nth(1) {
            let size: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(size);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update_options() -> RestoreOptions {
        RestoreOptions {
            ipsw: PathBuf::from("iPhone16,1_27.0.1_24A446_Restore.ipsw"),
            ecid: Some("0x1234ABCD".to_string()),
            erase: false,
            cryptex_size_mib: None,
            expected_sha1: None,
        }
    }

    #[test]
    fn update_args_use_variant_and_no_erase() {
        let args = idevicerestore_args(&update_options());
        assert_eq!(
            args,
            vec![
                "-y",
                "-P",
                "-i",
                "0x1234ABCD",
                "--variant",
                "Customer Upgrade Install (IPSW)",
                "iPhone16,1_27.0.1_24A446_Restore.ipsw",
            ]
        );
    }

    #[test]
    fn erase_args_use_erase_and_no_variant() {
        let mut options = update_options();
        options.erase = true;
        let args = idevicerestore_args(&options);
        assert!(args.contains(&"-e".to_string()));
        assert!(!args.iter().any(|arg| arg == "--variant"));
    }

    #[test]
    fn args_without_ecid_skip_it() {
        let mut options = update_options();
        options.ecid = None;
        let args = idevicerestore_args(&options);
        assert!(!args.iter().any(|arg| arg == "-i"));
        assert_eq!(
            args.last().unwrap(),
            "iPhone16,1_27.0.1_24A446_Restore.ipsw"
        );
    }

    #[test]
    fn suggest_without_log_adds_748() {
        assert_eq!(suggest_cryptex_size_mib(5752), 6500);
        assert_eq!(suggest_cryptex_size_mib(5892), 6640);
    }

    #[test]
    fn suggest_from_log_matches_the_verified_case() {
        // Caso 3SENN: real 5752, libre 6634, necesario 6040
        // → 5752 + (6634 − 6040) + 150 = 6496.
        assert_eq!(suggest_cryptex_size_from_log(5752, 6634, 6040), Some(6496));
    }

    #[test]
    fn suggest_from_log_returns_none_when_it_cannot_help() {
        // Necesario muy por encima de libre + real + 150:
        // el declarado no superaría el real.
        assert_eq!(suggest_cryptex_size_from_log(5752, 1000, 9000), None);
    }

    #[test]
    fn validate_rejects_zero_and_not_greater_than_real() {
        assert!(validate_cryptex_size_mib(0, None).is_err());
        assert!(validate_cryptex_size_mib(5752, Some(5752)).is_err());
        assert!(validate_cryptex_size_mib(5000, Some(5752)).is_err());
        assert!(validate_cryptex_size_mib(6500, Some(5752)).is_ok());
        assert!(validate_cryptex_size_mib(6500, None).is_ok());
    }

    #[test]
    fn override_confirmation_parses_the_log_line() {
        let output =
            "22:47:29 Declaring Cryptex1,SystemOSSize as 6500 MiB (real size 5752 MiB) ...\n";
        assert_eq!(cryptex_override_confirmed(output), Some((6500, 5752)));
        assert_eq!(cryptex_override_confirmed("sin la línea\n"), None);
    }

    #[test]
    fn space_check_parses_needed_and_free() {
        let output = "SpaceNeededForRestore: 6040 MB ContainerFreeSpace: 6634 MB  Sufficient space available for upgrade install\n";
        assert_eq!(parse_space_check(output), Some((6040, 6634)));
        assert_eq!(parse_space_check("sin datos\n"), None);
    }

    #[test]
    fn cryptex_real_size_parses_from_log() {
        let output = "ramrod_splat_get_total_cryptex_size: Size of Cryptex1,SystemOS is 5752 MB\n";
        assert_eq!(parse_cryptex_real_size_mib(output), Some(5752));
        assert_eq!(parse_cryptex_real_size_mib("nada\n"), None);
    }

    /// Directorio temporal único para los IPSW de prueba.
    fn ipsw_test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aleja-ipsw-test-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// Construye un ZIP en memoria: con o sin
    /// BuildManifest.plist en la raíz.
    fn ipsw_zip_bytes(with_manifest: bool) -> Vec<u8> {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            if with_manifest {
                writer.start_file(IPSW_MANIFEST, options).unwrap();
                writer
                    .write_all(b"<?xml version=\"1.0\"?><plist></plist>")
                    .unwrap();
            }
            writer.start_file("other.txt", options).unwrap();
            writer.write_all(b"hola").unwrap();
            writer.finish().unwrap();
        }
        buf.into_inner()
    }

    /// SHA-1 en minúsculas de unos bytes (para el valor
    /// esperado de los tests).
    fn sha1_of(bytes: &[u8]) -> String {
        let mut hasher = Sha1::new();
        hasher.update(bytes);
        to_hex(hasher.finalize().as_slice())
    }

    #[test]
    fn validate_ipsw_rejects_missing_file() {
        let error =
            validate_ipsw(Path::new("/no/existe/restore.ipsw"), None).expect_err("fichero ausente");
        assert!(error.contains("no existe el fichero"), "{error}");
    }

    #[test]
    fn validate_ipsw_rejects_non_zip() {
        let dir = ipsw_test_dir("no-zip");
        let path = dir.join("restore.ipsw");
        std::fs::write(&path, b"esto no es un zip").unwrap();
        let error = validate_ipsw(&path, None).expect_err("basura");
        assert!(error.contains("no es un ZIP válido"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_ipsw_rejects_zip_without_manifest() {
        let dir = ipsw_test_dir("sin-manifiesto");
        let path = dir.join("restore.ipsw");
        std::fs::write(&path, ipsw_zip_bytes(false)).unwrap();
        let error = validate_ipsw(&path, None).expect_err("sin manifiesto");
        assert!(error.contains(IPSW_MANIFEST), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_ipsw_accepts_zip_with_manifest_and_returns_sha1() {
        let dir = ipsw_test_dir("bueno");
        let path = dir.join("restore.ipsw");
        let bytes = ipsw_zip_bytes(true);
        std::fs::write(&path, &bytes).unwrap();
        let sha1 = validate_ipsw(&path, None).expect("IPSW bueno");
        assert_eq!(sha1, sha1_of(&bytes));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_ipsw_rejects_mismatched_expected_sha1() {
        let dir = ipsw_test_dir("distinto");
        let path = dir.join("restore.ipsw");
        std::fs::write(&path, ipsw_zip_bytes(true)).unwrap();
        let error = validate_ipsw(&path, Some("0000000000000000000000000000000000000000"))
            .expect_err("SHA-1 distinto");
        assert!(error.contains("no coincide"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_ipsw_accepts_matching_expected_sha1_case_insensitive() {
        let dir = ipsw_test_dir("igual");
        let path = dir.join("restore.ipsw");
        let bytes = ipsw_zip_bytes(true);
        std::fs::write(&path, &bytes).unwrap();
        // Mayúsculas y espacios: se normaliza antes de
        // comparar.
        let expected = sha1_of(&bytes).to_uppercase();
        let expected = format!("  {expected}  ");
        assert!(validate_ipsw(&path, Some(&expected)).is_ok());
        // Vacío = no se compara.
        assert!(validate_ipsw(&path, Some("   ")).is_ok());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_ipsw_rejects_malformed_expected_sha1() {
        let dir = ipsw_test_dir("mal-formato");
        let path = dir.join("restore.ipsw");
        std::fs::write(&path, ipsw_zip_bytes(true)).unwrap();
        for bad in [
            "corto",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "a".repeat(41).as_str(),
        ] {
            let error = validate_ipsw(&path, Some(bad)).expect_err("SHA-1 mal formado");
            assert!(error.contains("40 caracteres hexadecimales"), "{error}");
        }
        let _ = std::fs::remove_file(&path);
    }
}
