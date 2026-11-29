// firmware_tar — Flasheo de firmware Samsung en .tar/.tar.md5 por Odin.
//
// Los firmwares Samsung casi siempre vienen como .tar.md5 (o .tar
// si son modificados), con los 5 archivos de siempre: BL, AP, CP,
// CSC (o HOME_CSC) y USERDATA (opcional). Cada archivo es un tar
// con las imágenes de sus particiones (.img crudas o .img.lz4).
// Este módulo los lee y los flashea por el camino Odin que ya
// existe (OdinSession::flash / flash_lz4 / flash_lz4_compressed),
// en una sola sesión y en orden de slot: BL, AP, CP, CSC, USERDATA.
//
// Reglas (órdenes del usuario y reglas del repo):
// - El md5 de los .tar.md5 NO se verifica por defecto (regla del
//   usuario; verificarlo demora como en Odin 3: hay que hashear
//   el fichero entero, y un AP pesa 2,5 GB). El panel trae
//   "Check MD5" (opt-in, OFF por defecto): con él encendido,
//   cada .tar.md5 se verifica antes de flashear (verify_tar_md5:
//   md5 del cuerpo contra el hex del trailer final). Sin él, el
//   trailer solo se quita para que el parser del tar no lo vea.
//   MD5 está roto criptográficamente: aquí solo comprueba que el
//   fichero no se descargó corrupto, que es para lo que Samsung
//   lo pone.
// - Cada entrada del tar se mapea a su partición por nombre en el
//   PIT (nombre de partición o flash_filename, sin distinguir
//   mayúsculas). Las entradas sin partición en el PIT se saltan
//   con mensaje, nunca se flashean a ciegas.
// - Repartición OPCIONAL (casilla "Re-partition", por defecto
//   NO): con ella encendida, el .pit que traiga el CSC se envía
//   por 0x65 (como samloader-rs) ANTES que las particiones, y
//   el mapeo se hace contra ese PIT nuevo. Apagada, el .pit se
//   omite del plan ("omitido: repartition desactivado") y el
//   flasheo usa la tabla PIT actual del teléfono
//   (comportamiento tipo HOME_CSC). Separada del borrado: se
//   puede reparticionar sin borrar, y borrar sin reparticionar.
// - Borrado OPCIONAL (casilla "NAND erase", por defecto NO):
//   cubre la imagen USERDATA del firmware y GARANTIZA el borrado
//   con NandErase 0x64/0x07 al final del flasheo: aunque no se
//   flasheen CSC ni USERDATA, con la casilla encendida se ejecuta
//   al final de las particiones, dentro de la misma sesión y
//   antes del reinicio final, el borrado de userdata con el
//   comando verificado NandErase 0x64/0x07 (el mismo de
//   OdinSession::erase_userdata(), reutilizado, no duplicado).
//   Con el borrado apagado, la imagen userdata se omite del plan
//   ("omitido: borrado desactivado") y no hay NandErase.
//   La acción separada "Erase userdata" (NandErase 0x64/0x07) no
//   cambia: ya es opt-in por sí misma.
// - En Odin NO se puede respaldar el contenido antes de escribir
//   (no hay comando de lectura verificado): solo se respalda el
//   PIT, como en el resto de flasheos Odin. La UI y la consola lo
//   dicen tal cual.
// - En dry-run solo se valida y se anota el plan, sin escribir:
//   lo hacen los métodos de OdinSession, que ya lo respetan
//   (incluido send_pit).
// - Selección por partición (checkboxes en la ventana de
//   confirmación de la GUI, lista numerada en la consola): las
//   entradas desmarcadas se saltan con motivo "deselected by
//   user", tanto en el plan que se muestra como en el flasheo
//   (map_plan_to_pit es el único filtro). El .pit no se puede
//   desmarcar: la repartición la controla la casilla de repartition.
// - El flasheo se detiene en el primer fallo: tras una partición
//   fallida (o un PIT rechazado) no se sigue escribiendo.
// - El flasheo va por streaming: cada entrada se lee por slices
//   de 30 MiB desde el tar o el fichero, sin cargar la imagen
//   entera en RAM (tampoco en LZ4: se descomprime por bloques
//   al slice en curso). Los tars se leen por entradas
//   (streaming), no el fichero entero de golpe.
//
// El lector de tar es el crate `tar` (0.4.46, última estable):
// maneja ustar, GNU longname y pax, y se detiene en los dos
// bloques cero del final del tar.




// Layout: los slots (slots.rs), el md5 de .tar.md5 (md5.rs),
// el plan de flasheo y sus tipos (plan.rs), el mapeo contra
// el PIT (mapping.rs), la inspección de tars (inspect.rs) y
// el flasheo en sí (flash.rs); los tests en tests.rs. Las
// rutas públicas no cambian: `crate::samsung::firmware_tar::
// inspect_firmware_file`, etc.

mod flash;
mod inspect;
mod mapping;
mod md5;
mod plan;
mod run;
mod slots;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use self::flash::flash_firmware_slots;
#[allow(unused_imports)]
pub use self::flash::flash_firmware_slots_with_plans;
#[allow(unused_imports)]
pub use self::inspect::inspect_firmware_file;
#[allow(unused_imports)]
pub use self::mapping::{
    compare_pit_with_device, find_pit_entry_for, map_plan_to_pit,
    partition_base_from_entry_name, read_firmware_entry_bytes, resolve_mapping_pit,
    PitDiff, PitPartitionChange,
};
#[allow(unused_imports)]
pub use self::md5::{
    firmware_tar_effective_len, md5_trailer_len, verify_tar_md5, verify_tar_md5_with_progress,
    MD5_TRAILER_LEN,
};
#[allow(unused_imports)]
pub use self::plan::{
    FirmwareFlashReport, FlashSelection, FlashedEntry, MappedEntry, MappedPlan,
    MappingPit, PlannedEntry, SkippedEntry, should_reboot_after_flash,
};
#[allow(unused_imports)]
pub(crate) use self::run::{
    run_tar_flash, FlashableEntry, TarFlashInput, TarFlashLang, TarFlashMsg, TarFlashUi,
};
#[allow(unused_imports)]
pub use self::slots::{
    autofill_slots, classify_firmware_file, collect_enabled_slots, FirmwareSlot,
};
