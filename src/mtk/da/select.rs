// select.rs — elegir qué fichero DA usar para un equipo.
//
// Cómo saben los programas qué DA usar: no es por modelo, es por
// chip. El BROM dice el hw_code (GET_HW_CODE); la tabla de chips
// lo traduce a dacode; y el DA que sirve es cualquiera cuyo
// fichero parseado traiga una entrada con ese dacode (mtkclient
// hace lo mismo con daconfig + brom_config). El orden:
//   1. la ruta que pide el usuario o el catálogo (hint): si trae
//      la entrada, se usa tal cual;
//   2. si no, los 4 DA del paquete (mtk-da/), por orden;
//   3. si no, cualquier *.bin de la carpeta mtk-da/ (da/ o la
//      raíz): así, si Lachi suelta ahí el AllInOne de Telegram,
//      se recoge solo sin tocar el catálogo.
// Si nada cubre el chip, el error dice qué se probó.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::assets::{asset_dirs, asset_entry_for_rel, asset_path, MtkAsset};
use super::chips::dacode_for_brom_hw_code;
use super::parser::{parse_da_file, DaFile};
use crate::core::assets::verify_file;

/// Un DA elegido para el equipo: ruta + bytes + parseado.
#[derive(Debug)]
pub struct DaSelection {
    /// Ruta del fichero DA elegido.
    pub path: String,
    /// Bytes del fichero (las regiones se sacan de aquí).
    pub data: Vec<u8>,
    /// Fichero parseado (su entrada cubre el chip).
    pub file: DaFile,
    /// true si se eligió solo (la ruta pedida no cubría el chip).
    pub auto_picked: bool,
}

/// DA empaquetados que se prueban por orden (los 4 de mtk-da/).
/// La V5 va primera: 50 entradas, la cobertura más amplia.
pub const KNOWN_DA_ASSETS: [MtkAsset; 4] = [
    MtkAsset::DaV5,
    MtkAsset::DaV6,
    MtkAsset::OppoAllInOneDa,
    MtkAsset::XiaomiAllInOneDa,
];

/// Lee y parsea un fichero DA; Some si parsea y trae entrada
/// para el dacode.
fn load_da_with_entry(path: &Path, dacode: u16) -> Option<(Vec<u8>, DaFile)> {
    let data = std::fs::read(path).ok()?;
    let file = parse_da_file(&data).ok()?;
    file.find_entry(dacode)?;
    Some((data, file))
}

/// `true` si la ruta es un fichero DA por su extensión, sin
/// distinguir mayúsculas: en Windows los .BIN también son DA
/// (el filtro comparaba ext == "bin" y los saltaba).
fn is_da_bin_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bin"))
}

