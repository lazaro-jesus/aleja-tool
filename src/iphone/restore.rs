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

use std::path::PathBuf;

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
pub fn suggest_cryptex_size_from_log(
    real_mib: u64,
    free_mib: u64,
    needed_mib: u64,
) -> Option<u64> {
    let declared = real_mib as i128 + free_mib as i128 - needed_mib as i128
        + CRYPTEX_LOG_MARGIN_MIB as i128;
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
            let real: u64 = real_part
                .split_whitespace()
                .next()?
                .parse()
                .ok()?;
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
        assert_eq!(args.last().unwrap(), "iPhone16,1_27.0.1_24A446_Restore.ipsw");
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
        assert_eq!(
            suggest_cryptex_size_from_log(5752, 6634, 6040),
            Some(6496)
        );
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
        let output = "22:47:29 Declaring Cryptex1,SystemOSSize as 6500 MiB (real size 5752 MiB) ...\n";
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
}
