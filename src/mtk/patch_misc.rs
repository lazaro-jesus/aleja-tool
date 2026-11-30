// patch_misc.rs — Patch Misc: formateo por recovery (BCB).
//
// Escribe en la partición `misc` el bloque de control del
// bootloader (BCB) `boot-recovery --wipe_data` (ver bcb.rs,
// formato público de AOSP): al reiniciar en modo Normal, el
// bootloader lee el BCB y entra en recovery, que formatea la
// userdata. Es el "Format Userdata (Patch Misc Partition)" de
// EFT Pro (GSMZone §2.4): más seguro que borrar la userdata
// cifrada a lo bruto, porque el formateo lo hace el recovery
// del propio teléfono.
//
// Orden del flujo (patch_misc_wipe_data):
//   1. resolver `misc` en GPT/PMT y exigir que mida al menos
//      1088 B (el BCB no cabe en menos);
//   2. backup de `misc` con el embudo existente
//      (backup_partition_before_erase, plan Raw — el nombre
//      dice "erase" porque el embudo nació en el borrado, no
//      porque esto borre nada); si el backup falla, no se
//      escribe nada;
//   3. escribir los 1088 B del BCB en el offset 0
//      (write_partition_any, despacho Legacy/XFlash);
//   4. verificar por readback: releer los primeros 1088 B
//      de `misc` y compararlos byte a byte; si no coinciden,
//      error con la instrucción de restaurar el backup y NO
//      reiniciar;
//   5. reiniciar en modo Normal (DaChainSession::finish():
//      legacy finish_with_bootmode(Normal), XFlash
//      shutdown(false, false, Normal)).
// El flujo NUNCA afirma que el formateo ocurrió: tras el
// reinicio el teléfono sale del modo DA y el formateo pasa
// en recovery sin que la herramienta lo vea; el log lo dice
// tal cual y dice qué comprobar después.
//
// Notas honestas del camino de escritura:
// - Legacy rellena la escritura a múltiplo de 512: el BCB de
//   1088 B se escribe como 1536 B (1088 del BCB + 448 ceros
//   en misc[1088..1536]); XFlash escribe exactamente los
//   1088 B. El backup de `misc` cubre la restauración en
//   ambos casos. Una `misc` de 1088..1535 B la rechaza el
//   chequeo de límites legacy antes de escribir nada.
// - La variante EDL queda aplazada (el log EDL muestra
//   "Reset Factory Default" sin escritura visible a `misc`).
// - El formato BCB es el público de AOSP y NO está
//   confirmado contra un equipo real: la puerta de hardware
//   (A125U1 o A505G) es la que lo confirma.

use std::fmt;
use std::path::PathBuf;

use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::GptTable;
use crate::core::partition_names::MISC_PARTITION_NAME;
use crate::core::pmt::PmtTable;

use super::bcb::{build_bcb_wipe_data, BCB_LEN};
use super::da::{erase_backup_plan, xf_user_area_params, EraseBackupPlan};
use super::da_chain::DaChainSession;
use super::procedures::{
    backup_partition_before_erase, partition_range, write_partition_any,
    BackupBeforeErase, BackupBeforeEraseError,
};

/// Opciones del flujo Patch Misc.
#[derive(Debug, Clone)]
pub struct PatchMiscOptions {
    /// Directorio donde guardar el backup de `misc` (None en
    /// dry-run: no se copia nada). Sin directorio no hay
    /// escritura: el backup es obligatorio.
    pub backup_dir: Option<PathBuf>,
    /// Dry-run: registra el plan completo sin escribir, leer
    /// ni reiniciar nada.
    pub dry_run: bool,
    /// hw_code del equipo, para el sidecar del backup.
    pub hw_code: Option<u16>,
}

