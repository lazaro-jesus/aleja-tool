// core/partition_names.rs — Nombres de partición que la
// herramienta resuelve por GPT/PMT.
//
// Una sola fuente de verdad: cualquier código que busque una
// de estas particiones por nombre usa estas constantes, no un
// literal "frp" / "userdata" / "seccfg" repetido por ahí. La
// comparación de nombres es insensible a mayúsculas en ASCII
// (GptTable::find y PmtTable::find), así que el literal en
// minúsculas vale para todas las variantes.

/// Partición FRP (Factory Reset Protection).
pub const FRP_PARTITION_NAME: &str = "frp";
/// Partición de datos de usuario (factory reset la borra).
pub const USERDATA_PARTITION_NAME: &str = "userdata";
/// La PMT de MTK abrevia userdata como USRDATA: es la misma
/// partición con otra ortografía (no otra partición). La GPT
/// la llama "userdata" y la PMT "USRDATA"; cualquier código
/// que busque userdata en una PMT debe probar ambas (ver
/// procedures::find_partition_spelling).
pub const USERDATA_PMT_ALIAS: &str = "USRDATA";
/// Partición misc: lleva el BCB (bootloader_message) que el
/// bootloader lee al arrancar (ver mtk::bcb). Patch Misc
/// escribe ahí el BCB de wipe_data; la PMT la trae como
/// "MISC" en mayúsculas, como el resto de nombres.
pub const MISC_PARTITION_NAME: &str = "misc";

/// `true` si `name` es la partición de datos de usuario, por
/// su nombre de GPT ("userdata") o su alias de PMT ("USRDATA").
/// Sin distinguir mayúsculas y sin espacios alrededor: usar
/// siempre este helper en vez de comparar con una sola de las
/// dos constantes, o la UI y el plan discrepan cuando la tabla
/// trae el alias (el checkbox de backup sparse y la advertencia
/// de factory reset se escondían con "USRDATA").
pub fn is_userdata_name(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case(USERDATA_PARTITION_NAME)
        || name.eq_ignore_ascii_case(USERDATA_PMT_ALIAS)
}

/// Particiones críticas: perder su contenido deja el equipo
/// sin arranque o sin IMEI/calibración, sin vía de
/// recuperación por flasheo normal. NUNCA se sobrescriben
/// con ceros por Odin (ese transporte no puede leer el
/// contenido para respaldarlo) y en consola exigen una
/// confirmación explícita adicional. frp y persistent NO
/// están aquí: son el objetivo del borrado FRP.
pub const CRITICAL_PARTITION_NAMES: &[&str] = &[
    "preloader",
    "bootloader",
    "sbl1",
    "aboot",
    "pgpt",
    "sgpt",
    "nvram",
    "nvdata",
    "efs",
    "sec_efs",
    "protect1",
    "protect2",
    "seccfg",
];

/// `true` si `name` es una partición crítica (ver
/// CRITICAL_PARTITION_NAMES). Sin distinguir mayúsculas y
/// sin espacios alrededor: usar siempre este helper en vez
/// de comparar con un literal.
pub fn is_critical_partition_name(name: &str) -> bool {
    let name = name.trim();
    CRITICAL_PARTITION_NAMES
        .iter()
        .any(|critical| name.eq_ignore_ascii_case(critical))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_userdata_name_accepts_both_spellings() {
        assert!(is_userdata_name("userdata"));
        assert!(is_userdata_name("USRDATA"));
        assert!(is_userdata_name("UserData"));
        assert!(is_userdata_name(" userdata "));
        assert!(is_userdata_name(" usrdata"));
        assert!(!is_userdata_name("frp"));
        assert!(!is_userdata_name(""));
        assert!(!is_userdata_name("userdata2"));
    }

    #[test]
    fn is_critical_partition_name_matches_known_criticals() {
        assert!(is_critical_partition_name("preloader"));
        assert!(is_critical_partition_name("PGPT"));
        assert!(is_critical_partition_name(" nvdata "));
        assert!(is_critical_partition_name("seccfg"));
        assert!(is_critical_partition_name("SEC_EFS"));
        assert!(!is_critical_partition_name("frp"));
        assert!(!is_critical_partition_name("persistent"));
        assert!(!is_critical_partition_name("boot"));
        assert!(!is_critical_partition_name(""));
    }
}
/// Partición seccfg (estado de bloqueo del equipo).
pub const SECCFG_PARTITION_NAME: &str = "seccfg";
/// Partición del preloader (primer cargador; su escritura
/// exige cabecera EMMC_BOOT/UFS_BOOT, ver
/// DaSession::write_partition).
pub const PRELOADER_PARTITION_NAME: &str = "preloader";
