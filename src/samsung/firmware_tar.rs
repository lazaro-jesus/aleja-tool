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
// - La imagen de cada entrada vive entera en RAM al flashearla,
//   igual que el flasheo de un .lz4 suelto ya exige la imagen
//   cruda entera. Los tars se leen por entradas (streaming), no
//   el fichero entero de golpe.
//
// El lector de tar es el crate `tar` (0.4.46, última estable):
// maneja ustar, GNU longname y pax, y se detiene en los dos
// bloques cero del final del tar.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use md5::{Digest, Md5};

use crate::mtk::da::partition_names::is_userdata_name;
use crate::samsung::odin::{
    is_userdata_partition, lz4_frame_content_size, parse_pit, OdinSession, PitData, PitEntry,
};

/// Slot de firmware Samsung, en el orden de flasheo de Odin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FirmwareSlot {
    Bl,
    Ap,
    Cp,
    Csc,
    Userdata,
}

impl FirmwareSlot {
    /// Los 5 slots, en orden de flasheo.
    pub const ALL: [FirmwareSlot; 5] = [
        FirmwareSlot::Bl,
        FirmwareSlot::Ap,
        FirmwareSlot::Cp,
        FirmwareSlot::Csc,
        FirmwareSlot::Userdata,
    ];

    /// Etiqueta del slot, como en Odin 3 (BL/AP/CP/CSC/USERDATA).
    pub fn label(&self) -> &'static str {
        match self {
            FirmwareSlot::Bl => "BL",
            FirmwareSlot::Ap => "AP",
            FirmwareSlot::Cp => "CP",
            FirmwareSlot::Csc => "CSC",
            FirmwareSlot::Userdata => "USERDATA",
        }
    }

    /// Posición en el orden de flasheo (BL primero, USERDATA último).
    pub fn order(&self) -> usize {
        match self {
            FirmwareSlot::Bl => 0,
            FirmwareSlot::Ap => 1,
            FirmwareSlot::Cp => 2,
            FirmwareSlot::Csc => 3,
            FirmwareSlot::Userdata => 4,
        }
    }
}

/// Clasifica un fichero de firmware Samsung por su nombre:
/// prefijo BL_/AP_/CP_/CSC_/HOME_CSC_/USERDATA_ (sin
/// distinguir mayúsculas) y extensión .tar o .tar.md5.
/// None si no es un fichero de firmware de slot conocido.
/// Es la base de "Autocompletar" del panel de firmware: los 5
/// archivos de un firmware van juntos en una carpeta y se
/// reconocen por el prefijo, como en Odin 3.
pub fn classify_firmware_file(file_name: &str) -> Option<FirmwareSlot> {
    let lower = file_name.to_lowercase();
    if !(lower.ends_with(".tar") || lower.ends_with(".tar.md5")) {
        return None;
    }
    let upper = file_name.to_uppercase();
    if upper.starts_with("BL_") {
        Some(FirmwareSlot::Bl)
    } else if upper.starts_with("AP_") {
        Some(FirmwareSlot::Ap)
    } else if upper.starts_with("CP_") {
        Some(FirmwareSlot::Cp)
    } else if upper.starts_with("CSC_") || upper.starts_with("HOME_CSC_") {
        Some(FirmwareSlot::Csc)
    } else if upper.starts_with("USERDATA_") {
        Some(FirmwareSlot::Userdata)
    } else {
        None
    }
}

/// Escanea una carpeta de firmware y devuelve, por slot y en
/// orden de slot, el fichero que le corresponde (el primero en
/// orden alfabético si hay varios). Solo se miran ficheros
/// regulares con nombre de firmware (ver classify_firmware_file);
/// las carpetas y el resto de ficheros se ignoran. Si la carpeta
/// no se puede leer, devuelve vacío (el panel no tiene nada que
/// rellenar). La carpeta ES el conjunto del firmware: el que
/// llama pone estos ficheros en los slots y vacía los que no
/// aparecen, para no mezclar firmwares de carpetas distintas.
pub fn autofill_slots(dir: &Path) -> Vec<(FirmwareSlot, PathBuf)> {
    let mut found: Vec<(String, FirmwareSlot, PathBuf)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(slot) = classify_firmware_file(&name) {
            found.push((name.to_lowercase(), slot, entry.path()));
        }
    }
    // Orden alfabético por nombre (sin distinguir mayúsculas):
    // si hay dos BL_ en la carpeta, gana el primero.
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out: Vec<(FirmwareSlot, PathBuf)> = Vec::new();
    for slot in FirmwareSlot::ALL {
        if let Some((_, _, path)) = found.iter().find(|(_, found_slot, _)| *found_slot == slot)
        {
            out.push((slot, path.clone()));
        }
    }
    out
}

/// Slots con fichero y activados, en orden de slot: lo que entra
/// en TarFlashRequest. Un slot desactivado se excluye aunque tenga
/// fichero (su desplegable tampoco se muestra); un slot vacío
/// también. `paths` va en orden de slot (FirmwareSlot::ALL) y
/// `enabled` se indexa con slot.order(). Acepta array o Vec: el
/// panel pasa un Vec construido desde el estado, los tests un
/// array literal.
pub fn collect_enabled_slots(
    paths: impl IntoIterator<Item = (FirmwareSlot, String)>,
    enabled: [bool; 5],
) -> Vec<(FirmwareSlot, String)> {
    paths
        .into_iter()
        .filter(|(slot, path)| enabled[slot.order()] && !path.trim().is_empty())
        .map(|(slot, path)| (slot, path.trim().to_string()))
        .collect()
}

/// Longitud del trailer md5 de un .tar.md5: 32 caracteres hex
/// (el hash, sin verificar jamás) al final del fichero.
pub const MD5_TRAILER_LEN: usize = 32;

/// Longitud del trailer md5 al final de `tail` (últimos bytes del
/// fichero): 0 si no lo hay; 32 (+ los saltos de línea finales)
/// si los últimos 32 caracteres antes de esos saltos son hex.
/// Solo se llama para ficheros *.tar.md5: un .tar puro termina
/// en bloques cero, nunca en hex, así que no hay falsos positivos.
pub fn md5_trailer_len(tail: &[u8]) -> usize {
    let mut end = tail.len();
    while end > 0 && (tail[end - 1] == b'\n' || tail[end - 1] == b'\r') {
        end -= 1;
    }
    if end < MD5_TRAILER_LEN {
        return 0;
    }
    let hash = &tail[end - MD5_TRAILER_LEN..end];
    if hash.iter().all(|b| b.is_ascii_hexdigit()) {
        tail.len() - (end - MD5_TRAILER_LEN)
    } else {
        0
    }
}

/// Longitud efectiva del fichero para el parser del tar: el tamaño
/// en disco menos el trailer md5 (solo en *.tar.md5; en un .tar
/// puro es el tamaño entero). Por defecto el md5 no se verifica,
/// solo se quita (ver verify_tar_md5 para la comprobación opt-in).
pub fn firmware_tar_effective_len(path: &Path) -> std::io::Result<u64> {
    let len = std::fs::metadata(path)?.len();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !name.ends_with(".md5") {
        return Ok(len);
    }
    // Solo se mira la cola del fichero: el md5 va al final.
    let mut file = File::open(path)?;
    let take = len.min(64);
    file.seek(SeekFrom::End(-(take as i64)))?;
    let mut tail = vec![0u8; take as usize];
    file.read_exact(&mut tail)?;
    let trailer = md5_trailer_len(&tail);
    Ok(len.saturating_sub(trailer as u64))
}

/// md5 de `data` en hex minúsculas (32 caracteres). A mano
/// (byte a byte) porque el digest de md-5 0.11 no implementa
/// LowerHex en este árbol. Solo tests: el verificador hashea en
/// streaming y convierte el digest en línea.
#[cfg(test)]
fn md5_hex(data: &[u8]) -> String {
    let digest = Md5::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Verifica el md5 de un fichero .tar.md5 (solo cuando el usuario
/// activa "Check MD5" en el panel): lee el md5 esperado del trailer
/// final y hashea el cuerpo (todo menos el trailer) en streaming,
/// sin cargar el fichero entero en RAM (un AP pesa 2,5 GB). El
/// trailer real de Samsung es `<32 hex>  <nombre>.tar` (dos espacios
/// y el nombre, verificado con un BL .tar.md5 real: el md5 del
/// cuerpo hasta esa línea coincide con el hex); también se acepta
/// solo `<32 hex>` (formato md5sum).
/// Decisión documentada: un .tar puro (sin .md5) se ACEPTA sin
/// verificar — no trae md5 con el que comparar —; un .tar.md5 sin
/// trailer válido se RECHAZA (dice traer md5 y no lo trae). Los
/// errores son texto claro para tar_error del panel.
pub fn verify_tar_md5(path: &Path) -> Result<(), String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.to_lowercase().ends_with(".md5") {
        // .tar puro: no hay nada que verificar.
        return Ok(());
    }
    let mut file = File::open(path).map_err(|error| format!("Could not open {name}: {error}"))?;
    let len = file
        .metadata()
        .map_err(|error| format!("Could not stat {name}: {error}"))?
        .len();
    if len == 0 {
        return Err(format!("{name} is empty: no md5 trailer to check"));
    }
    // Solo se lee la cola: el trailer va al final (la línea puede
    // llevar el nombre del fichero: 1024 bytes sobran).
    let take = len.min(1024);
    file.seek(SeekFrom::End(-(take as i64)))
        .map_err(|error| format!("Could not seek {name}: {error}"))?;
    let mut tail = vec![0u8; take as usize];
    file.read_exact(&mut tail)
        .map_err(|error| format!("Could not read {name}: {error}"))?;
    let mut end = tail.len();
    while end > 0 && (tail[end - 1] == b'\n' || tail[end - 1] == b'\r') {
        end -= 1;
    }
    let line_start = tail[..end]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |pos| pos + 1);
    let line = &tail[line_start..end];
    let token = line
        .split(|byte| *byte == b' ' || *byte == b'\t')
        .next()
        .unwrap_or_default();
    if token.len() != MD5_TRAILER_LEN || !token.iter().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!(
            "{name} has no valid md5 trailer (last line is not '<32 hex> [name]')"
        ));
    }
    let expected = String::from_utf8_lossy(token).to_lowercase();
    let trailer_start = len - (tail.len() as u64 - line_start as u64);
    // Hasheo en streaming del cuerpo (sin el trailer).
    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("Could not seek {name}: {error}"))?;
    let mut reader = BufReader::new(file.take(trailer_start));
    let mut hasher = Md5::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        let read = reader
            .read(&mut buf)
            .map_err(|error| format!("Could not read {name}: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let digest = hasher.finalize();
    let actual: String = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "md5 mismatch in {name}: expected {expected}, got {actual} (the file may be corrupt or incomplete)"
        ))
    }
}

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