/// El plan de Patch Misc, resuelto contra las tablas del
/// equipo (función pura, sin sesión: se prueba sin
/// hardware). Es lo que el dry-run registra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchMiscPlan {
    /// Nombre de la partición tal cual está en la tabla del
    /// equipo ("misc" en GPT, "MISC" en PMT).
    pub partition: String,
    /// Byte offset de `misc` en el flash.
    pub offset: u64,
    /// Tamaño en bytes de `misc`.
    pub size: u64,
    /// Plan de backup de `misc`: siempre Raw (el Skip es
    /// solo para userdata sin sparse).
    pub backup_plan: EraseBackupPlan,
}

/// Resultado de patch_misc_wipe_data: lo que se hizo (o se
/// planeó, en dry-run) y las líneas de log en inglés para
/// que la UI las muestre.
//
// Lo lee la GUI y la consola (ítems 2 y 3 del brief), que
// aún no están cableadas.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PatchMiscOutcome {
    /// Resumen del backup guardado (None en dry-run).
    pub backup_summary: Option<String>,
    /// True si fue dry-run (nada escrito ni reiniciado).
    pub dry_run: bool,
    /// True si el teléfono se reinició en modo Normal.
    pub rebooted: bool,
    /// Líneas de log (en inglés) del flujo.
    pub log: Vec<String>,
}

/// Por qué falló Patch Misc. Las tres variantes llevan
/// instrucciones distintas para el usuario, y no se pueden
/// colapsar en un solo error: abortar antes de escribir no
/// es lo mismo que un readback que no coincide (restaurar el
/// backup y NO reiniciar) ni que un reinicio fallido con el
/// BCB ya escrito y verificado (reiniciar a mano).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchMiscError {
    /// Aborto antes de escribir (o durante la escritura sin
    /// verificar): no hay nada escrito que restaurar; el
    /// backup, si se hizo, sigue intacto.
    Aborted(String),
    /// El readback no coincide con lo escrito: restaurar el
    /// backup de `misc` y NO reiniciar el teléfono.
    ReadbackMismatch(String),
    /// El BCB se escribió y se verificó por readback, pero el
    /// reinicio falló: reiniciar el teléfono a mano.
    RebootFailed(String),
}

