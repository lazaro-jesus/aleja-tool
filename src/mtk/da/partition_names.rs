// mtk/da/partition_names.rs — Nombres de partición que la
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
/// Partición seccfg (estado de bloqueo del equipo).
pub const SECCFG_PARTITION_NAME: &str = "seccfg";
/// Partición del preloader (primer cargador; su escritura
/// exige cabecera EMMC_BOOT/UFS_BOOT, ver
/// DaSession::write_partition).
pub const PRELOADER_PARTITION_NAME: &str = "preloader";