/// Resuelve el PIT de mapeo para los ficheros dados (host-only,
/// sin USB): si el borrado está encendido y algún tar trae un
/// .pit, se lee y se valida (parse_pit) y ese es el PIT con el
/// que se mapea el plan y el que se envía por 0x65 (como
/// samloader-rs). Si el .pit no se puede parsear, Err ANTES de
/// escribir nada: un PIT corrupto no se flashea ni se usa para
/// mapear. Sin repartition o sin .pit, se mapea con el PIT del equipo
/// y no se envía ningún PIT.
pub fn resolve_mapping_pit(
    device_pit: &PitData,
    plans: &[(FirmwareSlot, String, Vec<PlannedEntry>)],
    repartition: bool,
) -> Result<MappingPit, String> {
    if !repartition {
        return Ok(MappingPit {
            pit: device_pit.clone(),
            pit_bytes: None,
            pit_source: None,
        });
    }
    for (slot, file, plan) in plans {
        for planned in plan {
            if !planned.is_pit {
                continue;
            }
            let bytes = read_firmware_entry_bytes(Path::new(file), &planned.entry_name)?;
            let pit = parse_pit(&bytes).map_err(|error| {
                format!(
                    "PIT {} in {} is invalid: {error} (refusing to repartition with it)",
                    planned.entry_name, file
                )
            })?;
            return Ok(MappingPit {
                pit,
                pit_bytes: Some(bytes),
                pit_source: Some(format!("[{}] {}", slot.label(), planned.entry_name)),
            });
        }
    }
    Ok(MappingPit {
        pit: device_pit.clone(),
        pit_bytes: None,
        pit_source: None,
    })
}

/// Lee los bytes de una entrada de un fichero de firmware
/// (host-only): del tar por nombre de entrada, o el fichero
/// entero si es una imagen suelta (o un .pit suelto).
pub fn read_firmware_entry_bytes(
    path: &Path,
    entry_name: &str,
) -> Result<Vec<u8>, String> {
    match firmware_kind_of(path) {
        FirmwareFileKind::Tar => {
            let effective = firmware_tar_effective_len(path)
                .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
            let file = File::open(path)
                .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
            let mut archive = tar::Archive::new(file.take(effective));
            let entries = archive
                .entries()
                .map_err(|error| format!("cannot read tar {}: {error}", path.display()))?;
            for entry in entries {
                let mut entry = entry.map_err(|error| {
                    format!("cannot read tar entry in {}: {error}", path.display())
                })?;
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let entry_path = entry.path().map_err(|error| {
                    format!("cannot read tar entry name in {}: {error}", path.display())
                })?;
                let Some(file_name) = entry_path.file_name() else {
                    continue;
                };
                if file_name.to_string_lossy() != entry_name {
                    continue;
                }
                let mut data = Vec::new();
                entry.read_to_end(&mut data).map_err(|error| {
                    format!("cannot read tar entry {entry_name} in {}: {error}", path.display())
                })?;
                return Ok(data);
            }
            Err(format!("entry {entry_name} not found in {}", path.display()))
        }
        FirmwareFileKind::SingleImage => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name != entry_name {
                return Err(format!(
                    "entry {entry_name} not found in {}",
                    path.display()
                ));
            }
            std::fs::read(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))
        }
    }
}

/// Nombre base para el mapeo al PIT: solo el nombre del fichero
/// (sin directorios), sin .img.lz4 / .img / .lz4 / .bin / .pit y
/// en minúsculas. "boot.img.lz4" -> "boot"; "sboot.bin" -> "sboot".
pub fn partition_base_from_entry_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    let lower = base.to_lowercase();
    for suffix in [".img.lz4", ".img", ".lz4", ".bin", ".pit"] {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    lower
}

/// Busca la entrada del PIT para un nombre base: compara con el
/// nombre de la partición y con flash_filename / fota_filename
/// normalizados igual (sin distinguir mayúsculas). El PIT trae
/// los nombres en mayúsculas o minúsculas según el equipo.
pub fn find_pit_entry_for<'a>(pit: &'a PitData, base: &str) -> Option<&'a PitEntry> {
    let base = base.to_lowercase();
    pit.entries.iter().find(|entry| {
        partition_base_from_entry_name(&entry.name) == base
            || (!entry.flash_filename.is_empty()
                && partition_base_from_entry_name(&entry.flash_filename) == base)
            || (!entry.fota_filename.is_empty()
                && partition_base_from_entry_name(&entry.fota_filename) == base)
    })
}

/// Mapea un plan al PIT, aplicando la política de borrado y
/// repartición:
/// - Las entradas .pit van a `pit` (la primera) solo con
///   repartition encendido; con repartition apagado se omiten
///   ("omitido: repartition desactivado") y se flashea con la
///   tabla PIT actual del teléfono (como HOME_CSC).
/// - La imagen userdata se mapea solo con el borrado encendido;
///   con el borrado apagado se omite igual.
/// - Las entradas vacías o sin partición en el PIT se saltan
///   con su motivo, haya borrado o no.
/// Mapea un plan inspeccionado a las particiones del PIT: cada
/// entrada va a su partición por nombre, y lo que no tiene
/// partición (o lo que la política excluye) va a skipped con su
/// motivo. La selección del usuario se aplica aquí mismo, como
/// un filtro más: una entrada desmarcada cae en skipped con
/// "deselected by user" y no se flashea en ningún camino (ni en
/// el plan que se muestra ni en flash_one_firmware_file, que
/// vuelve a mapear). El .pit nunca pasa por la selección: lo
/// controla la casilla de repartition (ver resolve_mapping_pit).
pub fn map_plan_to_pit(
    pit: &PitData,
    plan: &[PlannedEntry],
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
) -> MappedPlan {
    let mut mapped = MappedPlan::default();
    for planned in plan {
        if planned.is_pit {
            if repartition {
                if mapped.pit.is_none() {
                    mapped.pit = Some(planned.clone());
                } else {
                    mapped.skipped.push(SkippedEntry {
                        planned: planned.clone(),
                        reason: "additional PIT file (only the first is used)".to_string(),
                    });
                }
            } else {
                mapped.skipped.push(SkippedEntry {
                    planned: planned.clone(),
                    reason: "omitido: repartition desactivado (la repartición con el .pit borra los datos)"
                        .to_string(),
                });
            }
            continue;
        }
        // Desmarcada por el usuario: no se flashea, y queda en
        // skipped para que el plan y el informe lo digan tal cual.
        if !selection.is_selected(planned) {
            mapped.skipped.push(SkippedEntry {
                planned: planned.clone(),
                reason: "deselected by user (not flashed)".to_string(),
            });
            continue;
        }
        if planned.size_bytes == 0 {
            mapped.skipped.push(SkippedEntry {
                planned: planned.clone(),
                reason: "empty file (0 bytes)".to_string(),
            });
            continue;
        }
        match find_pit_entry_for(pit, &planned.partition_base) {
            Some(entry) => {
                if !erase && is_userdata_partition(entry) {
                    mapped.skipped.push(SkippedEntry {
                        planned: planned.clone(),
                        reason: "omitido: borrado desactivado (la imagen USERDATA borra los datos del usuario)"
                            .to_string(),
                    });
                } else {
                    mapped.partitions.push(MappedEntry {
                        planned: planned.clone(),
                        pit_entry: entry.clone(),
                        pit_name: entry.name.clone(),
                    });
                }
            }
            None => mapped.skipped.push(SkippedEntry {
                planned: planned.clone(),
                reason: format!("no partition '{}' in the PIT", planned.partition_base),
            }),
        }
    }
    mapped
}

