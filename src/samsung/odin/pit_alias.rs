// PIT alias FRP (prueba 7.6): borrar `persistent` y `frp` haciendo
// que el teléfono crea borrar `userdata`.
//
// Idea (log público de EFT Pro 5.6.9, SM-A156U1, MT6789): se
// reescribe la entrada `userdata` del PIT para que apunte a los
// bloques del objetivo (`persistent`, luego `frp`) y se manda el
// PIT modificado (SetPit) intercalado con NandErase 0x64/0x07
// sobre `userdata`: SetPit, erase, SetPit, erase, SetPit por
// objetivo. El teléfono cree borrar `userdata` y borra el
// objetivo. Las direcciones salen del PIT real del equipo (se
// lee primero); NUNCA se hardcodean las del log EFT.
//
// Flujo correcto (corrección 2026-11-29): TODO en una sola
// sesión, SIN reinicios a Download en el medio y SIN restaurar
// el PIT original dentro del flujo. Solo al final se reinicia
// al sistema; la verificación del PIT (leerlo de nuevo tras
// volver a Download a mano y compararlo con el respaldo) es un
// paso aparte, con `verify_pit_against_backup`.
//
// DESTRUCTIVO e irreversible: borra `persistent` y `frp` sin
// que Odin pueda respaldar su contenido. El PIT sí se respalda
// antes (en vivo). El que llama DEBE pedir confirmación
// explícita antes de correr el flujo.

use std::path::{Path, PathBuf};

use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;
use crate::core::partition_names::is_critical_partition_name;

use super::{is_userdata_partition, save_pit_backup, serialize_pit, OdinSession, PitData};

/// Objetivo del alias: la partición cuyos bloques toma
/// prestados la entrada `userdata` del PIT modificado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PitAliasTarget {
    Persistent,
    Frp,
}

impl PitAliasTarget {
    /// Nombre de la partición en el PIT, en minúsculas.
    pub fn name(&self) -> &'static str {
        match self {
            PitAliasTarget::Persistent => "persistent",
            PitAliasTarget::Frp => "frp",
        }
    }

    /// Del nombre de la partición al objetivo, sin distinguir
    /// mayúsculas/minúsculas. None si no es `persistent` ni
    /// `frp`.
    pub fn from_name(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("persistent") {
            Some(PitAliasTarget::Persistent)
        } else if value.eq_ignore_ascii_case("frp") {
            Some(PitAliasTarget::Frp)
        } else {
            None
        }
    }
}

/// Resultado del flujo 7.6.
///
/// `pit_intact_after_reboot` queda siempre en `None` aquí: la
/// verificación del PIT es un paso aparte tras reiniciar a
/// Download a mano (el equipo ya no está en Download cuando el
/// flujo termina); se hace con `verify_pit_against_backup` en
/// una sesión nueva y su resultado NO vive en este outcome.
#[derive(Debug)]
pub struct PitAliasOutcome {
    /// Ruta del respaldo del PIT original.
    pub backup_path: Option<PathBuf>,
    /// True si se envió el reinicio al sistema.
    pub reboot_sent: bool,
    /// Siempre `None` en el flujo (ver arriba).
    pub pit_intact_after_reboot: Option<bool>,
}

