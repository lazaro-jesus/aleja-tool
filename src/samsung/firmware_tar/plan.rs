use std::collections::HashSet;

use crate::core::partition_names::is_userdata_name;
use crate::samsung::odin::{PitData, PitEntry};
use super::slots::FirmwareSlot;

/// Una entrada de firmware lista para flashear (host-only, sin USB).
#[derive(Debug, Clone)]
pub struct PlannedEntry {
    /// Nombre tal cual en el tar (p. ej. "boot.img.lz4").
    pub entry_name: String,
    /// Nombre base para el mapeo al PIT (p. ej. "boot").
    pub partition_base: String,
    /// Tamaño en bytes (comprimido si es .lz4).
    pub size_bytes: u64,
    /// True si es un frame .lz4.
    pub compressed: bool,
    /// Tamaño DESCOMPRIMIDO que anuncia la cabecera LZ4 (o el
    /// tamaño del fichero si no es .lz4): se lee en la misma
    /// pasada de inspección que descubre la entrada, para que
    /// el total de sesión no tenga que re-abrir el tar por
    /// cada entrada .lz4. None si no se pudo saber en la
    /// inspección (un .lz4 sin content size en la cabecera):
    /// el total de sesión cae entonces a su lectura perezosa
    /// de siempre (y un .lz4 con cabecera inválida sigue dando
    /// error allí, no aquí).
    pub decompressed_size_bytes: Option<u64>,
    /// True si es un archivo .pit: no es una partición, es la
    /// tabla de particiones en sí (repartición que borra).
    pub is_pit: bool,
    /// Fichero del que viene (ruta completa).
    pub source_file: String,
    /// Slot del fichero (BL/AP/CP/CSC/USERDATA).
    pub slot: FirmwareSlot,
}

impl PlannedEntry {
    /// True si es la imagen userdata (por nombre base, sin
    /// distinguir mayúsculas/minúsculas e incluida la grafía
    /// PMT "USRDATA"): con el borrado desactivado se omite
    /// del plan.
    pub fn is_userdata_image(&self) -> bool {
        is_userdata_name(&self.partition_base)
    }
}

/// Selección de particiones para el flasheo: qué entradas del
/// plan se escriben y cuáles se saltan por decisión del usuario
/// (checkboxes en la GUI, lista numerada en la consola). Todo
/// marcado por defecto: solo se guarda lo DESMARCADO (slot +
/// nombre de entrada del tar), así que vacía significa
/// "flashear todo". El .pit NO pasa por aquí: la repartición la
/// controla la casilla de repartition (resolve_mapping_pit), nunca
/// un checkbox de partición.
#[derive(Debug, Clone, Default)]
pub struct FlashSelection {
    deselected: HashSet<(FirmwareSlot, String)>,
}

impl FlashSelection {
    /// Marca una entrada como no seleccionada (no se flashea).
    pub fn deselect(&mut self, slot: FirmwareSlot, entry_name: &str) {
        self.deselected.insert((slot, entry_name.to_string()));
    }

    /// Vuelve a marcar una entrada (se flashea).
    pub fn select(&mut self, slot: FirmwareSlot, entry_name: &str) {
        self.deselected.remove(&(slot, entry_name.to_string()));
    }

    /// Olvida las desmarcadas de un slot (p. ej. cambió el
    /// fichero de ese slot y las elecciones viejas ya no
    /// aplican a las entradas del fichero nuevo).
    pub fn clear_slot(&mut self, slot: FirmwareSlot) {
        self.deselected.retain(|(entry_slot, _)| *entry_slot != slot);
    }

    /// True si la entrada se flashea (no está desmarcada).
    pub fn is_selected(&self, entry: &PlannedEntry) -> bool {
        self.is_selected_named(entry.slot, &entry.entry_name)
    }

    /// True si la entrada (slot + nombre) se flashea.
    pub fn is_selected_named(&self, slot: FirmwareSlot, entry_name: &str) -> bool {
        !self.deselected.contains(&(slot, entry_name.to_string()))
    }

    /// Cuántas entradas hay desmarcadas.
    pub fn deselected_count(&self) -> usize {
        self.deselected.len()
    }

    /// True si nada está desmarcado (flashear todo).
    pub fn is_empty(&self) -> bool {
        self.deselected.is_empty()
    }
}

/// Entrada mapeada a una partición del PIT, lista para flashear.
#[derive(Debug, Clone)]
pub struct MappedEntry {
    pub planned: PlannedEntry,
    pub pit_entry: PitEntry,
    /// Nombre de la partición en el PIT.
    pub pit_name: String,
}

/// Entrada saltada: no se flashea, con el motivo.
#[derive(Debug, Clone)]
pub struct SkippedEntry {
    pub planned: PlannedEntry,
    pub reason: String,
    /// True si el salto es porque la imagen no tiene
    /// partición en el PIT (nombre desconocido): el flujo
    /// aborta antes de flashear nada en ese caso, en vez de
    /// saltarla y seguir con el resto.
    pub unknown_partition: bool,
}