/// ¿Es este fichero un tar (.tar o .tar.md5) o una imagen suelta?
fn firmware_kind_of(path: &Path) -> FirmwareFileKind {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.ends_with(".tar") || name.ends_with(".tar.md5") {
        FirmwareFileKind::Tar
    } else {
        FirmwareFileKind::SingleImage
    }
}

enum FirmwareFileKind {
    Tar,
    SingleImage,
}

/// Inspecciona un fichero de firmware (host-only, solo cabeceras,
/// sin USB): .tar/.tar.md5 -> una entrada por fichero regular
/// del tar; .img/.img.lz4/.pit suelto -> una sola entrada con el
/// nombre del fichero. El md5 del .tar.md5 se quita, no se verifica.
pub fn inspect_firmware_file(
    slot: FirmwareSlot,
    path: &Path,
) -> Result<Vec<PlannedEntry>, String> {
    match firmware_kind_of(path) {
        FirmwareFileKind::Tar => inspect_tar(slot, path),
        FirmwareFileKind::SingleImage => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .ok_or_else(|| format!("file has no name: {}", path.display()))?;
            let size = std::fs::metadata(path)
                .map_err(|error| format!("cannot stat {}: {error}", path.display()))?
                .len();
            Ok(vec![PlannedEntry {
                entry_name: name.clone(),
                partition_base: partition_base_from_entry_name(&name),
                size_bytes: size,
                compressed: name.to_lowercase().ends_with(".lz4"),
                is_pit: name.to_lowercase().ends_with(".pit"),
                source_file: path.display().to_string(),
                slot,
            }])
        }
    }
}

/// Lee solo las cabeceras del tar (streaming: no se lee el
/// contenido de ninguna entrada). El lector se limita a la
/// longitud efectiva, así el trailer md5 no llega al parser.
fn inspect_tar(slot: FirmwareSlot, path: &Path) -> Result<Vec<PlannedEntry>, String> {
    let effective = firmware_tar_effective_len(path)
        .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
    let file =
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let mut archive = tar::Archive::new(file.take(effective));
    let mut planned = Vec::new();
    let entries = archive
        .entries()
        .map_err(|error| format!("cannot read tar {}: {error}", path.display()))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| format!("cannot read tar entry in {}: {error}", path.display()))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry
            .path()
            .map_err(|error| format!("cannot read tar entry name in {}: {error}", path.display()))?;
        let Some(file_name) = entry_path.file_name() else {
            continue;
        };
        let name = file_name.to_string_lossy().into_owned();
        let size = entry
            .header()
            .size()
            .map_err(|error| format!("cannot read tar entry size in {}: {error}", path.display()))?;
        planned.push(PlannedEntry {
            entry_name: name.clone(),
            partition_base: partition_base_from_entry_name(&name),
            size_bytes: size,
            compressed: name.to_lowercase().ends_with(".lz4"),
            is_pit: name.to_lowercase().ends_with(".pit"),
            source_file: path.display().to_string(),
            slot,
        });
    }
    if planned.is_empty() {
        return Err(format!(
            "no flashable files inside tar {}",
            path.display()
        ));
    }
    Ok(planned)
}

/// Cabecera máxima de un frame LZ4 (magic 4 + FLG 1 + BD 1 +
/// content size 8 + dict id 4 + checksum 1): con estos bytes
/// basta para leer el tamaño descomprimido que anuncia la
/// cabecera, sin descomprimir nada.
const LZ4_HEADER_PREFIX_LEN: usize = 19;

/// Primeros bytes de una entrada de un tar, por nombre (la
/// primera gana si el tar trae el mismo nombre dos veces, como
/// en flash_tar_data). Solo cabecera + inicio de la entrada: el
/// resto del tar se SALTA con seek (entries_with_seek), sin
/// leerlo — con entries() normal, saltar el super de 2,5 GB
/// leería el fichero entero del disco. None si el fichero no se
/// puede abrir/leer o la entrada no está.
fn tar_entry_prefix(path: &Path, entry_name: &str, len: usize) -> Option<Vec<u8>> {
    let effective = firmware_tar_effective_len(path).ok()?;
    let file = File::open(path).ok()?;
    let mut archive = tar::Archive::new(file.take(effective));
    let entries = archive.entries_with_seek().ok()?;
    for entry in entries {
        let mut entry = entry.ok()?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry.path().ok()?;
        let Some(file_name) = entry_path.file_name() else {
            continue;
        };
        if file_name.to_string_lossy() != entry_name {
            continue;
        }
        let mut buf = vec![0u8; len];
        let mut read = 0usize;
        while read < len {
            match entry.read(&mut buf[read..]) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(_) => return None,
            }
        }
        buf.truncate(read);
        return Some(buf);
    }
    None
}

/// Tamaño DESCOMPRIMIDO de una entrada ya mapeada: .lz4 -> el
/// content size de su cabecera (sin descomprimir); cruda -> su
/// tamaño en el fichero. Ok(None) si no se puede saber (un .lz4
/// sin content size en la cabecera, o sin poder leer su inicio:
/// el flasheo lo dirá con su propio error al leerlo). Err si la
/// cabecera LZ4 es inválida o truncada: eso NO es "sin content
/// size", es un fichero corrupto que el flasheo va a rechazar
/// igual (Gemini tanda 10: tragar ese error con .ok().flatten()
/// lo disfrazaba de total desconocido).
fn mapped_entry_decompressed_size(
    path: &Path,
    mapped: &MappedEntry,
) -> Result<Option<u64>, String> {
    if !mapped.planned.compressed {
        return Ok(Some(mapped.planned.size_bytes));
    }
    let prefix = match firmware_kind_of(path) {
        FirmwareFileKind::Tar => {
            tar_entry_prefix(path, &mapped.planned.entry_name, LZ4_HEADER_PREFIX_LEN)
        }
        FirmwareFileKind::SingleImage => {
            let Ok(file) = File::open(path) else {
                return Ok(None);
            };
            let mut buf = Vec::new();
            if file
                .take(LZ4_HEADER_PREFIX_LEN as u64)
                .read_to_end(&mut buf)
                .is_err()
            {
                return Ok(None);
            }
            Some(buf)
        }
    };
    let Some(prefix) = prefix else {
        return Ok(None);
    };
    lz4_frame_content_size(&prefix).map_err(|error| {
        format!(
            "invalid LZ4 header in {}: {error}",
            mapped.planned.entry_name
        )
    })
}

/// Total DESCOMPRIMIDO de las particiones que se van a flashear
/// en esta sesión (suma de los tamaños descomprimidos de las
/// entradas mapeadas, con la selección y el borrado aplicados):
/// es el total que se anuncia UNA sola vez al equipo con
/// 0x64/0x02 para que su barra de progreso siga el flasheo
/// completo. Ok(None) si no se puede saber con exactitud (algún
/// .lz4 sin content size en la cabecera, o total 0): el que
/// llama sigue con el anuncio por partición de siempre. Err si
/// no se puede leer o inspeccionar algún fichero, o si alguna
/// cabecera LZ4 es inválida: el que llama lo registra y sigue
/// igual. El .pit NO se cuenta (se envía por 0x65, no es una
/// partición flasheada).
fn planned_session_total_bytes(
    slots: &[(FirmwareSlot, PathBuf)],
    pit: &PitData,
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
) -> Result<Option<u64>, String> {
    let mut ordered: Vec<&(FirmwareSlot, PathBuf)> = slots.iter().collect();
    ordered.sort_by_key(|(slot, _)| slot.order());
    let mut total: u64 = 0;
    for (slot, path) in ordered {
        let plan = inspect_firmware_file(*slot, path)?;
        let mapped = map_plan_to_pit(pit, &plan, erase, repartition, selection);
        for entry in &mapped.partitions {
            let Some(size) = mapped_entry_decompressed_size(path, entry)? else {
                return Ok(None);
            };
            total = total
                .checked_add(size)
                .ok_or_else(|| "session total overflows u64".to_string())?;
        }
    }
    if total == 0 {
        return Ok(None);
    }
    Ok(Some(total))
}