/// Construye el PIT con alias para un objetivo, a partir del
/// PIT ORIGINAL: la entrada `userdata` toma el bloque inicial
/// (`block_size`) y el número de bloques (`block_count`) del
/// objetivo; el resto de entradas y la cabecera quedan
/// intactas (las reconstruye `serialize_pit`).
///
/// Los DOS alias se derivan del PIT original, nunca
/// encadenados: el alias a `frp` no parte del alias a
/// `persistent`.
///
/// Rechaza con `ChannelError::Protocol` si falta `userdata`,
/// falta el objetivo, el objetivo tiene `block_count == 0`,
/// `userdata` y el objetivo son la misma entrada (mismo
/// `partition_id`), o el rango del objetivo se solapa con una
/// partición crítica (defensa en profundidad contra un PIT
/// malformado: en un PIT válido no hay solape). No toca el
/// equipo.
pub fn build_aliased_pit(pit: &PitData, target: PitAliasTarget) -> Result<PitData, ChannelError> {
    let userdata_index = pit
        .entries
        .iter()
        .position(is_userdata_partition)
        .ok_or_else(|| {
            ChannelError::Protocol(format!(
                "PIT has no userdata partition: cannot build {} alias",
                target.name()
            ))
        })?;
    let target_entry = pit
        .entries
        .iter()
        .find(|entry| entry.name.eq_ignore_ascii_case(target.name()))
        .ok_or_else(|| {
            ChannelError::Protocol(format!(
                "PIT has no {} partition: cannot build {} alias",
                target.name(),
                target.name()
            ))
        })?;
    if target_entry.block_count == 0 {
        return Err(ChannelError::Protocol(format!(
            "PIT {} partition has block_count 0: cannot build {} alias",
            target.name(),
            target.name()
        )));
    }
    if target_entry.partition_id == pit.entries[userdata_index].partition_id {
        return Err(ChannelError::Protocol(format!(
            "PIT {} partition is the userdata partition itself (id {}): refusing to alias userdata to itself",
            target.name(),
            target_entry.partition_id
        )));
    }
    // Defensa en profundidad: el rango del objetivo no debe
    // solaparse con ninguna partición crítica (bootloader,
    // EFS...): un PIT malformado no debe poder convertir el
    // alias en un borrado de lo crítico. En un PIT válido no
    // hay solape, así que esto no cambia nada en PITs buenos.
    // block_size es el bloque INICIAL (no el tamaño); la
    // aritmética va en u64 (start+count puede desbordar u32).
    // Se salta la propia userdata (el alias reemplaza su
    // rango: solaparse con su rango original es lo normal)
    // y el propio objetivo, y las entradas de 0 bloques.
    let target_start = target_entry.block_size as u64;
    let target_end = target_start + target_entry.block_count as u64;
    for other in &pit.entries {
        if other.partition_id == target_entry.partition_id
            || other.partition_id == pit.entries[userdata_index].partition_id
            || other.block_count == 0
            || !is_critical_partition_name(&other.name)
        {
            continue;
        }
        let other_start = other.block_size as u64;
        let other_end = other_start + other.block_count as u64;
        if target_start < other_end && other_start < target_end {
            return Err(ChannelError::Protocol(format!(
                "PIT {} partition range (start block {}, {} blocks) overlaps critical partition {} (start block {}, {} blocks): refusing to alias userdata to it",
                target.name(),
                target_entry.block_size,
                target_entry.block_count,
                other.name,
                other.block_size,
                other.block_count
            )));
        }
    }
    let target_block_size = target_entry.block_size;
    let target_block_count = target_entry.block_count;
    let mut aliased = pit.clone();
    aliased.entries[userdata_index].block_size = target_block_size;
    aliased.entries[userdata_index].block_count = target_block_count;
    aliased.raw = serialize_pit(&aliased)?;
    Ok(aliased)
}

/// True si el PIT actual es byte a byte el del respaldo.
pub fn pit_matches_backup(current: &PitData, backup: &PitData) -> bool {
    current.raw == backup.raw
}

/// Verifica el PIT tras el reinicio, en una sesión NUEVA en
/// Download (el equipo se reinició a Download a mano): lee el
/// PIT actual y lo compara con el respaldo. True si sigue
/// intacto; false si cambió (entonces hay que informar claro:
/// restaurar desde el respaldo es un paso aparte).
pub fn verify_pit_against_backup(
    session: &mut OdinSession,
    backup: &PitData,
) -> Result<bool, ChannelError> {
    let current = session.dump_pit().map_err(|error| match error {
        ChannelError::Cancelled => error,
        other => ChannelError::Protocol(format!(
            "pit alias 7.6: failed at verify PIT against backup (dump_pit): {other}"
        )),
    })?;
    Ok(pit_matches_backup(&current, backup))
}

/// Registro de lo ya completado, para que el error de un paso
/// que falla diga qué se hizo antes (p. ej. "persistent alias:
/// 3 SetPit, 2 erase done; failed at frp alias, send_pit #2").
#[derive(Default)]
struct StepTracker {    done: Vec<String>,
}

impl StepTracker {
    /// Resumen de lo completado, con el progreso parcial del
    /// objetivo en curso si lo hay.
    fn summary(&self, current: Option<(&str, u32, u32)>) -> String {
        let mut parts = self.done.clone();
        if let Some((name, set_pit, erase)) = current {
            parts.push(format!("{name} alias: {set_pit} SetPit, {erase} erase done"));
        }
        if parts.is_empty() {
            "nothing".to_string()
        } else {
            parts.join("; ")
        }
    }
}

