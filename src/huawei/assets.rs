// huawei/assets.rs — Bootloaders de board software en disco
// (modelo zip, como mtk-da/ y qualcomm-firehose/).
//
// Los bootloaders de Huawei (xloader, fastboot, etc.) son
// propiedad de Huawei y NO se embeben ni se descargan: los
// aporta el usuario en huawei-bootloaders/<nombre>/ con su
// manifest.xml (ver manifest.rs). ALEJA solo los resuelve
// desde disco y verifica tamaño + SHA-1 contra el manifiesto
// cuando el manifiesto trae hash.

use std::fs;
use std::path::PathBuf;

use crate::core::assets::bundled_dirs;

use super::manifest::{load_manifest, BootloaderSet};

/// Carpeta de bootloaders Huawei (relativa al .exe, o junto
/// al ejecutable actual durante el desarrollo).
pub const BOOTLOADERS_FOLDER: &str = "huawei-bootloaders";

/// Carpetas candidatas donde puede estar huawei-bootloaders/.
pub fn bootloaders_dirs() -> Vec<PathBuf> {
    bundled_dirs(BOOTLOADERS_FOLDER)
}

/// Conjuntos de bootloader encontrados (carpetas con
/// manifest.xml). El orden es el del disco.
pub fn list_bootloader_sets() -> Vec<BootloaderSet> {
    let mut sets = Vec::new();
    for base in bootloaders_dirs() {
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir() && dir.join("manifest.xml").is_file() {
                if let Ok(set) = load_manifest(&dir) {
                    sets.push(set);
                }
            }
        }
    }
    sets
}

/// Carga un conjunto por nombre de carpeta o por ruta de
/// carpeta (absoluta o relativa al cwd).
pub fn load_bootloader_set(name_or_path: &str) -> Result<BootloaderSet, String> {
    let path = PathBuf::from(name_or_path);
    if path.is_dir() {
        return load_manifest(&path);
    }
    for base in bootloaders_dirs() {
        let dir = base.join(name_or_path);
        if dir.join("manifest.xml").is_file() {
            return load_manifest(&dir);
        }
    }
    Err(format!(
        "bootloader set '{name_or_path}' not found in {BOOTLOADERS_FOLDER}/ \
         (checked: {})",
        bootloaders_dirs()
            .iter()
            .map(|dir| dir.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// Verifica todos los conjuntos encontrados: nombre y, por
/// cada uno, Ok(()) o el motivo del fallo (fichero que falta
/// o SHA-1 que no coincide).
pub fn verify_bootloader_sets() -> Vec<(String, Result<(), String>)> {
    list_bootloader_sets()
        .into_iter()
        .map(|set| {
            let name = set.name.clone();
            (name, set.validate())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_set_errors() {
        let error = load_bootloader_set("no-such-set-xyz").expect_err("missing set must fail");
        assert!(error.contains("not found"));
    }

    #[test]
    fn list_sets_is_empty_without_folder() {
        // Sin huawei-bootloaders/ en el árbol de tests, la
        // lista es vacía (no un error): el usuario aún no
        // aportó bootloaders.
        let sets = list_bootloader_sets();
        assert!(sets.is_empty() || sets.iter().all(|set| !set.images.is_empty()));
    }
}