/// Flashea los ficheros de firmware dados en una sola sesión Odin
/// ya abierta: si el plan trae un .pit (repartition encendido), se
/// envía PRIMERO por 0x65 (repartición, como samloader-rs) y
/// luego se flashean las particiones en orden de slot (BL, AP,
/// CP, CSC, USERDATA) y, dentro de cada tar, en el orden del
/// fichero. Con el borrado encendido y sin fallos, al final se
/// ejecuta el NandErase garantizado (erase_userdata(), 0x64/0x07)
/// antes de devolver el control. `log` recibe una línea por
/// evento. Se detiene en el primer fallo (tras un fallo no se
/// borra nada). En dry-run solo valida y anota el plan, sin
/// escribir nada (lo hacen los métodos de OdinSession).
pub fn flash_firmware_slots(
    session: &mut OdinSession,
    mapping: &MappingPit,
    slots: &[(FirmwareSlot, PathBuf)],
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
    log: &mut dyn FnMut(&str),
) -> FirmwareFlashReport {
    let mut report = FirmwareFlashReport::default();
    // El PIT va primero: el bootloader aplica la tabla nueva
    // antes de que se escriba ninguna partición.
    if let Some(bytes) = &mapping.pit_bytes {
        let source = mapping
            .pit_source
            .clone()
            .unwrap_or_else(|| "PIT".to_string());
        log(&format!(
            "  REPARTITION: flashing PIT {source} ({} bytes) — the bootloader applies the new partition table and reformats (wipes all data).",
            bytes.len()
        ));
        match session.send_pit(bytes) {
            Ok(()) => {
                log("  PIT sent.");
                report.pit_flashed = Some(source);
            }
            Err(error) => {
                report.failed = Some(format!("sending PIT {source} failed: {error}"));
                return report;
            }
        }
    }
    // Total de la sesión, UNA sola vez (0x64/0x02): el teléfono
    // muestra su barra con el total de TODAS las particiones
    // (descomprimido), no por partición — antes se re-anunciaba
    // en cada partición y la barra del teléfono no reflejaba el
    // flasheo completo (log 2026-11-23 20:40 EST). Si el total
    // no se puede calcular (algún .lz4 sin content size, o
    // error leyendo un fichero), se sigue con el anuncio por
    // partición de siempre: el pre-pase nunca bloquea el flasheo.
    match planned_session_total_bytes(slots, &mapping.pit, erase, repartition, selection) {
        Ok(Some(total)) => {
            log(&format!(
                "  Session total: {total} bytes (decompressed) announced once for the phone progress bar."
            ));
            if let Err(error) = session.announce_session_total_bytes(total) {
                log(&format!(
                    "  WARNING: could not announce session total ({error}); falling back to per-partition totals."
                ));
            }
        }
        Ok(None) => {
            log("  Session total unknown (some .lz4 without content size, or nothing to flash): per-partition totals as before.");
        }
        Err(error) => {
            log(&format!(
                "  WARNING: could not compute session total ({error}); per-partition totals as before."
            ));
        }
    }
    // Slots en orden BL, AP, CP, CSC, USERDATA, venga como venga
    // la lista del que llama.
    let mut ordered: Vec<&(FirmwareSlot, PathBuf)> = slots.iter().collect();
    ordered.sort_by_key(|(slot, _)| slot.order());
    for (slot, path) in ordered {
        if let Err(error) = flash_one_firmware_file(
            session,
            &mapping.pit,
            *slot,
            path,
            erase,
            repartition,
            selection,
            log,
            &mut report,
        ) {
            report.failed = Some(error);
            break;
        }
    }
    // Borrado GARANTIZADO (casilla encendida): aunque no se
    // hayan flasheado CSC ni USERDATA, el borrado ocurre igual:
    // al final de las particiones, dentro de la misma sesión y
    // antes del reinicio final, se ejecuta el NandErase
    // 0x64/0x07 verificado de OdinSession::erase_userdata()
    // (la misma función que usa la acción separada "Erase
    // userdata"; no se duplica la lógica). NO se usa la
    // variante con reinicio (erase_userdata_and_reboot): este
    // flujo cierra la sesión con end_session() y el reinicio lo
    // hace el usuario a mano, así que aquí no se cierra ni se
    // reinicia nada. Tras un fallo de flasheo no se borra nada.
    // En dry-run erase_userdata() solo anota el plan ("odin
    // erase userdata") y no envía nada.
    // Ni tras un fallo ni tras un Stop: si el usuario paró
    // durante la última partición y el flasheo llegó a
    // terminar, el borrado no debe arrancar igual (Gemini
    // tanda 8).
    if erase && report.failed.is_none() && !crate::core::cancel::cancel_requested() {
        log("  NandErase: erasing userdata (0x64/0x07) at the end of the flash — guaranteed wipe, even if neither CSC nor USERDATA was flashed.");
        match session.erase_userdata() {
            Ok(sectors) => {
                if session.dry_run().is_enabled() {
                    log("  NandErase planned (dry-run): userdata erase would run at the end of the flash.");
                } else {
                    log(&format!("  Userdata erased (NandErase, {sectors} sectors)."));
                    report.userdata_erased = true;
                }
            }
            Err(error) => {
                report.failed =
                    Some(format!("erasing userdata (NandErase) failed: {error}"));
                return report;
            }
        }
    }
    report
}