/// Etiqueta del flujo en los errores: la comparte el flujo
/// 7.6 y sus variantes de un solo objetivo.
const PIT_ALIAS_FLOW: &str = "pit alias 7.6";
/// Etiqueta del diagnóstico de envío del PIT original.
const ORIGINAL_PIT_FLOW: &str = "original PIT send";

/// Envuelve el error de un paso con el flujo, su nombre y lo
/// ya completado. Un `Cancelled` pasa tal cual: el Stop no es
/// un fallo y el que llama lo distingue. Si `backup` es Some
/// (el respaldo del PIT original ya existe), el error
/// añade la frase de recuperación: el PIT puede seguir
/// aliasado y el respaldo dice dónde restaurarlo. En pasos
/// previos al respaldo es None y
/// no hay frase.
fn fail(
    flow: &str,
    step: &str,
    completed: &str,
    backup: Option<&Path>,
    error: ChannelError,
) -> ChannelError {
    match error {
        ChannelError::Cancelled => error,
        other => {
            let recovery = backup
                .map(|path| {
                    format!(
                        "; PIT may still be aliased; restore the original PIT from the backup at {}",
                        path.display()
                    )
                })
                .unwrap_or_default();
            ChannelError::Protocol(format!(
                "{flow}: failed at {step} (completed so far: {completed}): {other}{recovery}"
            ))
        }
    }
}

/// Comprueba el Stop antes de un paso; si se pidió, sale con
/// `ChannelError::Cancelled` sin mandar nada más.
fn check_cancel() -> Result<(), ChannelError> {
    if cancel_requested() {
        Err(ChannelError::Cancelled)
    } else {
        Ok(())
    }
}

/// Flujo 7.6 con los objetivos dados, en UNA sola sesión,
/// sin reinicios a Download en el medio y sin restaurar el
/// PIT:
///
/// 1. Lee el PIT (`dump_pit`) y lo respalda.
/// 2. Por cada objetivo en `targets`, en orden: alias desde
///    el PIT ORIGINAL, intercalado SetPit, erase, SetPit,
///    erase, SetPit (3 SetPit, 2 erase).
/// 3. Reinicio al sistema SOLO al final (`finish(true)`).
///
/// El flujo NO cierra la sesión al fallar: eso lo hace
/// el llamador (bandera `session_closed`, como el job de
/// erase userdata). Con éxito, `finish()` ya cerró
/// la sesión.
///
/// Al terminar registra en log la
/// instrucción de verificación: tras el reinicio hay que
/// volver a Download a mano y comparar el PIT con el
/// respaldo; el flujo NO lo hace dentro (el equipo ya no
/// está en Download).
///
/// `targets` vacío es un error antes de tocar el equipo:
/// no hay nada que correr.
pub fn run_pit_alias_targets(
    session: &mut OdinSession,
    log: &mut dyn FnMut(&str),
    targets: &[PitAliasTarget],
) -> Result<PitAliasOutcome, ChannelError> {
    if targets.is_empty() {
        return Err(ChannelError::Protocol(
            "pit alias 7.6: no alias targets: nothing to run".to_string(),
        ));
    }
    let mut tracker = StepTracker::default();

    // 1. Leer el PIT.
    check_cancel()?;
    let pit = session.dump_pit().map_err(|error| {
        fail(
            PIT_ALIAS_FLOW,
            "read PIT (dump_pit)",
            &tracker.summary(None),
            None,
            error,
        )
    })?;

    // Aviso del cierre del volcado (ver
    // OdinSession::take_pit_close_warning): el PIT se acepta
    // igual, pero el fallo queda en el log.
    if let Some(warning) = session.take_pit_close_warning() {
        log(&format!("Warning: {warning}"));
    }

    // Respaldo del PIT original, antes de nada destructivo.
    let backup_path = match save_pit_backup(&pit) {
        Ok(path) => {
            log(&format!("PIT backup saved: {}", path.display()));
            Some(path)
        }
        Err(error) => {
            return Err(ChannelError::Protocol(format!(
                "{PIT_ALIAS_FLOW}: failed at PIT backup (completed so far: {}): {error}",
                tracker.summary(None)
            )));
        }
    };

    // 2. Un alias por objetivo, siempre desde el PIT original.
    for &target in targets {
        let target_name = target.name();
        check_cancel()?;
        let aliased = build_aliased_pit(&pit, target).map_err(|error| {
            fail(
                PIT_ALIAS_FLOW,
                &format!("build {target_name} alias"),
                &tracker.summary(None),
                backup_path.as_deref(),
                error,
            )
        })?;
        if let Some(userdata) = aliased
            .entries
            .iter()
            .find(|entry| is_userdata_partition(entry))
        {
            log(&format!(
                "alias userdata -> {target_name}: start block {}, {} blocks (SetPit, erase, SetPit, erase, SetPit)",
                userdata.block_size, userdata.block_count
            ));
        }
        let mut set_pit: u32 = 0;
        let mut erase: u32 = 0;
        for step in 1..=3 {
            check_cancel()?;
            session.send_pit(&aliased.raw).map_err(|error| {
                fail(
                    PIT_ALIAS_FLOW,
                    &format!("{target_name} alias, send_pit #{step}"),
                    &tracker.summary(Some((target_name, set_pit, erase))),
                    backup_path.as_deref(),
                    error,
                )
            })?;
            set_pit += 1;
            if step < 3 {
                check_cancel()?;
                session.erase_userdata().map_err(|error| {
                    fail(
                        PIT_ALIAS_FLOW,
                        &format!("{target_name} alias, erase #{step}"),
                        &tracker.summary(Some((target_name, set_pit, erase))),
                        backup_path.as_deref(),
                        error,
                    )
                })?;
                erase += 1;
            }
        }
        tracker
            .done
            .push(format!("{target_name} alias: 3 SetPit, 2 erase done"));
        log(&format!("{target_name} alias done: 3 SetPit, 2 erase"));
    }

    // 3. Instrucción de verificación (paso aparte, fuera del
    // flujo: el equipo ya no está en Download tras el reinicio).
    if let Some(path) = &backup_path {
        log(&format!(
            "After the reboot, re-enter Download Mode by hand and verify the PIT is intact: read it again and compare it with the backup at {}. If it changed, report it clearly; restoring from the backup is a separate step.",
            path.display()
        ));
    }

    // Reinicio SOLO al final.
    check_cancel()?;
    session.finish(true).map_err(|error| {
        fail(
            PIT_ALIAS_FLOW,
            "final reboot (finish)",
            &tracker.summary(None),
            backup_path.as_deref(),
            error,
        )
    })?;
    Ok(PitAliasOutcome {
        backup_path,
        reboot_sent: true,
        pit_intact_after_reboot: None,
    })
}

