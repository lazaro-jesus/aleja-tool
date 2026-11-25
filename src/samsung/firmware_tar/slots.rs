use std::path::{Path, PathBuf};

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