/// Flashea un solo fichero de firmware (un slot): inspecciona,
/// mapea al PIT (con la política de borrado y la selección del
/// usuario), salta lo que no tiene partición y flashea el resto
/// por el camino que le toca a cada entrada. El .pit no se
/// flashea aquí: ya se envió antes, en flash_firmware_slots.
fn flash_one_firmware_file(
    session: &mut OdinSession,
    pit: &PitData,
    slot: FirmwareSlot,
    path: &Path,
    erase: bool,
    repartition: bool,
    selection: &FlashSelection,
    log: &mut dyn FnMut(&str),
    report: &mut FirmwareFlashReport,
) -> Result<(), String> {
    let plan = inspect_firmware_file(slot, path)?;
    let mapped = map_plan_to_pit(pit, &plan, erase, repartition, selection);
    for skipped_entry in &mapped.skipped {
        log(&format!(
            "  [{}] {}: skipped ({})",
            slot.label(),
            skipped_entry.planned.entry_name,
            skipped_entry.reason
        ));
    }
    report.skipped.extend(mapped.skipped);
    if mapped.partitions.is_empty() {
        log(&format!(
            "  [{}] nothing to flash from {}",
            slot.label(),
            path.display()
        ));
        return Ok(());
    }
    match firmware_kind_of(path) {
        FirmwareFileKind::Tar => {
            flash_tar_data(session, path, &mapped.partitions, log, report)
        }
        FirmwareFileKind::SingleImage => {
            // Una imagen suelta es una sola entrada mapeada.
            let mapped_entry = &mapped.partitions[0];
            let data = std::fs::read(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            let flashed = flash_planned_entry(session, mapped_entry, &data, log)?;
            report.flashed.push(flashed);
            Ok(())
        }
    }
}

/// Flashea las entradas mapeadas de un tar, leyéndolas por
/// orden del fichero (streaming: cada entrada se lee, se
/// flashea y se suelta antes de pasar a la siguiente).
fn flash_tar_data(
    session: &mut OdinSession,
    path: &Path,
    mapped: &[MappedEntry],
    log: &mut dyn FnMut(&str),
    report: &mut FirmwareFlashReport,
) -> Result<(), String> {
    // Nombre de entrada -> entrada mapeada (la primera gana si
    // el tar trae el mismo nombre dos veces).
    let mut by_name: HashMap<String, &MappedEntry> = HashMap::new();
    for entry in mapped {
        by_name
            .entry(entry.planned.entry_name.clone())
            .or_insert(entry);
    }
    let effective = firmware_tar_effective_len(path)
        .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
    let file =
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let mut archive = tar::Archive::new(file.take(effective));
    let entries = archive
        .entries()
        .map_err(|error| format!("cannot read tar {}: {error}", path.display()))?;
    // Una entrada duplicada no se flashea dos veces.
    let mut flashed_names: HashSet<String> = HashSet::new();
    for entry in entries {
        let mut entry = entry
            .map_err(|error| format!("cannot read tar entry in {}: {error}", path.display()))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry
            .path()
            .map_err(|error| format!("cannot read tar entry name in {}: {error}", path.display()))?;
        let Some(file_name) = entry_path.file_name() else {
            continue;
        };
        let name = file_name.to_string_lossy().into_owned();
        let Some(mapped_entry) = by_name.get(&name) else {
            continue;
        };
        if !flashed_names.insert(name.clone()) {
            log(&format!("  {name}: duplicate entry, already flashed, skipped"));
            continue;
        }
        // La imagen de la entrada vive entera en RAM al
        // flashearla, igual que el flasheo de un .lz4 suelto.
        let mut data = Vec::new();
        entry
            .read_to_end(&mut data)
            .map_err(|error| format!("cannot read tar entry {name} in {}: {error}", path.display()))?;
        let flashed = flash_planned_entry(session, mapped_entry, &data, log)?;
        report.flashed.push(flashed);
    }
    Ok(())
}

/// Flashea una entrada ya mapeada por el camino que le toca:
/// .img crudo -> flash(); .img.lz4 -> passthrough comprimido si
/// el equipo lo admite, si no descompresión en el host.
fn flash_planned_entry(
    session: &mut OdinSession,
    mapped: &MappedEntry,
    data: &[u8],
    log: &mut dyn FnMut(&str),
) -> Result<FlashedEntry, String> {
    let slot = mapped.planned.slot;
    if is_userdata_partition(&mapped.pit_entry) {
        log("    WARNING: flashing USERDATA (factory image) erases all user data.");
    }
    log(&format!(
        "  [{}] flashing {} -> {} ({} bytes{})",
        slot.label(),
        mapped.planned.entry_name,
        mapped.pit_name,
        data.len(),
        if mapped.planned.compressed { ", lz4" } else { "" },
    ));
    let result = if mapped.planned.compressed {
        if session.accepts_lz4_passthrough(data) {
            log("    LZ4 passthrough: the device supports it and the frame fits; LOKE decompresses.");
            session.flash_lz4_compressed(&mapped.pit_entry, data)
        } else {
            log("    No passthrough: decompressing on the host.");
            session.flash_lz4(&mapped.pit_entry, data, None)
        }
    } else {
        session.flash(&mapped.pit_entry, data)
    };
    result.map_err(|error| {
        format!(
            "flash of {} (partition {}) failed: {error}",
            mapped.planned.entry_name, mapped.pit_name
        )
    })?;
    Ok(FlashedEntry {
        slot,
        partition: mapped.pit_name.clone(),
        entry_name: mapped.planned.entry_name.clone(),
        source_file: mapped.planned.source_file.clone(),
        size_bytes: data.len() as u64,
        compressed: mapped.planned.compressed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Una entrada ustar mínima en memoria (cabecera de 512
    /// bytes + datos + relleno a 512).
    fn ustar_entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o} ", data.len());
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        // El campo de checksum va en espacios mientras se calcula.
        header[148..156].copy_from_slice(b"        ");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|b| *b as u32).sum();
        let chk = format!("{:06o}\0 ", sum);
        header[148..156].copy_from_slice(chk.as_bytes());
        let mut out = header.to_vec();
        out.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        out.extend(std::iter::repeat(0u8).take(pad));
        out
    }

    /// Un tar en memoria con las entradas dadas + los dos
    /// bloques cero del final.
    fn ustar_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, data) in entries {
            out.extend(ustar_entry(name, data));
        }
        out.extend([0u8; 1024]);
        out
    }

    /// Un PIT mínimo válido en memoria (magic + 1 entrada):
    /// magic 0x12349876, count 1, entrada BOOT id 1.
    fn minimal_pit_bytes() -> Vec<u8> {
        let mut out = vec![0u8; 28 + 132];
        out[0..4].copy_from_slice(&0x1234_9876u32.to_le_bytes());
        out[4..8].copy_from_slice(&1u32.to_le_bytes());
        let entry = 28;
        out[entry + 8..entry + 12].copy_from_slice(&1u32.to_le_bytes());
        out[entry + 36..entry + 40].copy_from_slice(b"BOOT");
        out[entry + 68..entry + 76].copy_from_slice(b"boot.img");
        out
    }

    /// Carpeta temporal única para un test, con el fichero
    /// `name` dentro (con su nombre real, no prefijado).
    fn temp_file(dir_name: &str, file_name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aleja-firmware-tar-test-{}-{dir_name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file_name);
        let mut file = File::create(&path).unwrap();
        file.write_all(bytes).unwrap();
        path
    }

    fn pit_entry(name: &str, flash_filename: &str) -> PitEntry {
        PitEntry {
            binary_type: 0,
            device_type: 1,
            partition_id: 1,
            attributes: 0,
            update_attributes: 0,
            block_size: 0,
            block_count: 0,
            name: name.to_string(),
            flash_filename: flash_filename.to_string(),
            fota_filename: String::new(),
        }
    }

    fn test_pit() -> PitData {
        PitData {
            raw: Vec::new(),
            entries: vec![
                pit_entry("BOOT", "boot.img"),
                pit_entry("SYSTEM", "system.img"),
                pit_entry("userdata", "userdata.img"),
                pit_entry("PARAM", "param.bin"),
            ],
        }
    }

    fn planned(
        entry_name: &str,
        partition_base: &str,
        size_bytes: u64,
        compressed: bool,
        is_pit: bool,
        slot: FirmwareSlot,
    ) -> PlannedEntry {
        PlannedEntry {
            entry_name: entry_name.to_string(),
            partition_base: partition_base.to_string(),
            size_bytes,
            compressed,
            is_pit,
            source_file: "AP.tar.md5".to_string(),
            slot,
        }
    }

    #[test]
    fn md5_trailer_len_detects_32_hex_chars() {
        // Con salto de línea final (como lo escribe md5sum).
        assert_eq!(
            md5_trailer_len(b"0123456789abcdef0123456789abcdef\n"),
            33
        );
        // Sin salto de línea.
        assert_eq!(md5_trailer_len(b"0123456789ABCDEF0123456789ABCDEF"), 32);
        // Cola de ceros (fin de un .tar puro): no hay trailer.
        assert_eq!(md5_trailer_len(&[0u8; 64]), 0);
        // 31 hex no bastan.
        assert_eq!(md5_trailer_len(b"0123456789abcdef0123456789abcde"), 0);
        // Caracteres no hex al final: no hay trailer.
        assert_eq!(md5_trailer_len(b"0123456789abcdef0123456789abcdeg"), 0);
        // Cola corta.
        assert_eq!(md5_trailer_len(b"abc"), 0);
    }

    #[test]
    fn effective_len_strips_trailer_only_for_md5_files() {
        let tar = ustar_archive(&[("boot.img.lz4", b"fake-lz4")]);
        let mut tar_md5 = tar.clone();
        // Trailer md5 INCORRECTO a propósito: no se verifica,
        // solo se quita (orden del usuario).
        tar_md5.extend_from_slice(b"00000000000000000000000000000000\n");
        let tar_path = temp_file("a", "a.tar", &tar);
        let md5_path = temp_file("b", "b.tar.md5", &tar_md5);
        assert_eq!(
            firmware_tar_effective_len(&tar_path).unwrap(),
            tar.len() as u64
        );
        assert_eq!(
            firmware_tar_effective_len(&md5_path).unwrap(),
            tar.len() as u64
        );
        let _ = std::fs::remove_file(tar_path);
        let _ = std::fs::remove_file(md5_path);
    }

    #[test]
    fn classify_firmware_file_recognizes_slots_by_prefix() {
        assert_eq!(
            classify_firmware_file("BL_A115FXXS6CWK2.tar.md5"),
            Some(FirmwareSlot::Bl)
        );
        assert_eq!(
            classify_firmware_file("ap_a115f.tar"),
            Some(FirmwareSlot::Ap)
        );
        assert_eq!(
            classify_firmware_file("CP_A115FXXS6CWK1.tar.md5"),
            Some(FirmwareSlot::Cp)
        );
        assert_eq!(
            classify_firmware_file("CSC_OJM_A115FOJM6CWK1.tar.md5"),
            Some(FirmwareSlot::Csc)
        );
        assert_eq!(
            classify_firmware_file("HOME_CSC_OJM_A115F.tar.md5"),
            Some(FirmwareSlot::Csc)
        );
        assert_eq!(
            classify_firmware_file("USERDATA_A115F.tar.md5"),
            Some(FirmwareSlot::Userdata)
        );
        assert_eq!(
            classify_firmware_file("userdata_a115f.tar"),
            Some(FirmwareSlot::Userdata)
        );
    }

    #[test]
    fn classify_firmware_file_rejects_non_firmware_names() {
        assert_eq!(classify_firmware_file("boot.img.lz4"), None);
        assert_eq!(classify_firmware_file("BL_A115F.zip"), None);
        assert_eq!(classify_firmware_file("random.tar.md5"), None);
        assert_eq!(classify_firmware_file("BLA_A115F.tar.md5"), None);
        assert_eq!(classify_firmware_file("BL.tar"), None);
        assert_eq!(classify_firmware_file(""), None);
    }

    #[test]
    fn autofill_slots_picks_first_alphabetical_per_slot() {
        // Dos BL_: gana el primero en orden alfabético. Una
        // carpeta llamada BL_... se ignora (no es fichero) y
        // boot.img.lz4 también (no es firmware de slot).
        let dir = std::env::temp_dir().join(format!(
            "aleja-firmware-tar-test-{}-autofill",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("BL_subdir")).unwrap();
        for name in [
            "BL_B.tar.md5",
            "BL_A.tar.md5",
            "AP_A115F.tar.md5",
            "CP_A115F.tar.md5",
            "HOME_CSC_OJM.tar.md5",
            "USERDATA_A115F.tar",
            "boot.img.lz4",
            "notes.txt",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let found = autofill_slots(&dir);
        assert_eq!(found.len(), 5);
        assert_eq!(found[0].0, FirmwareSlot::Bl);
        assert!(found[0].1.ends_with("BL_A.tar.md5"));
        assert_eq!(found[1].0, FirmwareSlot::Ap);
        assert_eq!(found[2].0, FirmwareSlot::Cp);
        assert_eq!(found[3].0, FirmwareSlot::Csc);
        assert_eq!(found[4].0, FirmwareSlot::Userdata);
        // Carpeta vacía o que no se puede leer: nada.
        let empty = dir.join("vacia");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(autofill_slots(&empty).is_empty());
        assert!(autofill_slots(&dir.join("no-existe")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_enabled_slots_excludes_disabled_and_empty() {
        let paths = [
            (FirmwareSlot::Bl, "bl.tar".to_string()),
            (FirmwareSlot::Ap, "ap.tar".to_string()),
            (FirmwareSlot::Cp, String::new()),
            (FirmwareSlot::Csc, "csc.tar".to_string()),
            (FirmwareSlot::Userdata, "userdata.tar".to_string()),
        ];
        let enabled = [true, false, true, true, false];
        let out = collect_enabled_slots(paths, enabled);
        assert_eq!(
            out,
            vec![
                (FirmwareSlot::Bl, "bl.tar".to_string()),
                (FirmwareSlot::Csc, "csc.tar".to_string()),
            ]
        );
        // Todo activado y con fichero: los 5, en orden.
        let all = collect_enabled_slots(
            [
                (FirmwareSlot::Bl, " bl.tar ".to_string()),
                (FirmwareSlot::Ap, "ap.tar".to_string()),
                (FirmwareSlot::Cp, "cp.tar".to_string()),
                (FirmwareSlot::Csc, "csc.tar".to_string()),
                (FirmwareSlot::Userdata, "ud.tar".to_string()),
            ],
            [true; 5],
        );
        assert_eq!(all.len(), 5);
        assert_eq!(all[0].1, "bl.tar");
    }

    /// Un .tar.md5 en memoria: cuerpo + trailer
    /// `<hex>  <nombre>.tar\n` (formato real de Samsung).
    fn tar_md5_fixture(body: &[u8], file_name: &str, hex: &str) -> Vec<u8> {
        let mut out = body.to_vec();
        out.extend_from_slice(format!("{hex}  {file_name}\n").as_bytes());
        out
    }

    #[test]
    fn verify_tar_md5_accepts_samsung_trailer() {
        let body = ustar_archive(&[("boot.img", b"1234")]);
        let hex = md5_hex(&body);
        let bytes = tar_md5_fixture(&body, "AP_A115F.tar", &hex);
        let path = temp_file("verify-ok", "AP_A115F.tar.md5", &bytes);
        assert_eq!(verify_tar_md5(&path), Ok(()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn verify_tar_md5_accepts_bare_hex_trailer() {
        // Formato md5sum: solo el hex + salto de línea.
        let body = b"hello";
        let hex = md5_hex(body);
        let mut bytes = body.to_vec();
        bytes.extend_from_slice(format!("{hex}\n").as_bytes());
        let path = temp_file("verify-bare", "AP_X.tar.md5", &bytes);
        assert_eq!(verify_tar_md5(&path), Ok(()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn verify_tar_md5_rejects_wrong_md5() {
        let body = ustar_archive(&[("boot.img", b"1234")]);
        let bytes = tar_md5_fixture(&body, "AP_A115F.tar", &"0".repeat(32));
        let path = temp_file("verify-bad", "AP_A115F.tar.md5", &bytes);
        let error = verify_tar_md5(&path).expect_err("wrong md5 must fail");
        assert!(error.contains("md5 mismatch"), "{error}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn verify_tar_md5_accepts_plain_tar_without_checking() {
        // .tar puro: no trae md5, se acepta sin verificar.
        let body = ustar_archive(&[("boot.img", b"1234")]);
        let path = temp_file("verify-plain", "AP_A115F.tar", &body);
        assert_eq!(verify_tar_md5(&path), Ok(()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn verify_tar_md5_rejects_md5_file_without_trailer() {
        // .tar.md5 sin línea final válida: dice traer md5 y no
        // lo trae. El cuerpo de un tar termina en ceros, nunca
        // en 32 hex: no hay falsos positivos.
        let body = ustar_archive(&[("boot.img", b"1234")]);
        let path = temp_file("verify-notrailer", "AP_A115F.tar.md5", &body);
        assert!(verify_tar_md5(&path).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        // Fichero vacío: tampoco hay trailer.
        let empty = temp_file("verify-empty", "AP_A115F.tar.md5", b"");
        assert!(verify_tar_md5(&empty).is_err());
        let _ = std::fs::remove_dir_all(empty.parent().unwrap());
    }

    #[test]
    fn inspect_tar_lists_entries_without_reading_data() {
        let tar = ustar_archive(&[
            ("boot.img.lz4", b"fake-lz4-data"),
            ("system.img", b"fake-raw-data"),
        ]);
        let path = temp_file("c", "c.tar", &tar);
        let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].entry_name, "boot.img.lz4");
        assert_eq!(plan[0].partition_base, "boot");
        assert_eq!(plan[0].size_bytes, 13);
        assert!(plan[0].compressed);
        assert!(!plan[0].is_pit);
        assert_eq!(plan[1].entry_name, "system.img");
        assert_eq!(plan[1].partition_base, "system");
        assert!(!plan[1].compressed);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn inspect_tar_flags_pit_entries() {
        let tar = ustar_archive(&[
            ("A125U1.pit", &minimal_pit_bytes()),
            ("boot.img.lz4", b"fake-lz4-data"),
        ]);
        let path = temp_file("pit", "CSC.tar.md5", &tar);
        let plan = inspect_firmware_file(FirmwareSlot::Csc, &path).unwrap();
        assert_eq!(plan.len(), 2);
        assert!(plan[0].is_pit);
        assert_eq!(plan[0].partition_base, "a125u1");
        assert!(!plan[1].is_pit);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn inspect_tar_md5_ignores_wrong_md5_trailer() {
        let tar = ustar_archive(&[("boot.img.lz4", b"fake-lz4-data")]);
        let mut tar_md5 = tar.clone();
        // Un md5 cualquiera (incluso erróneo) se quita sin verificar.
        tar_md5.extend_from_slice(b"deadbeefdeadbeefdeadbeefdeadbeef");
        let path = temp_file("d", "d.tar.md5", &tar_md5);
        let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].entry_name, "boot.img.lz4");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn inspect_tar_with_no_files_errors() {
        let tar = ustar_archive(&[]);
        let path = temp_file("e", "e.tar", &tar);
        assert!(inspect_firmware_file(FirmwareSlot::Bl, &path).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn inspect_single_image_is_one_entry() {
        let path = temp_file("f", "boot.img.lz4", b"fake-lz4");
        let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].entry_name, "boot.img.lz4");
        assert_eq!(plan[0].partition_base, "boot");
        assert!(plan[0].compressed);
        assert!(!plan[0].is_pit);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn inspect_single_pit_file_is_a_pit_entry() {
        let path = temp_file("g", "X.pit", &minimal_pit_bytes());
        let plan = inspect_firmware_file(FirmwareSlot::Csc, &path).unwrap();
        assert_eq!(plan.len(), 1);
        assert!(plan[0].is_pit);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn partition_base_cases() {
        assert_eq!(partition_base_from_entry_name("boot.img.lz4"), "boot");
        assert_eq!(partition_base_from_entry_name("BOOT.IMG.LZ4"), "boot");
        assert_eq!(partition_base_from_entry_name("system.img"), "system");
        assert_eq!(partition_base_from_entry_name("sboot.bin"), "sboot");
        assert_eq!(partition_base_from_entry_name("up_param.bin"), "up_param");
        assert_eq!(partition_base_from_entry_name("vbmeta.img.lz4"), "vbmeta");
        assert_eq!(partition_base_from_entry_name("userdata"), "userdata");
        assert_eq!(partition_base_from_entry_name("A125U1.pit"), "a125u1");
    }

    #[test]
    fn map_plan_to_pit_matches_name_and_flash_filename() {
        let pit = test_pit();
        let plan = vec![
            planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
            planned("system.img", "system", 200, false, false, FirmwareSlot::Ap),
            planned("param.bin", "param", 50, false, false, FirmwareSlot::Bl),
        ];
        let mapped = map_plan_to_pit(&pit, &plan, true, true, &FlashSelection::default());
        assert_eq!(mapped.partitions.len(), 3);
        assert_eq!(mapped.partitions[0].pit_name, "BOOT");
        assert_eq!(mapped.partitions[1].pit_name, "SYSTEM");
        assert_eq!(mapped.partitions[2].pit_name, "PARAM");
        assert!(mapped.skipped.is_empty());
        assert!(mapped.pit.is_none());
    }

    #[test]
    fn map_plan_skips_entries_without_pit_partition_and_empty_files() {
        let pit = test_pit();
        let plan = vec![
            planned("unknown.img", "unknown", 100, false, false, FirmwareSlot::Ap),
            planned("boot.img.lz4", "boot", 0, true, false, FirmwareSlot::Ap),
        ];
        let mapped = map_plan_to_pit(&pit, &plan, true, true, &FlashSelection::default());
        assert!(mapped.partitions.is_empty());
        assert_eq!(mapped.skipped.len(), 2);
        assert!(mapped.skipped[0].reason.contains("no partition 'unknown'"));
        assert!(mapped.skipped[1].reason.contains("empty"));
    }

    #[test]
    fn flash_selection_marks_and_unmarks_entries() {
        let mut selection = FlashSelection::default();
        assert!(selection.is_empty());
        let boot = planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap);
        assert!(selection.is_selected(&boot));
        assert!(selection.is_selected_named(FirmwareSlot::Ap, "boot.img.lz4"));
        selection.deselect(FirmwareSlot::Ap, "boot.img.lz4");
        assert!(!selection.is_selected(&boot));
        assert!(!selection.is_selected_named(FirmwareSlot::Ap, "boot.img.lz4"));
        assert_eq!(selection.deselected_count(), 1);
        selection.select(FirmwareSlot::Ap, "boot.img.lz4");
        assert!(selection.is_selected(&boot));
        assert!(selection.is_empty());
    }

    #[test]
    fn flash_selection_clear_slot_forgets_only_that_slot() {
        let mut selection = FlashSelection::default();
        selection.deselect(FirmwareSlot::Ap, "boot.img.lz4");
        selection.deselect(FirmwareSlot::Bl, "aboot.mbn");
        assert_eq!(selection.deselected_count(), 2);
        selection.clear_slot(FirmwareSlot::Ap);
        assert_eq!(selection.deselected_count(), 1);
        assert!(selection.is_selected_named(FirmwareSlot::Ap, "boot.img.lz4"));
        assert!(!selection.is_selected_named(FirmwareSlot::Bl, "aboot.mbn"));
    }

    #[test]
    fn map_plan_to_pit_honors_user_selection() {
        let pit = test_pit();
        let plan = vec![
            planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
            planned("system.img", "system", 200, false, false, FirmwareSlot::Ap),
            planned("param.bin", "param", 50, false, false, FirmwareSlot::Bl),
        ];
        // Sin selección: las tres mapean.
        let mapped = map_plan_to_pit(&pit, &plan, true, true, &FlashSelection::default());
        assert_eq!(mapped.partitions.len(), 3);
        // Desmarcando boot: solo system y param mapean; boot
        // queda en skipped con el motivo de deselección.
        let mut selection = FlashSelection::default();
        selection.deselect(FirmwareSlot::Ap, "boot.img.lz4");
        let mapped = map_plan_to_pit(&pit, &plan, true, true, &selection);
        assert_eq!(mapped.partitions.len(), 2);
        assert_eq!(mapped.partitions[0].pit_name, "SYSTEM");
        assert_eq!(mapped.partitions[1].pit_name, "PARAM");
        assert_eq!(mapped.skipped.len(), 1);
        assert_eq!(mapped.skipped[0].planned.entry_name, "boot.img.lz4");
        assert!(mapped.skipped[0].reason.contains("deselected"));
        // La deselección no toca el .pit: con repartition
        // encendido sigue en mapped.pit aunque se desmarque su entrada.
        let pit_plan = vec![
            planned("A125U1.pit", "a125u1", 100, false, true, FirmwareSlot::Csc),
            planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
        ];
        let mut selection = FlashSelection::default();
        selection.deselect(FirmwareSlot::Csc, "A125U1.pit");
        let mapped = map_plan_to_pit(&pit, &pit_plan, true, true, &selection);
        assert!(mapped.pit.is_some());
        assert_eq!(mapped.partitions.len(), 1);
    }

    /// Cabecera mínima de un frame LZ4 con content size (15
    /// bytes: magic + FLG con content size + BD + content size
    /// + checksum de cabecera). Sin bloques: solo vale para
    /// leer la cabecera, no para descomprimir.
    fn lz4_frame_header_with_content_size(size: u64) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0x184D2204u32.to_le_bytes());
        out.push(0x68); // versión 01 + content size + bloques independientes
        out.push(0x60); // bloque máximo 1 MiB
        out.extend_from_slice(&size.to_le_bytes());
        out.push(0); // checksum de cabecera (no se verifica)
        out
    }

    /// Cabecera mínima sin content size (7 bytes).
    fn lz4_frame_header_without_content_size() -> Vec<u8> {
        vec![0x04, 0x22, 0x4D, 0x18, 0x60, 0x60, 0]
    }

    #[test]
    fn session_total_sums_decompressed_sizes_and_skips_the_rest() {
        // AP con boot.img.lz4 (descomprimido 100), boot.img
        // crudo (50 B), userdata.img.lz4 (descomprimido 300),
        // fota.zip (sin partición en el PIT) y un .pit: el total
        // suma solo lo mapeado a particiones — el .pit no se
        // cuenta nunca (se envía por 0x65) y lo saltado tampoco.
        // (borrado, repartition): (NO, NO) = 150; (SÍ, NO) =
        // 450 (userdata mapeada); (NO, SÍ) = 150 (userdata
        // omitida, .pit en mapped.pit pero fuera del total);
        // (SÍ, SÍ) = 450. Desmarcando boot.img, el total es 100.
        let header = lz4_frame_header_with_content_size(100);
        let userdata_header = lz4_frame_header_with_content_size(300);
        let tar = ustar_archive(&[
            ("boot.img.lz4", header.as_slice()),
            ("boot.img", &[0u8; 50]),
            ("userdata.img.lz4", userdata_header.as_slice()),
            ("fota.zip", &[0u8; 10]),
            ("A11Q_EUR_OPEN.pit", &[0u8; 20]),
        ]);
        let path = temp_file("total", "AP.tar.md5", &tar);
        let pit = test_pit();
        let slots = vec![(FirmwareSlot::Ap, path.clone())];
        let total = planned_session_total_bytes(&slots, &pit, false, false, &FlashSelection::default())
            .expect("total computation must not fail");
        assert_eq!(total, Some(150));
        let mut selection = FlashSelection::default();
        selection.deselect(FirmwareSlot::Ap, "boot.img");
        let total = planned_session_total_bytes(&slots, &pit, false, false, &selection)
            .expect("total computation must not fail");
        assert_eq!(total, Some(100));
        // Con repartition encendido el .pit va a mapped.pit, no
        // a partitions: el total sigue siendo 150 (el .pit no se
        // cuenta, se envía por 0x65).
        let total = planned_session_total_bytes(&slots, &pit, false, true, &FlashSelection::default())
            .expect("total computation must not fail");
        assert_eq!(total, Some(150));
        // Con borrado encendido y repartition apagado, userdata
        // se mapea (300) y el .pit sigue fuera: 450.
        let total = planned_session_total_bytes(&slots, &pit, true, false, &FlashSelection::default())
            .expect("total computation must not fail");
        assert_eq!(total, Some(450));
        // Con los dos encendidos: userdata mapeada (300) y .pit
        // en mapped.pit, fuera del total: 450.
        let total = planned_session_total_bytes(&slots, &pit, true, true, &FlashSelection::default())
            .expect("total computation must not fail");
        assert_eq!(total, Some(450));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn session_total_is_none_without_lz4_content_size() {
        // Un .lz4 sin content size en la cabecera no deja saber
        // su tamaño descomprimido: el total es None y el flasheo
        // sigue con el anuncio por partición de siempre.
        let header = lz4_frame_header_without_content_size();
        let tar = ustar_archive(&[("boot.img.lz4", header.as_slice())]);
        let path = temp_file("total-none", "AP.tar.md5", &tar);
        let pit = test_pit();
        let slots = vec![(FirmwareSlot::Ap, path.clone())];
        let total = planned_session_total_bytes(&slots, &pit, false, false, &FlashSelection::default())
            .expect("total computation must not fail");
        assert_eq!(total, None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn session_total_errors_on_corrupt_lz4_header() {
        // Una cabecera LZ4 inválida (magic malo) NO es "sin
        // content size": es un error, para que el informe lo
        // diga y el flasheo lo rechace con su propio error
        // (Gemini tanda 10).
        let tar = ustar_archive(&[("boot.img.lz4", b"not-an-lz4-frame-at-all")]);
        let path = temp_file("total-corrupt", "AP.tar.md5", &tar);
        let pit = test_pit();
        let slots = vec![(FirmwareSlot::Ap, path.clone())];
        let total = planned_session_total_bytes(&slots, &pit, false, false, &FlashSelection::default());
        assert!(total.is_err());
        assert!(total.unwrap_err().contains("invalid LZ4 header"));
        let _ = std::fs::remove_file(path);
    }

    /// Una entrada flasheada mínima para los tests de
    /// should_reboot_after_flash.
    fn flashed_entry() -> FlashedEntry {
        FlashedEntry {
            slot: FirmwareSlot::Ap,
            partition: "BOOT".to_string(),
            entry_name: "boot.img.lz4".to_string(),
            source_file: "AP.tar.md5".to_string(),
            size_bytes: 100,
            compressed: true,
        }
    }

    #[test]
    fn reboot_decision_empty_report_is_false() {
        // Informe vacío (todo saltado): is_success() es true,
        // pero no hubo trabajo: no reinicia.
        let report = FirmwareFlashReport::default();
        assert!(report.is_success());
        assert!(!should_reboot_after_flash(&report, false, false));
    }

    #[test]
    fn reboot_decision_success_with_partitions_is_true() {
        let report = FirmwareFlashReport {
            flashed: vec![flashed_entry()],
            ..Default::default()
        };
        assert!(should_reboot_after_flash(&report, false, false));
    }

    #[test]
    fn reboot_decision_success_with_pit_only_is_true() {
        let report = FirmwareFlashReport {
            pit_flashed: Some("[CSC] A125U1.pit".to_string()),
            ..Default::default()
        };
        assert!(should_reboot_after_flash(&report, false, false));
    }

    #[test]
    fn reboot_decision_success_with_erase_only_is_true() {
        // Solo el NandErase garantizado ejecutado: el teléfono
        // cambió y debe reiniciar.
        let report = FirmwareFlashReport {
            userdata_erased: true,
            ..Default::default()
        };
        assert!(should_reboot_after_flash(&report, false, false));
    }

    #[test]
    fn reboot_decision_failed_report_is_false() {
        let report = FirmwareFlashReport {
            flashed: vec![flashed_entry()],
            failed: Some("flash failed".to_string()),
            ..Default::default()
        };
        assert!(!should_reboot_after_flash(&report, false, false));
    }

    #[test]
    fn reboot_decision_dry_run_is_false() {
        let report = FirmwareFlashReport {
            flashed: vec![flashed_entry()],
            ..Default::default()
        };
        assert!(!should_reboot_after_flash(&report, true, false));
    }

    #[test]
    fn reboot_decision_cancelled_is_false() {
        let report = FirmwareFlashReport {
            flashed: vec![flashed_entry()],
            ..Default::default()
        };
        assert!(!should_reboot_after_flash(&report, false, true));
    }

    #[test]
    fn session_total_counts_single_lz4_image() {
        // Una imagen .lz4 suelta (no un tar): su content size
        // es su tamaño descomprimido.
        let header = lz4_frame_header_with_content_size(777);
        let path = temp_file("total-single", "boot.img.lz4", &header);
        let pit = test_pit();
        let slots = vec![(FirmwareSlot::Ap, path.clone())];
        let total = planned_session_total_bytes(&slots, &pit, false, false, &FlashSelection::default())
            .expect("total computation must not fail");
        assert_eq!(total, Some(777));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn report_display_shows_guaranteed_userdata_erase() {
        // El informe deja constancia del NandErase garantizado
        // cuando se ejecutó de verdad; sin él, no aparece.
        let mut report = FirmwareFlashReport::default();
        report.userdata_erased = true;
        assert!(report
            .display()
            .contains("userdata erase (NandErase 0x64/0x07): done"));
        let empty = FirmwareFlashReport::default();
        assert!(empty.display().contains("flashed 0 partition(s):"));
        assert!(!empty.display().contains("userdata erase"));
        assert!(empty.is_success());
    }

    #[test]
    fn pit_entry_goes_to_pit_only_when_repartition_is_on() {
        let pit = test_pit();
        let plan = vec![
            planned("A125U1.pit", "a125u1", 160, false, true, FirmwareSlot::Csc),
            planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
        ];
        // Repartition apagado (por defecto): el .pit se omite,
        // aunque el borrado esté encendido.
        let mapped = map_plan_to_pit(&pit, &plan, true, false, &FlashSelection::default());
        assert!(mapped.pit.is_none());
        assert_eq!(mapped.partitions.len(), 1);
        assert_eq!(mapped.skipped.len(), 1);
        assert!(mapped.skipped[0].reason.contains("repartition desactivado"));
        assert!(mapped.skipped[0].reason.contains(".pit"));
        // Repartition encendido, borrado apagado: el .pit va al
        // plan de repartición (no depende del borrado).
        let mapped = map_plan_to_pit(&pit, &plan, false, true, &FlashSelection::default());
        assert!(mapped.pit.is_some());
        assert_eq!(mapped.pit.as_ref().unwrap().entry_name, "A125U1.pit");
        assert_eq!(mapped.partitions.len(), 1);
        assert!(mapped.skipped.is_empty());
    }

    #[test]
    fn userdata_image_is_omitted_without_erase_and_mapped_with_erase() {
        let pit = test_pit();
        let plan = vec![
            planned(
                "userdata.img.lz4",
                "userdata",
                300,
                true,
                false,
                FirmwareSlot::Userdata,
            ),
            planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
        ];
        // Borrado apagado (por defecto): userdata se omite.
        let mapped = map_plan_to_pit(&pit, &plan, false, false, &FlashSelection::default());
        assert_eq!(mapped.partitions.len(), 1);
        assert_eq!(mapped.partitions[0].pit_name, "BOOT");
        assert_eq!(mapped.skipped.len(), 1);
        assert!(mapped.skipped[0].reason.contains("borrado desactivado"));
        assert!(mapped.skipped[0].reason.contains("USERDATA"));
        // Borrado apagado pero repartition encendido: userdata
        // se sigue omitiendo (la repartición no la incluye).
        let mapped = map_plan_to_pit(&pit, &plan, false, true, &FlashSelection::default());
        assert_eq!(mapped.partitions.len(), 1);
        assert_eq!(mapped.partitions[0].pit_name, "BOOT");
        assert_eq!(mapped.skipped.len(), 1);
        assert!(mapped.skipped[0].reason.contains("borrado desactivado"));
        // Borrado encendido, repartition apagado: userdata se
        // mapea como una más (no depende de la repartición).
        let mapped = map_plan_to_pit(&pit, &plan, true, false, &FlashSelection::default());
        assert_eq!(mapped.partitions.len(), 2);
        assert_eq!(mapped.partitions[0].pit_name, "userdata");
        assert!(mapped.skipped.is_empty());
    }

    #[test]
    fn is_userdata_image_matches_usrdata_alias() {
        // La grafía PMT "USRDATA" también es userdata: el
        // partition_base llega en minúsculas ("usrdata").
        assert!(planned(
            "USRDATA.img.lz4",
            "usrdata",
            300,
            true,
            false,
            FirmwareSlot::Userdata
        )
        .is_userdata_image());
        assert!(!planned(
            "boot.img.lz4",
            "boot",
            100,
            true,
            false,
            FirmwareSlot::Ap
        )
        .is_userdata_image());
    }

    #[test]
    fn resolve_mapping_pit_uses_tar_pit_when_repartition_is_on() {
        let device_pit = test_pit();
        // El tar CSC trae un PIT nuevo (minimal_pit_bytes: una
        // sola entrada BOOT). El mapeo contra el PIT nuevo debe
        // encontrar BOOT, no las del equipo.
        let tar = ustar_archive(&[
            ("NEW.pit", &minimal_pit_bytes()),
            ("boot.img.lz4", b"fake-lz4-data"),
        ]);
        let path = temp_file("h", "CSC.tar.md5", &tar);
        let plan = inspect_firmware_file(FirmwareSlot::Csc, &path).unwrap();
        let plans = vec![(FirmwareSlot::Csc, path.display().to_string(), plan.clone())];
        // Repartition encendido: el PIT nuevo es el de mapeo.
        let mapping = resolve_mapping_pit(&device_pit, &plans, true).unwrap();
        assert!(mapping.pit_bytes.is_some());
        assert!(mapping.pit_source.is_some());
        assert_eq!(mapping.pit.entries.len(), 1);
        assert_eq!(mapping.pit.entries[0].name, "BOOT");
        // El plan mapeado contra el PIT nuevo solo trae BOOT.
        let mapped = map_plan_to_pit(&mapping.pit, &plan, true, true, &FlashSelection::default());
        assert_eq!(mapped.partitions.len(), 1);
        assert_eq!(mapped.partitions[0].pit_name, "BOOT");
        assert!(mapped.pit.is_some());
        // Repartition apagado: se mapea con el PIT del equipo y
        // no hay bytes que enviar (el .pit se omite).
        let mapping = resolve_mapping_pit(&device_pit, &plans, false).unwrap();
        assert!(mapping.pit_bytes.is_none());
        assert!(mapping.pit_source.is_none());
        assert_eq!(mapping.pit.entries.len(), 4);
        let mapped = map_plan_to_pit(&mapping.pit, &plan, false, false, &FlashSelection::default());
        assert_eq!(mapped.partitions.len(), 1);
        assert!(mapped.pit.is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn resolve_mapping_pit_rejects_corrupt_pit() {
        let device_pit = test_pit();
        let tar = ustar_archive(&[("BAD.pit", b"esto no es un PIT")]);
        let path = temp_file("i", "CSC.tar.md5", &tar);
        let plan = inspect_firmware_file(FirmwareSlot::Csc, &path).unwrap();
        let plans = vec![(FirmwareSlot::Csc, path.display().to_string(), plan)];
        assert!(resolve_mapping_pit(&device_pit, &plans, true).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn read_firmware_entry_bytes_roundtrip() {
        let tar = ustar_archive(&[
            ("boot.img.lz4", b"fake-lz4-data"),
            ("system.img", b"fake-raw"),
        ]);
        let path = temp_file("j", "AP.tar.md5", &tar);
        assert_eq!(
            read_firmware_entry_bytes(&path, "boot.img.lz4").unwrap(),
            b"fake-lz4-data"
        );
        assert_eq!(
            read_firmware_entry_bytes(&path, "system.img").unwrap(),
            b"fake-raw"
        );
        assert!(read_firmware_entry_bytes(&path, "nope.img").is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn flash_report_display_lists_flashed_skipped_and_failure() {
        let mut report = FirmwareFlashReport::default();
        report.pit_flashed = Some("[CSC] A125U1.pit".to_string());
        report.flashed.push(FlashedEntry {
            slot: FirmwareSlot::Ap,
            partition: "BOOT".to_string(),
            entry_name: "boot.img.lz4".to_string(),
            source_file: "AP.tar.md5".to_string(),
            size_bytes: 100,
            compressed: true,
        });
        report.skipped.push(SkippedEntry {
            planned: planned("unknown.img", "unknown", 100, false, false, FirmwareSlot::Ap),
            reason: "no partition 'unknown' in the PIT".to_string(),
        });
        let text = report.display();
        assert!(text.contains("A125U1.pit"));
        assert!(text.contains("boot.img.lz4 -> BOOT"));
        assert!(text.contains("unknown.img"));
        assert!(report.is_success());
        report.failed = Some("flash of system.img failed".to_string());
        assert!(!report.is_success());
        assert!(report.display().contains("FAILED"));
    }

    #[test]
    fn slots_are_ordered_bl_ap_cp_csc_userdata() {
        let labels: Vec<&str> = FirmwareSlot::ALL.iter().map(|s| s.label()).collect();
        assert_eq!(labels, vec!["BL", "AP", "CP", "CSC", "USERDATA"]);
    }
}