impl fmt::Display for PatchMiscError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PatchMiscError::Aborted(message) => write!(f, "{message}"),
            PatchMiscError::ReadbackMismatch(message) => write!(f, "{message}"),
            PatchMiscError::RebootFailed(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for PatchMiscError {}

impl From<ChannelError> for PatchMiscError {
    fn from(error: ChannelError) -> Self {
        PatchMiscError::Aborted(error.to_string())
    }
}

/// Resuelve el plan de Patch Misc contra las tablas del
/// equipo: `misc` tiene que existir en GPT o PMT y medir al
/// menos 1088 B (el BCB). Función pura: el dry-run la usa
/// para registrar el plan sin tocar el equipo.
pub fn plan_patch_misc(
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
) -> Result<PatchMiscPlan, PatchMiscError> {
    let Some((offset, size)) = partition_range(gpt, pmt, MISC_PARTITION_NAME) else {
        return Err(PatchMiscError::Aborted(format!(
            "partition {MISC_PARTITION_NAME} not found in the GPT table or the PMT table"
        )));
    };
    if size < BCB_LEN as u64 {
        return Err(PatchMiscError::Aborted(format!(
            "partition {MISC_PARTITION_NAME} is too small: {size} bytes, need {BCB_LEN} bytes (the BCB does not fit)"
        )));
    }
    Ok(PatchMiscPlan {
        partition: misc_spelling(gpt, pmt),
        offset,
        size,
        backup_plan: erase_backup_plan(MISC_PARTITION_NAME, false),
    })
}

/// Nombre de `misc` tal cual está en la tabla del equipo
/// (GPT primero, PMT si no está en ella): la GPT la llama
/// "misc" y la PMT "MISC"; la escritura XFlash manda el
/// nombre a la DA, así que se usa la ortografía de la tabla,
/// no el literal. Si no está en ninguna tabla (el plan ya
/// habría fallado antes), el literal.
fn misc_spelling(gpt: Option<&GptTable>, pmt: Option<&PmtTable>) -> String {
    if let Some(table) = gpt {
        if let Some(partition) = table.find(MISC_PARTITION_NAME) {
            return partition.name.clone();
        }
    }
    if let Some(table) = pmt {
        if let Some(partition) = table.find(MISC_PARTITION_NAME) {
            return partition.name.clone();
        }
    }
    MISC_PARTITION_NAME.to_string()
}

/// Compara los bytes releídos de `misc` con el BCB escrito:
/// tienen que coincidir byte a byte en los 1088 B. Función
/// pura (se prueba sin hardware). Un readback corto es un
/// fallo de lectura, no un mismatch: tampoco se reinicia.
fn verify_readback(
    written: &[u8; BCB_LEN],
    read_back: &[u8],
) -> Result<(), PatchMiscError> {
    if read_back.len() != BCB_LEN {
        return Err(PatchMiscError::Aborted(format!(
            "readback of {MISC_PARTITION_NAME}: short read, got {} of {BCB_LEN} bytes; the BCB was not verified, do not reboot",
            read_back.len()
        )));
    }
    if read_back == written {
        return Ok(());
    }
    let first_diff = read_back
        .iter()
        .zip(written.iter())
        .position(|(got, expected)| got != expected)
        .unwrap_or(0);
    Err(PatchMiscError::ReadbackMismatch(format!(
        "readback of {MISC_PARTITION_NAME} does not match the BCB written (first difference at byte {first_diff}: got 0x{:02x}, expected 0x{:02x}). Restore the {MISC_PARTITION_NAME} backup and do NOT reboot the phone",
        read_back[first_diff], written[first_diff]
    )))
}

/// Relee los primeros 1088 B de `misc` para el readback. La
/// sesión decide cómo se lee: legacy por partición
/// (read_partition_any, GPT→PMT) y XFlash por read_data del
/// área de usuario (misma pareja storage/parttype que el
/// spot-check de procedures.rs).
fn readback_misc(
    session: &mut DaChainSession,
    plan: &PatchMiscPlan,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
) -> Result<Vec<u8>, PatchMiscError> {
    match session {
        DaChainSession::Legacy(session) => session
            .read_partition_any(&plan.partition, gpt, pmt, BCB_LEN as u64)
            .map_err(|error| {
                PatchMiscError::Aborted(format!(
                    "readback of {MISC_PARTITION_NAME} failed: {error}; the BCB was not verified, do not reboot"
                ))
            }),
        DaChainSession::XFlash(session) => {
            let Some(info) = session.storage_info.as_ref() else {
                return Err(PatchMiscError::Aborted(
                    "XFlash readback: no storage info (call get_storage_info() first)"
                        .to_string(),
                ));
            };
            let (storage, parttype) = xf_user_area_params(info.kind).map_err(|error| {
                PatchMiscError::Aborted(format!("XFlash readback: {error}"))
            })?;
            session
                .read_data(storage, parttype, plan.offset, BCB_LEN as u64)
                .map_err(|error| {
                    PatchMiscError::Aborted(format!(
                        "readback of {MISC_PARTITION_NAME} failed: {error}; the BCB was not verified, do not reboot"
                    ))
                })
        }
    }
}

/// Patch Misc (recovery wipe): backup de `misc` → escribir
/// el BCB de 1088 B en el offset 0 → verificar por readback
/// → reiniciar en modo Normal. El llamador ya pidió la
/// confirmación; aquí no se pregunta nada.
///
/// En dry-run registra el plan completo (backup → escribir
/// el BCB → readback → reiniciar en Normal → el recovery
/// formatea) sin escribir, leer ni reiniciar nada: la
/// escritura se anota en el plan de dry-run de la sesión
/// (write_partition_any valida y registra) y el readback y
/// el reinicio se saltan.
///
/// El resultado NO afirma que el formateo ocurrió: tras el
/// reinicio el teléfono sale del modo DA y el formateo pasa
/// en recovery sin que la herramienta lo vea. El log dice
/// qué comprobar después.
//
// Núcleo del ítem 1; lo usan la GUI y la consola (ítems 2 y
// 3 del brief), que aún no están cableadas.
#[allow(dead_code)]
pub fn patch_misc_wipe_data(
    session: &mut DaChainSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    options: &PatchMiscOptions,
) -> Result<PatchMiscOutcome, PatchMiscError> {
    // El flag de dry-run de la sesión lo pone el flujo
    // mismo (no se fía de que el llamador lo haya puesto):
    // en dry-run write_partition_any solo valida y registra.
    session.set_dry_run(options.dry_run);
    let plan = plan_patch_misc(gpt, pmt)?;
    let mut log = Vec::new();
    log.push(format!(
        "misc found: {} at offset 0x{:x}, {} bytes.",
        plan.partition, plan.offset, plan.size
    ));

    // Fase 1: backup de misc, con el embudo existente. El
    // nombre dice "erase" porque el embudo nació en el
    // borrado (procedures::backup_partition_before_erase);
    // aquí no se borra nada, solo se respalda antes de
    // escribir. Si el backup falla, no se escribe nada.
    let backup_summary = match backup_partition_before_erase(
        session,
        &plan.partition,
        false,
        gpt,
        pmt,
        options.backup_dir.as_deref(),
        options.dry_run,
        options.hw_code,
    ) {
        Ok(BackupBeforeErase::Saved(summary)) => {
            log.push(format!("Backup of misc saved: {summary}."));
            Some(summary)
        }
        Ok(BackupBeforeErase::RawPlanned) => {
            log.push("Backup plan: raw backup of misc (full partition).".to_string());
            None
        }
        Ok(BackupBeforeErase::Skipped) | Ok(BackupBeforeErase::SparsePlanned) => {
            return Err(PatchMiscError::Aborted(format!(
                "unexpected backup plan for {MISC_PARTITION_NAME} (expected Raw): refusing to write without a raw backup"
            )));
        }
        Err(BackupBeforeEraseError::NoDir) => {
            return Err(PatchMiscError::Aborted(
                "no backup directory: refusing to write misc without a backup".to_string(),
            ));
        }
        Err(BackupBeforeEraseError::Failed(error)) => {
            return Err(PatchMiscError::Aborted(format!(
                "backup of {MISC_PARTITION_NAME} failed: {error}; nothing was written"
            )));
        }
    };

    // Fase 2: escribir el BCB en el offset 0 de misc.
    let bcb = build_bcb_wipe_data();
    write_partition_any(session, &plan.partition, gpt, pmt, &bcb).map_err(|error| {
        PatchMiscError::Aborted(format!(
            "failed to write the BCB to {MISC_PARTITION_NAME}: {error}; nothing was verified"
        ))
    })?;

    if options.dry_run {
        log.push(format!(
            "Dry-run plan: write the {BCB_LEN}-byte BCB (boot-recovery --wipe_data) at offset 0 of misc."
        ));
        log.push("Dry-run plan: verify by readback (first 1088 bytes of misc, byte for byte).".to_string());
        log.push("Dry-run plan: reboot in Normal mode; the phone should enter recovery and wipe userdata.".to_string());
        log.push("Dry-run: nothing was written, read back or rebooted.".to_string());
        return Ok(PatchMiscOutcome {
            backup_summary,
            dry_run: true,
            rebooted: false,
            log,
        });
    }
    log.push(format!(
        "BCB ({BCB_LEN} bytes, boot-recovery --wipe_data) written at offset 0 of misc."
    ));

    // Fase 3: verificar por readback antes de reiniciar.
    let read_back = readback_misc(session, &plan, gpt, pmt)?;
    verify_readback(&bcb, &read_back)?;
    log.push(format!(
        "Readback OK: the first {BCB_LEN} bytes of misc match the BCB."
    ));

    // Fase 4: reiniciar en modo Normal (legacy
    // finish_with_bootmode(Normal), XFlash shutdown(false,
    // false, Normal) — ver DaChainSession::finish). El
    // bootloader lee el BCB y entra en recovery.
    if let Err(error) = session.finish() {
        return Err(PatchMiscError::RebootFailed(format!(
            "BCB written and verified by readback, but the reboot failed: {error}. Reboot the phone by hand; it should enter recovery and wipe userdata. If you want to cancel the wipe instead, restore the misc backup first and then reboot"
        )));
    }
    log.push("Rebooted in Normal mode; the phone should enter recovery and wipe userdata.".to_string());
    log.push("The wipe itself was NOT confirmed by this tool: the phone leaves DA mode on reboot and the format happens in recovery, unseen. Check that the phone enters recovery and formats userdata (first boot after a wipe takes a while). If it boots normally instead, restore the misc backup.".to_string());
    Ok(PatchMiscOutcome {
        backup_summary,
        dry_run: false,
        rebooted: true,
        log,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::gpt::{GptPartition, GptTable};
    use crate::core::pmt::{PmtPartition, PmtTable, PmtVariant};

    fn gpt_table_with_ranges(parts: &[(&str, u64, u64)]) -> GptTable {
        GptTable {
            sector_size: 512,
            partitions: parts
                .iter()
                .map(|(name, offset, size)| GptPartition {
                    name: name.to_string(),
                    type_guid: [0u8; 16],
                    unique_guid: [0u8; 16],
                    first_lba: offset / 512,
                    last_lba: (offset + size) / 512 - 1,
                    size_bytes: *size,
                    offset_bytes: *offset,
                })
                .collect(),
            disk_guid: [0u8; 16],
            first_usable_lba: 0,
            last_usable_lba: 0,
            header_lba: 0,
            alternate_lba: 0,
            backup: false,
        }
    }

    fn pmt_table_with_ranges(parts: &[(&str, u64, u64)]) -> PmtTable {
        PmtTable {
            variant: PmtVariant::Entry60,
            partitions: parts
                .iter()
                .map(|(name, offset, size)| PmtPartition {
                    name: name.to_string(),
                    offset_bytes: *offset,
                    size_bytes: *size,
                    flags: 0,
                    extra: None,
                })
                .collect(),
        }
    }

    #[test]
    fn plan_patch_misc_resolves_misc_from_gpt() {
        let gpt = gpt_table_with_ranges(&[("misc", 0x100000, 0x100000), ("frp", 0x200000, 0x100000)]);
        let plan = plan_patch_misc(Some(&gpt), None).expect("misc debe resolverse en la GPT");
        assert_eq!(plan.partition, "misc");
        assert_eq!(plan.offset, 0x100000);
        assert_eq!(plan.size, 0x100000);
        assert_eq!(plan.backup_plan, EraseBackupPlan::Raw);
    }

    #[test]
    fn plan_patch_misc_falls_back_to_pmt_with_its_spelling() {
        // Sin GPT: la PMT resuelve, con su ortografía "MISC".
        let pmt = pmt_table_with_ranges(&[("MISC", 0x80000, 0x80000)]);
        let plan = plan_patch_misc(None, Some(&pmt)).expect("misc debe resolverse en la PMT");
        assert_eq!(plan.partition, "MISC");
        assert_eq!(plan.offset, 0x80000);
        assert_eq!(plan.size, 0x80000);
        assert_eq!(plan.backup_plan, EraseBackupPlan::Raw);
    }

    #[test]
    fn plan_patch_misc_missing_misc_errors() {
        // Sin misc en ninguna tabla no hay plan: se aborta
        // antes de tocar nada (ni backup ni escritura).
        let gpt = gpt_table_with_ranges(&[("frp", 0x100000, 0x100000)]);
        let error =
            plan_patch_misc(Some(&gpt), None).expect_err("misc no está en la tabla");
        assert!(
            matches!(error, PatchMiscError::Aborted(_)),
            "misc ausente debe ser Aborted: {error}"
        );
        assert!(
            error.to_string().contains("misc"),
            "el error debe nombrar la partición: {error}"
        );
    }

    #[test]
    fn plan_patch_misc_misc_smaller_than_bcb_errors() {
        // Una misc de menos de 1088 B no admite el BCB.
        let gpt = gpt_table_with_ranges(&[("misc", 0x100000, 1024)]);
        let error =
            plan_patch_misc(Some(&gpt), None).expect_err("1024 B no admiten el BCB");
        assert!(
            matches!(error, PatchMiscError::Aborted(_)),
            "misc pequeña debe ser Aborted: {error}"
        );
        assert!(
            error.to_string().contains("too small"),
            "el error debe decir que es pequeña: {error}"
        );
    }

    #[test]
    fn plan_patch_misc_misc_exactly_bcb_size_is_accepted() {
        // El límite es inclusivo: 1088 B justos admiten el BCB
        // (el chequeo de límites legacy puede pedir más por su
        // relleno a 512, pero el plan no lo rechaza).
        let gpt = gpt_table_with_ranges(&[("misc", 0x100000, 1088)]);
        let plan = plan_patch_misc(Some(&gpt), None).expect("1088 B justos admiten el BCB");
        assert_eq!(plan.size, 1088);
    }

    #[test]
    fn backup_plan_for_misc_is_raw_not_skip() {
        // misc NO es userdata: el plan es Raw siempre, con o
        // sin sparse pedido (el Skip es solo para userdata).
        assert_eq!(
            erase_backup_plan(MISC_PARTITION_NAME, false),
            EraseBackupPlan::Raw
        );
        assert_eq!(
            erase_backup_plan(MISC_PARTITION_NAME, true),
            EraseBackupPlan::Raw
        );
        assert_eq!(erase_backup_plan("MISC", false), EraseBackupPlan::Raw);
    }

    #[test]
    fn verify_readback_accepts_matching_bytes() {
        let bcb = build_bcb_wipe_data();
        verify_readback(&bcb, &bcb).expect("el readback idéntico debe pasar");
    }

    #[test]
    fn verify_readback_rejects_a_single_differing_byte() {
        // Un solo byte distinto: mismatch, con la instrucción
        // de restaurar el backup y NO reiniciar.
        let bcb = build_bcb_wipe_data();
        let mut read_back = bcb;
        read_back[100] = 0xFF;
        let error = verify_readback(&bcb, &read_back).expect_err("un byte distinto es mismatch");
        assert!(
            matches!(error, PatchMiscError::ReadbackMismatch(_)),
            "debe ser ReadbackMismatch: {error}"
        );
        let message = error.to_string();
        assert!(message.contains("byte 100"), "debe decir el byte: {message}");
        assert!(
            message.contains("Restore the misc backup"),
            "debe pedir restaurar el backup: {message}"
        );
        assert!(
            message.contains("do NOT reboot"),
            "debe prohibir reiniciar: {message}"
        );
    }

    #[test]
    fn verify_readback_rejects_a_short_read() {
        // Lectura corta: no es un mismatch, es un fallo de
        // lectura; tampoco se reinicia.
        let bcb = build_bcb_wipe_data();
        let error = verify_readback(&bcb, &bcb[..512]).expect_err("512 B no verifican el BCB");
        assert!(
            matches!(error, PatchMiscError::Aborted(_)),
            "lectura corta debe ser Aborted: {error}"
        );
        assert!(
            error.to_string().contains("do not reboot"),
            "tampoco se reinicia con lectura corta: {error}"
        );
    }
}