/// Plan de flasheo ya mapeado al PIT: particiones a escribir,
/// entradas saltadas y el .pit (si lo hay y el borrado está
/// encendido).
#[derive(Debug, Default)]
pub struct MappedPlan {
    pub partitions: Vec<MappedEntry>,
    pub skipped: Vec<SkippedEntry>,
    /// La entrada .pit del tar (normalmente del CSC), si la hay
    /// y el borrado está encendido. La primera gana si el tar
    /// trae más de una.
    pub pit: Option<PlannedEntry>,
}

/// Una partición flasheada (o anotada en el plan, en dry-run).
#[derive(Debug, Clone)]
pub struct FlashedEntry {
    pub slot: FirmwareSlot,
    /// Nombre de la partición en el PIT.
    pub partition: String,
    /// Nombre de la entrada en el firmware (p. ej. "boot.img.lz4").
    pub entry_name: String,
    /// Fichero del que viene.
    pub source_file: String,
    /// Tamaño en bytes del fichero (comprimido si es .lz4).
    pub size_bytes: u64,
    /// True si era un frame .lz4.
    pub compressed: bool,
}

/// Resultado del flasheo de uno o varios ficheros de firmware.
#[derive(Debug, Default)]
pub struct FirmwareFlashReport {
    pub flashed: Vec<FlashedEntry>,
    pub skipped: Vec<SkippedEntry>,
    /// El .pit flasheado (repartición), si lo hubo: "[SLOT] nombre".
    pub pit_flashed: Option<String>,
    /// El borrado garantizado se ejecutó de verdad (NandErase
    /// 0x64/0x07 al final del flasheo). En dry-run queda false:
    /// ahí el borrado solo se planifica (lo anota el plan
    /// dry-run de la sesión, "odin erase userdata").
    pub userdata_erased: bool,
    /// Primer error: el flasheo se detiene ahí, no se sigue
    /// escribiendo tras un fallo.
    pub failed: Option<String>,
}

impl FirmwareFlashReport {
    /// True si no hubo fallos: se flasheó al menos una
    /// partición, el PIT, o se ejecutó el borrado garantizado
    /// (o todo en dry-run, sin escribir nada).
    pub fn is_success(&self) -> bool {
        self.failed.is_none()
    }

    /// Resumen en texto del resultado, para el registro.
    pub fn display(&self) -> String {
        let mut out = String::new();
        if let Some(pit) = &self.pit_flashed {
            out.push_str(&format!(
                "repartition: PIT {pit} flashed (wipes all data)\n"
            ));
        }
        if self.userdata_erased {
            out.push_str("userdata erase (NandErase 0x64/0x07): done\n");
        }
        out.push_str(&format!("flashed {} partition(s):\n", self.flashed.len()));
        for entry in &self.flashed {
            out.push_str(&format!(
                "  [{}] {} -> {} ({} bytes{}) from {}\n",
                entry.slot.label(),
                entry.entry_name,
                entry.partition,
                entry.size_bytes,
                if entry.compressed { ", lz4" } else { "" },
                entry.source_file,
            ));
        }
        if !self.skipped.is_empty() {
            out.push_str(&format!("skipped {} entr(ies):\n", self.skipped.len()));
            for skipped in &self.skipped {
                out.push_str(&format!(
                    "  [{}] {}: {}\n",
                    skipped.planned.slot.label(),
                    skipped.planned.entry_name,
                    skipped.reason
                ));
            }
        }
        if let Some(error) = &self.failed {
            out.push_str(&format!("FAILED: {error}\n"));
        }
        out
    }
}

/// ¿Debe reiniciar el equipo tras el flasheo? Una sola decisión
/// para la GUI y la consola (bases sólidas): solo tras un éxito
/// real con trabajo, sin dry-run ni cancelación. Un informe
/// vacío (todo saltado) es "éxito" según is_success(), pero no
/// cambió nada: no reinicia. Un NandErase garantizado ejecutado
/// SÍ es trabajo: el teléfono cambió y debe reiniciar.
pub fn should_reboot_after_flash(
    report: &FirmwareFlashReport,
    dry_run: bool,
    cancelled: bool,
) -> bool {
    if dry_run || cancelled || report.failed.is_some() {
        return false;
    }
    !report.flashed.is_empty() || report.pit_flashed.is_some() || report.userdata_erased
}

/// PIT con el que mapear el plan: el del equipo, o el nuevo que
/// trae un tar (normalmente el CSC) cuando el borrado está
/// encendido. Solo en ese caso hay bytes que enviar por 0x65.
#[derive(Debug)]
pub struct MappingPit {
    /// PIT de mapeo (del equipo, o el nuevo del tar).
    pub pit: PitData,
    /// Bytes del .pit a enviar primero (0x65), si lo hay.
    pub pit_bytes: Option<Vec<u8>>,
    /// Origen del .pit, para el plan ("[CSC] A125U1.pit").
    pub pit_source: Option<String>,
}