/// Elige el DA para el hw_code BROM del equipo. El hint es la
/// ruta que pide el usuario o el catálogo (vacía = sin pista).
/// Err si el chip no está en la tabla o si ningún DA probado
/// trae entrada para él (el mensaje dice qué se probó).
pub fn select_da_for_hw_code(brom_hw_code: u16, hint_path: &str) -> Result<DaSelection, String> {
    let Some(dacode) = dacode_for_brom_hw_code(brom_hw_code) else {
        return Err(format!(
            "chip 0x{brom_hw_code:04x} no está en la tabla de chips MTK (dacode desconocido): no se sabe qué DA usar"
        ));
    };
    let mut tried: Vec<String> = Vec::new();
    let mut tried_names: HashSet<String> = HashSet::new();
    // 1. La ruta pedida (usuario o catálogo).
    let hint = hint_path.trim();
    if !hint.is_empty() {
        let path = Path::new(hint);
        tried.push(hint.to_string());
        if let Some(name) = path.file_name() {
            tried_names.insert(name.to_string_lossy().into_owned());
        }
        if let Some((data, file)) = load_da_with_entry(path, dacode) {
            return Ok(DaSelection {
                path: hint.to_string(),
                data,
                file,
                auto_picked: false,
            });
        }
    }
    // 2. Los DA empaquetados, por orden.
    for asset in KNOWN_DA_ASSETS {
        let Some(path) = asset_path(asset) else {
            continue;
        };
        let label = path.to_string_lossy().into_owned();
        tried.push(label);
        if let Some(name) = path.file_name() {
            tried_names.insert(name.to_string_lossy().into_owned());
        }
        if let Some((data, file)) = load_da_with_entry(&path, dacode) {
            return Ok(DaSelection {
                path: path.to_string_lossy().into_owned(),
                data,
                file,
                auto_picked: true,
            });
        }
    }
    // 3. Cualquier *.bin de la carpeta mtk-da/ (da/ o la raíz):
    // DA sueltos que se copien ahí, como el AllInOne de
    // Telegram. Solo se parsea; si el fichero está en la tabla
    // de assets, se verifica además tamaño + SHA-256 antes de
    // aceptarlo (solo el elegido, no los 67).
    for base in asset_dirs() {
        for sub in ["da", ""] {
            let dir = if sub.is_empty() {
                base.clone()
            } else {
                base.join(sub)
            };
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut extra: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| is_da_bin_file(path))
                .collect();
            extra.sort();
            for path in extra {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if tried_names.contains(&name) {
                    continue;
                }
                tried_names.insert(name.clone());
                tried.push(path.to_string_lossy().into_owned());
                if let Some((data, file)) = load_da_with_entry(&path, dacode) {
                    // En la tabla: verificar antes de aceptar.
                    // Un fichero en tabla pero cambiado/corrupto
                    // se salta y se sigue con el siguiente.
                    let rel = if sub.is_empty() {
                        name.clone()
                    } else {
                        format!("da/{name}")
                    };
                    if let Some((_, size, sha)) = asset_entry_for_rel(&rel) {
                        if verify_file(&path, size, sha).is_err() {
                            continue;
                        }
                    }
                    return Ok(DaSelection {
                        path: path.to_string_lossy().into_owned(),
                        data,
                        file,
                        auto_picked: true,
                    });
                }
            }
        }
    }
    Err(format!(
        "ningún DA cubre el chip 0x{brom_hw_code:04x} (dacode 0x{dacode:04x}). Probados: {}",
        if tried.is_empty() {
            "ninguno (sin DA en disco)".to_string()
        } else {
            tried.join(", ")
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mtk::da::parser::{DA_ENTRY_MAGIC, DA_FILE_MAGIC, DA_REGION_SIZE};

    /// Fichero DA mínimo con el formato real (copia del
    /// builder de parser.rs, para no acoplarlos): cabecera
    /// 0x6C + 1 entrada V4 con el dacode que se pida.
    fn synthetic_da_bytes(dacode: u16) -> Vec<u8> {
        let mut data = vec![0u8; 0x6c + 0xdc + 16];
        data[0..18].copy_from_slice(b"MTK_DOWNLOAD_AGENT");
        let file_id = b"MTK_AllInOne_DA_v3.3001";
        data[0x20..0x20 + file_id.len()].copy_from_slice(file_id);
        data[0x60..0x64].copy_from_slice(&4u32.to_le_bytes());
        data[0x64..0x68].copy_from_slice(&DA_FILE_MAGIC.to_le_bytes());
        data[0x68..0x6c].copy_from_slice(&1u32.to_le_bytes());
        let base = 0x6c;
        data[base..base + 2].copy_from_slice(&DA_ENTRY_MAGIC);
        data[base + 0x02..base + 0x04].copy_from_slice(&dacode.to_le_bytes());
        data[base + 0x10..base + 0x12].copy_from_slice(&1u16.to_le_bytes());
        data[base + 0x12..base + 0x14].copy_from_slice(&3u16.to_le_bytes());
        let blob_offset = (0x6c + 0xdc) as u32;
        for (i, load_address) in [0x50000000u32, 0x00200000, 0x40000000].iter().enumerate() {
            let rbase = base + 0x14 + i * DA_REGION_SIZE;
            data[rbase..rbase + 4].copy_from_slice(&blob_offset.to_le_bytes());
            data[rbase + 4..rbase + 8].copy_from_slice(&16u32.to_le_bytes());
            data[rbase + 8..rbase + 12].copy_from_slice(&load_address.to_le_bytes());
            data[rbase + 12..rbase + 16].copy_from_slice(&16u32.to_le_bytes());
            data[rbase + 16..rbase + 20].copy_from_slice(&0u32.to_le_bytes());
        }
        data
    }

    #[test]
    fn hint_with_entry_wins() {
        let dir = std::env::temp_dir().join("aleja-da-select-hint");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("test-da.bin");
        std::fs::write(&path, synthetic_da_bytes(0x6765)).unwrap();
        let selection = select_da_for_hw_code(0x0766, &path.to_string_lossy())
            .expect("el hint cubre MT6765");
        assert!(!selection.auto_picked);
        assert_eq!(selection.path, path.to_string_lossy());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unknown_chip_errors() {
        let error = select_da_for_hw_code(0xffff, "").expect_err("chip fuera de tabla");
        assert!(error.contains("0xffff"), "el error nombra el chip: {error}");
    }

    #[test]
    fn da_bin_extension_is_case_insensitive() {
        assert!(is_da_bin_file(Path::new("MTK_AllInOne_DA.bin")));
        assert!(is_da_bin_file(Path::new("DA_PL_M6768.BIN")));
        assert!(is_da_bin_file(Path::new("da/otro.Bin")));
        assert!(!is_da_bin_file(Path::new("nota.txt")));
        assert!(!is_da_bin_file(Path::new("sin-extension")));
    }

    #[test]
    fn hint_without_entry_falls_back_or_errors() {
        // Hint con otro chip: no se usa; si ningún DA del
        // paquete cubre MT6768 en este entorno, el error lo
        // dice. El test solo exige que el hint no se imponga.
        let dir = std::env::temp_dir().join("aleja-da-select-fallback");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("other-da.bin");
        std::fs::write(&path, synthetic_da_bytes(0x1208)).unwrap();
        let result = select_da_for_hw_code(0x0707, &path.to_string_lossy());
        match result {
            Ok(selection) => assert!(
                selection.auto_picked,
                "si se eligió algo, no fue el hint (ese era MT6789)"
            ),
            Err(error) => assert!(
                error.contains("0x0707"),
                "el error nombra el chip pedido: {error}"
            ),
        }
        let _ = std::fs::remove_file(&path);
    }

    /// Con ALEJA_TEST_DA_DIR: el oppo AllInOne como hint para
    /// MT6765 NO se impone (no trae MT6765) y la selección
    /// cae en la V5 del paquete.
    #[test]
    fn real_oppo_hint_falls_back_to_v5() {
        let Ok(dir) = std::env::var("ALEJA_TEST_DA_DIR") else {
            eprintln!("ALEJA_TEST_DA_DIR no puesto: salto el test de selección real");
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let oppo = dir.join("oppo_2_MTK_AllInOne_DA.bin");
        if !oppo.exists() {
            eprintln!("sin oppo AllInOne en {dir:?}: salto el test");
            return;
        }
        // La V5 del paquete tiene que resolver en este
        // entorno (desde target/debug/deps/ llega a
        // assets/mtk-da/); desde build/.../out/ no, y ahí
        // el test no puede verificar la caída: se salta.
        if asset_path(MtkAsset::DaV5).is_none() {
            eprintln!("la V5 no resuelve en este entorno: salto el test");
            return;
        }
        let selection = select_da_for_hw_code(0x0766, &oppo.to_string_lossy())
            .expect("MT6765 se cubre con algún DA del paquete");
        assert!(
            selection.auto_picked,
            "el hint oppo no cubre MT6765: la selección fue automática"
        );
        assert!(
            selection.path.ends_with("MTK_DA_V5.bin"),
            "la V5 es la primera que cubre MT6765: {}",
            selection.path
        );
    }
}