/// Diagnóstico del envío del PIT (prueba A/B del fallo 7.6
/// del 2026-11-30: el primer SetPit no recibió el ACK de
/// datos): lee el PIT, lo respalda (en vivo) y manda el PIT
/// ORIGINAL sin modificar con `send_pit`. Sin borrados y sin
/// reinicio: si el teléfono tampoco contesta este envío, el
/// problema es el envío del PIT en este teléfono, no el alias;
/// si lo contesta, el envío funciona y es el alias (o su
/// validación) lo que el teléfono rechaza. El flujo NO
/// cierra la sesión nunca: con éxito sigue abierta
/// (no hay reinicio) y la cierra el llamador, como al fallar.
pub fn send_original_pit(
    session: &mut OdinSession,
    log: &mut dyn FnMut(&str),
) -> Result<PitAliasOutcome, ChannelError> {
    let tracker = StepTracker::default();

    // Leer el PIT.
    check_cancel()?;
    let pit = session.dump_pit().map_err(|error| {
        fail(
            ORIGINAL_PIT_FLOW,
            "read PIT (dump_pit)",
            &tracker.summary(None),
            None,
            error,
        )
    })?;

    // Aviso del cierre del volcado (ver
    // OdinSession::take_pit_close_warning): el PIT se acepta
    // igual, pero el fallo queda en el log.
    if let Some(warning) = session.take_pit_close_warning() {
        log(&format!("Warning: {warning}"));
    }

    // Respaldo del PIT original, antes de escribir nada.
    let backup_path = match save_pit_backup(&pit) {
        Ok(path) => {
            log(&format!("PIT backup saved: {}", path.display()));
            Some(path)
        }
        Err(error) => {
            return Err(ChannelError::Protocol(format!(
                "{ORIGINAL_PIT_FLOW}: failed at PIT backup (completed so far: {}): {error}",
                tracker.summary(None)
            )));
        }
    };

    check_cancel()?;
    // Sin frase de recuperación: este diagnóstico manda el
    // PIT ORIGINAL, nunca un alias; si el envío falla, el PIT
    // del equipo sigue siendo el original (el respaldo existe
    // y se registra en el log de éxito, pero no hay nada que
    // restaurar por un alias).
    session.send_pit(&pit.raw).map_err(|error| {
        fail(
            ORIGINAL_PIT_FLOW,
            "send_pit",
            &tracker.summary(None),
            None,
            error,
        )
    })?;
    log("Original PIT sent: the phone answered the PIT data ACK (no erase, no reboot; the phone stays in Download Mode).");
    Ok(PitAliasOutcome {
        backup_path,
        reboot_sent: false,
        pit_intact_after_reboot: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{
        parse_pit, serialize_pit, OdinSession, PitData, PitEntry, ODIN_CMD_PIT, ODIN_CMD_SESSION,
    };
    use super::super::fake_transport;
    use super::super::pit::{PIT_ENTRY_SIZE, PIT_HEADER_SIZE, PIT_MAGIC};

    /// Respuesta Odin de 8 bytes (id + valor, little-endian).
    fn response(id: u32, value: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(8);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out
    }

    /// Entrada PIT sintética, sin parsear.
    fn entry(name: &str, partition_id: u32, block_size: u32, block_count: u32) -> PitEntry {
        PitEntry {
            binary_type: 0,
            device_type: 2,
            partition_id,
            attributes: 0,
            update_attributes: 0,
            block_size,
            block_count,
            name: name.to_string(),
            flash_filename: String::new(),
            fota_filename: String::new(),
        }
    }

    /// Bytes de un PIT sintético: (nombre, id, bloque inicial,
    /// nº de bloques) por entrada.
    fn pit_bytes(entries: &[(&str, u32, u32, u32)]) -> Vec<u8> {
        let mut pit = vec![0u8; PIT_HEADER_SIZE + entries.len() * PIT_ENTRY_SIZE];
        pit[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
        pit[4..8].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        for (i, (name, id, block_size, block_count)) in entries.iter().enumerate() {
            let base = PIT_HEADER_SIZE + i * PIT_ENTRY_SIZE;
            pit[base + 8..base + 12].copy_from_slice(&id.to_le_bytes());
            pit[base + 20..base + 24].copy_from_slice(&block_size.to_le_bytes());
            pit[base + 24..base + 28].copy_from_slice(&block_count.to_le_bytes());
            pit[base + 36..base + 36 + name.len()].copy_from_slice(name.as_bytes());
        }
        pit
    }

    /// PIT de muestra: userdata, persistent, frp y boot.
    fn sample_pit() -> PitData {
        parse_pit(&pit_bytes(&[
            ("userdata", 1, 1000, 5000),
            ("persistent", 2, 2000, 128),
            ("frp", 3, 3000, 256),
            ("boot", 4, 4000, 64),
        ]))
        .expect("test PIT must parse")
    }

    /// Sesión falsa que contesta el volcado de `pit` (tamaño +
    /// bloques de 500 bytes, en orden) tras el handshake.
    fn fake_session_with_pit(
        pit: &[u8],
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    ) {
        let mut exact = vec![
            response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            response(ODIN_CMD_SESSION, 0),
            response(ODIN_CMD_PIT, pit.len() as u32),
        ];
        for chunk in pit.chunks(500) {
            exact.push(chunk.to_vec());
        }
        let (session, written, _) =
            fake_transport::session_with_replies(vec![b"LOKE".to_vec()], exact);
        (session, written)
    }

    #[test]
    fn target_names_and_from_name() {
        assert_eq!(PitAliasTarget::Persistent.name(), "persistent");
        assert_eq!(PitAliasTarget::Frp.name(), "frp");
        assert_eq!(
            PitAliasTarget::from_name("PERSISTENT"),
            Some(PitAliasTarget::Persistent)
        );
        assert_eq!(
            PitAliasTarget::from_name("Frp"),
            Some(PitAliasTarget::Frp)
        );
        assert_eq!(PitAliasTarget::from_name("userdata"), None);
        assert_eq!(PitAliasTarget::from_name(""), None);
    }

    #[test]
    fn alias_to_persistent_only_changes_userdata() {
        let pit = sample_pit();
        let aliased = build_aliased_pit(&pit, PitAliasTarget::Persistent)
            .expect("persistent alias must build");
        // Solo userdata cambia, y toma los bloques de persistent.
        let userdata = aliased
            .entries
            .iter()
            .find(|entry| is_userdata_partition(entry))
            .expect("aliased PIT must keep userdata");
        assert_eq!(userdata.block_size, 2000);
        assert_eq!(userdata.block_count, 128);
        assert_eq!(aliased.entries.len(), pit.entries.len());
        for (before, after) in pit.entries.iter().zip(aliased.entries.iter()) {
            if is_userdata_partition(before) {
                continue;
            }
            assert_eq!(after.name, before.name);
            assert_eq!(after.partition_id, before.partition_id);
            assert_eq!(after.block_size, before.block_size);
            assert_eq!(after.block_count, before.block_count);
        }
        // El PIT original no se toca: los dos alias salen de él.
        assert_eq!(pit.entries[0].block_size, 1000);
        assert_eq!(pit.entries[0].block_count, 5000);
        // Round-trip: serializar y parsear da la entrada
        // modificada y el resto idéntico.
        let reparsed =
            parse_pit(&serialize_pit(&aliased).expect("aliased PIT must serialize"))
                .expect("serialized alias must parse");
        assert_eq!(reparsed.entries.len(), pit.entries.len());
        let reparsed_userdata = reparsed
            .entries
            .iter()
            .find(|entry| is_userdata_partition(entry))
            .expect("reparsed PIT must keep userdata");
        assert_eq!(reparsed_userdata.block_size, 2000);
        assert_eq!(reparsed_userdata.block_count, 128);
        // Byte a byte, solo cambia la entrada userdata.
        assert_eq!(&aliased.raw[..PIT_HEADER_SIZE], &pit.raw[..PIT_HEADER_SIZE]);
        for (i, (before, after)) in pit
            .entries
            .iter()
            .zip(reparsed.entries.iter())
            .enumerate()
        {
            if is_userdata_partition(before) {
                continue;
            }
            let base = PIT_HEADER_SIZE + i * PIT_ENTRY_SIZE;
            assert_eq!(
                &aliased.raw[base..base + PIT_ENTRY_SIZE],
                &pit.raw[base..base + PIT_ENTRY_SIZE],
                "entry {after:?} must be byte-identical"
            );
            let _ = after;
        }
    }

    #[test]
    fn alias_to_frp_only_changes_userdata() {
        let pit = sample_pit();
        let aliased =
            build_aliased_pit(&pit, PitAliasTarget::Frp).expect("frp alias must build");
        let userdata = aliased
            .entries
            .iter()
            .find(|entry| is_userdata_partition(entry))
            .expect("aliased PIT must keep userdata");
        assert_eq!(userdata.block_size, 3000);
        assert_eq!(userdata.block_count, 256);
        // El alias a frp NO encadena el de persistent: parte
        // del PIT original (bloque inicial 3000, no 2000).
        assert_ne!(userdata.block_size, 2000);
        let reparsed =
            parse_pit(&serialize_pit(&aliased).expect("aliased PIT must serialize"))
                .expect("serialized alias must parse");
        let reparsed_userdata = reparsed
            .entries
            .iter()
            .find(|entry| is_userdata_partition(entry))
            .expect("reparsed PIT must keep userdata");
        assert_eq!(reparsed_userdata.block_size, 3000);
        assert_eq!(reparsed_userdata.block_count, 256);
    }

    #[test]
    fn alias_rejects_missing_userdata() {
        let pit = PitData {
            raw: Vec::new(),
            entries: vec![
                entry("persistent", 2, 2000, 128),
                entry("frp", 3, 3000, 256),
            ],
        };
        let error = build_aliased_pit(&pit, PitAliasTarget::Persistent)
            .expect_err("alias without userdata must fail");
        assert!(
            error.to_string().contains("no userdata"),
            "error must name the missing userdata, got: {error}"
        );
    }

    #[test]
    fn alias_rejects_missing_target() {
        let pit = PitData {
            raw: Vec::new(),
            entries: vec![
                entry("userdata", 1, 1000, 5000),
                entry("persistent", 2, 2000, 128),
            ],
        };
        let error = build_aliased_pit(&pit, PitAliasTarget::Frp)
            .expect_err("alias without frp must fail");
        assert!(
            error.to_string().contains("no frp"),
            "error must name the missing target, got: {error}"
        );
    }

    #[test]
    fn alias_rejects_zero_block_count_target() {
        let pit = PitData {
            raw: Vec::new(),
            entries: vec![
                entry("userdata", 1, 1000, 5000),
                entry("persistent", 2, 2000, 0),
            ],
        };
        let error = build_aliased_pit(&pit, PitAliasTarget::Persistent)
            .expect_err("alias to a zero-block target must fail");
        assert!(
            error.to_string().contains("block_count 0"),
            "error must name the zero block count, got: {error}"
        );
    }

    #[test]
    fn alias_rejects_userdata_as_its_own_target() {
        // userdata y frp con el mismo partition_id: el alias
        // sería userdata apuntándose a sí misma.
        let pit = PitData {
            raw: Vec::new(),
            entries: vec![
                entry("userdata", 1, 1000, 5000),
                entry("frp", 1, 3000, 256),
            ],
        };
        let error = build_aliased_pit(&pit, PitAliasTarget::Frp)
            .expect_err("alias of userdata to itself must fail");
        assert!(
            error.to_string().contains("itself"),
            "error must name the self-alias, got: {error}"
        );
    }

    #[test]
    fn alias_rejects_target_range_overlapping_critical_partition() {
        // persistent 2000..2128 solapa efs 2050..2066: el alias
        // se rechaza (defensa en profundidad contra un PIT
        // malformado).
        let pit = parse_pit(&pit_bytes(&[
            ("userdata", 1, 1000, 5000),
            ("persistent", 2, 2000, 128),
            ("efs", 3, 2050, 16),
            ("boot", 4, 4000, 64),
        ]))
        .expect("test PIT must parse");
        let error = build_aliased_pit(&pit, PitAliasTarget::Persistent)
            .expect_err("alias overlapping a critical partition must fail");
        let text = error.to_string();
        assert!(
            text.contains("overlaps critical partition efs"),
            "error must name the critical overlap, got: {text}"
        );
    }

    #[test]
    fn alias_allows_target_adjacent_to_critical_partition() {
        // persistent 2000..2128 y efs 2128..2144: adyacentes,
        // sin solape (el fin es exclusivo): el alias se construye.
        let pit = parse_pit(&pit_bytes(&[
            ("userdata", 1, 1000, 5000),
            ("persistent", 2, 2000, 128),
            ("efs", 3, 2128, 16),
            ("boot", 4, 4000, 64),
        ]))
        .expect("test PIT must parse");
        build_aliased_pit(&pit, PitAliasTarget::Persistent)
            .expect("an adjacent critical partition must not block the alias");
    }

    #[test]
    fn alias_allows_target_overlapping_noncritical_partition() {
        // persistent 2000..2128 solapa boot 2050..2066, pero
        // boot no es crítica: el alias se construye.
        let pit = parse_pit(&pit_bytes(&[
            ("userdata", 1, 1000, 5000),
            ("persistent", 2, 2000, 128),
            ("boot", 3, 2050, 16),
        ]))
        .expect("test PIT must parse");
        build_aliased_pit(&pit, PitAliasTarget::Persistent)
            .expect("overlap with a non-critical partition must not block the alias");
    }

    #[test]
    fn alias_ignores_zero_block_critical_partition() {
        // efs con 0 bloques no tiene rango: se salta y el alias
        // se construye.
        let pit = parse_pit(&pit_bytes(&[
            ("userdata", 1, 1000, 5000),
            ("persistent", 2, 2000, 128),
            ("efs", 3, 2050, 0),
            ("boot", 4, 4000, 64),
        ]))
        .expect("test PIT must parse");
        build_aliased_pit(&pit, PitAliasTarget::Persistent)
            .expect("a zero-block critical partition must not block the alias");
    }

    #[test]
    fn pit_matches_backup_compares_raw_bytes() {
        let pit = sample_pit();
        let same = sample_pit();
        assert!(pit_matches_backup(&pit, &same));
        let aliased = build_aliased_pit(&pit, PitAliasTarget::Frp)
            .expect("frp alias must build");
        assert!(!pit_matches_backup(&aliased, &pit));
        assert!(!pit_matches_backup(&pit, &aliased));
    }

    #[test]
    fn fail_includes_recovery_note_only_when_backup_exists() {
        let error = ChannelError::Protocol("boom".to_string());
        let with_backup = fail(
            PIT_ALIAS_FLOW,
            "send_pit #1",
            "nothing",
            Some(Path::new("/tmp/pit-backup.pit")),
            error,
        );
        let text = with_backup.to_string();
        assert!(
            text.contains("PIT may still be aliased"),
            "error must warn the PIT may still be aliased, got: {text}"
        );
        assert!(
            text.contains("/tmp/pit-backup.pit"),
            "error must name the backup path, got: {text}"
        );
        let error = ChannelError::Protocol("boom".to_string());
        let without = fail(
            PIT_ALIAS_FLOW,
            "read PIT (dump_pit)",
            "nothing",
            None,
            error,
        );
        assert!(
            !without.to_string().contains("PIT may still be aliased"),
            "without a backup there must be no recovery note, got: {without}"
        );
        // Cancelled pasa tal cual, con o sin respaldo.
        let cancelled = fail(
            PIT_ALIAS_FLOW,
            "send_pit #1",
            "nothing",
            Some(Path::new("/tmp/pit-backup.pit")),
            ChannelError::Cancelled,
        );
        assert!(
            matches!(cancelled, ChannelError::Cancelled),
            "Cancelled must pass through unchanged, got: {cancelled:?}"
        );
    }

    #[test]
    fn flow_respects_cancel_before_any_write() {
        crate::core::cancel::clear_cancel();
        let pit = sample_pit();
        let (mut session, written) = fake_session_with_pit(&pit.raw);
        crate::core::cancel::request_cancel();
        let written_before = written.lock().unwrap().len();
        let mut messages: Vec<String> = Vec::new();
        let result = run_pit_alias_targets(
            &mut session,
            &mut |message: &str| {
                messages.push(message.to_string());
            },
            &[PitAliasTarget::Persistent, PitAliasTarget::Frp],
        );
        // Limpiar el flag ANTES de afirmar: es global y un
        // test que lo deja puesto envenena los demás.
        crate::core::cancel::clear_cancel();
        assert!(
            matches!(result, Err(ChannelError::Cancelled)),
            "expected Cancelled, got {result:?}"
        );
        assert_eq!(
            written.lock().unwrap().len(),
            written_before,
            "nothing must be written after cancel"
        );
    }

    #[test]
    fn empty_targets_rejected_before_touching_the_device() {
        crate::core::cancel::clear_cancel();
        let pit = sample_pit();
        let (mut session, written) = fake_session_with_pit(&pit.raw);
        let written_before = written.lock().unwrap().len();
        let mut messages: Vec<String> = Vec::new();
        let error = run_pit_alias_targets(
            &mut session,
            &mut |message: &str| {
                messages.push(message.to_string());
            },
            &[],
        )
        .expect_err("empty targets must fail");
        crate::core::cancel::clear_cancel();
        assert!(
            error.to_string().contains("no alias targets"),
            "error must name the empty targets, got: {error}"
        );
        assert_eq!(
            written.lock().unwrap().len(),
            written_before,
            "nothing must be written after empty targets"
        );
    }

    #[test]
    fn original_pit_send_respects_cancel_before_any_write() {
        crate::core::cancel::clear_cancel();
        let pit = sample_pit();
        let (mut session, written) = fake_session_with_pit(&pit.raw);
        crate::core::cancel::request_cancel();
        let written_before = written.lock().unwrap().len();
        let mut messages: Vec<String> = Vec::new();
        let result = send_original_pit(&mut session, &mut |message: &str| {
            messages.push(message.to_string());
        });
        // Limpiar el flag ANTES de afirmar: es global y un
        // test que lo deja puesto envenena los demás.
        crate::core::cancel::clear_cancel();
        assert!(
            matches!(result, Err(ChannelError::Cancelled)),
            "expected Cancelled, got {result:?}"
        );
        assert_eq!(
            written.lock().unwrap().len(),
            written_before,
            "nothing must be written after cancel"
        );
    }

    #[test]
    fn verify_pit_against_backup_compares_with_a_fresh_dump() {
        let pit = sample_pit();
        let (mut session, _written) = fake_session_with_pit(&pit.raw);
        let intact = verify_pit_against_backup(&mut session, &pit)
            .expect("verify must succeed with a matching dump");
        assert!(intact);
        // Con un PIT distinto en el equipo, la verificación
        // dice que cambió.
        let aliased = build_aliased_pit(&pit, PitAliasTarget::Frp)
            .expect("frp alias must build");
        let (mut session, _written) = fake_session_with_pit(&aliased.raw);
        let intact = verify_pit_against_backup(&mut session, &pit)
            .expect("verify must succeed with a differing dump");
        assert!(!intact);
    }
}
