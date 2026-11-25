// scatter.rs — Generador de scatter de SP Flash Tool desde el PIT de Samsung.
//
// El scatter es el mapa de particiones que usa SP Flash Tool (MTK); el
// CSC de Samsung trae el mismo mapa como PIT (tabla de Odin). Cada
// entrada del PIT da nombre, bloque inicial y nº de bloques; el
// scatter los convierte a direcciones y tamaños en bytes.
//
// OJO: en el PIT el campo `block_size` es el BLOQUE INICIAL, no el
// tamaño del bloque (ver odin.rs). El tamaño de cada partición es
// `block_count × tamaño de sector` (512 B en eMMC, 4096 B en UFS).
// El preloader NO es una partición del PIT (vive en BOOT1): se añade
// aparte si se conoce el tamaño del preloader.img del BL.
//
// Módulo puro (sin UI ni USB): la GUI y la consola llaman a las
// mismas funciones. Solo lee ficheros del disco.

use std::path::{Path, PathBuf};

use crate::samsung::firmware_tar::{inspect_firmware_file, read_firmware_entry_bytes};
use crate::samsung::odin::{
    parse_pit, PitEntry, PIT_DEVICE_TYPE_MMC, PIT_DEVICE_TYPE_UFS, PIT_MMC_BLOCK_SIZE_BYTES,
    PIT_UFS_BLOCK_SIZE_BYTES,
};
use crate::samsung::FirmwareSlot;

/// Plataforma por defecto (la del A125U1/A125F y el resto de
/// MT6765 de Samsung).
pub const DEFAULT_PLATFORM: &str = "MT6765";

/// Versión del formato scatter que se genera.
const SCATTER_CONFIG_VERSION: &str = "V1.1.2";

/// Tamaño de bloque del scatter (erase block de SP Flash Tool).
const SCATTER_BLOCK_SIZE: u64 = 0x20000;

/// Opciones para generar el scatter.
pub struct ScatterOptions<'a> {
    /// Plataforma MTK (p. ej. "MT6765").
    pub platform: &'a str,
    /// Proyecto del scatter (p. ej. el codename del equipo). Si no
    /// se conoce, se usa la plataforma: SP Flash Tool lo exige.
    pub project: &'a str,
    /// Tamaño del preloader.img en bytes; None = scatter sin
    /// entrada preloader (el PIT no lo trae).
    pub preloader_size: Option<u64>,
}

/// Resultado de generar un scatter. La lista de entradas
/// saltadas va en el comentario de cabecera del propio texto.
pub struct ScatterDoc {
    /// Texto completo del scatter.
    pub text: String,
    /// Nº de particiones escritas (sin contar el preloader).
    pub partitions: usize,
    /// True si se escribió la entrada preloader.
    pub preloader_included: bool,
    /// True si se pasó un tar BL y NO traía preloader.img: el
    /// usuario lo esperaba y conviene avisar (no es un error).
    pub bl_had_no_preloader: bool,
}

/// ¿Es el preloader? Compara por el nombre base del fichero,
/// sin distinguir mayúsculas: cubre `preloader.img` en la
/// raíz del tar y en subcarpetas (`images/preloader.img`).
fn is_preloader_entry_name(name: &str) -> bool {
    Path::new(name)
        .file_name()
        .map(|base| base.eq_ignore_ascii_case("preloader.img"))
        .unwrap_or(false)
}

/// Tamaño de sector en bytes según el device_type del PIT;
/// None si el tipo no se conoce (ni MMC ni UFS).
fn sector_size_bytes(device_type: u32) -> Option<u64> {
    match device_type {
        PIT_DEVICE_TYPE_MMC => Some(PIT_MMC_BLOCK_SIZE_BYTES),
        PIT_DEVICE_TYPE_UFS => Some(PIT_UFS_BLOCK_SIZE_BYTES),
        _ => None,
    }
}

/// ¿El PIT es UFS? Decide el primer tipo conocido; sin ninguno
/// conocido se asume EMMC.
fn pit_is_ufs(entries: &[PitEntry]) -> bool {
    entries
        .iter()
        .find_map(|entry| match entry.device_type {
            PIT_DEVICE_TYPE_MMC => Some(false),
            PIT_DEVICE_TYPE_UFS => Some(true),
            _ => None,
        })
        .unwrap_or(false)
}

/// Nombre de fichero del scatter para una plataforma. La
/// plataforma ya suele traer el "MT" ("MT6765"); si no lo
/// trae ("6765"), se añade.
pub fn scatter_file_name(platform: &str) -> String {
    let platform = platform.trim();
    if platform.to_ascii_uppercase().starts_with("MT") {
        format!("{platform}_Android_scatter.txt")
    } else {
        format!("MT{platform}_Android_scatter.txt")
    }
}

/// Una entrada de partición del scatter en formato V1.1.2.
#[allow(clippy::too_many_arguments)]
fn render_partition(
    index: usize,
    name: &str,
    file_name: &str,
    kind: &str,
    start: u64,
    size: u64,
    region: &str,
    storage: &str,
    operation: &str,
) -> String {
    format!(
        "- partition_index: SYS{index}\n  partition_name: {name}\n  file_name: {file_name}\n  is_download: true\n  type: {kind}\n  linear_start_addr: 0x{start:x}\n  physical_start_addr: 0x{start:x}\n  partition_size: 0x{size:x}\n  region: {region}\n  storage: {storage}\n  boundary_check: true\n  is_reserved: false\n  operation_type: {operation}\n  is_upgradable: true\n  empty_boot_needed: false\n"
    )
}

/// Genera el scatter desde las entradas del PIT, en orden.
/// El preloader, si se pasa su tamaño, va primero (SYS0) y
/// las demás se desplazan. Las entradas sin tamaño o con tipo
/// desconocido se saltan y se listan en la cabecera.
pub fn generate_scatter(entries: &[PitEntry], options: &ScatterOptions) -> ScatterDoc {
    let ufs = pit_is_ufs(entries);
    let general_storage = if ufs { "UFS" } else { "EMMC" };
    let entry_storage = if ufs {
        "HW_STORAGE_UFS"
    } else {
        "HW_STORAGE_EMMC"
    };
    let mut skipped: Vec<String> = Vec::new();
    let mut partitions: Vec<String> = Vec::new();
    // El índice SYS lo marca la posición en el scatter, no la
    // del PIT: el preloader ocupa SYS0 si está.
    let mut index = 0usize;
    if let Some(size) = options.preloader_size {
        partitions.push(render_partition(
            index,
            "preloader",
            "preloader.img",
            "SV5_BL_BIN",
            0,
            size,
            "EMMC_BOOT_1",
            entry_storage,
            "PROTECTED",
        ));
        index += 1;
    }
    let mut written = 0usize;
    for entry in entries {
        let Some(sector) = sector_size_bytes(entry.device_type) else {
            skipped.push(format!(
                "{} (device_type {} desconocido)",
                entry.name, entry.device_type
            ));
            continue;
        };
        if entry.block_count == 0 {
            skipped.push(format!("{} (block_count 0, sin tamaño)", entry.name));
            continue;
        }
        let name = entry.name.to_lowercase();
        let file_name = if entry.flash_filename.trim().is_empty() {
            format!("{name}.img")
        } else {
            entry.flash_filename.clone()
        };
        // block_size del PIT es el bloque INICIAL (ver odin.rs):
        // la dirección es bloque × sector, no tamaño × sector.
        let start = (entry.block_size as u64).saturating_mul(sector);
        let size = (entry.block_count as u64).saturating_mul(sector);
        partitions.push(render_partition(
            index,
            &name,
            &file_name,
            "NORMAL_ROM",
            start,
            size,
            "EMMC_USER",
            entry_storage,
            "UPDATE",
        ));
        index += 1;
        written += 1;
    }
    let mut text = String::new();
    text.push_str("# Scatter generado por ALEJA Tool desde el PIT de Samsung (CSC).\n");
    text.push_str(&format!("# Plataforma: {}.\n", options.platform));
    if options.project == options.platform {
        text.push_str(
            "# Proyecto: igual que la plataforma (el PIT no trae codename de proyecto).\n",
        );
    } else {
        text.push_str(&format!("# Proyecto: {}.\n", options.project));
    }
    match options.preloader_size {
        Some(size) => text.push_str(&format!(
            "# Preloader: incluido (preloader.img, {size} bytes).\n"
        )),
        None => text.push_str(
            "# Preloader: no incluido (no está en el PIT; añade preloader.img del BL si lo tienes).\n",
        ),
    }
    if ufs && options.preloader_size.is_some() {
        // Sin ejemplo real de scatter UFS que lo confirme, la
        // región se deja en EMMC_BOOT_1 y se avisa: en UFS
        // SP Flash Tool puede pedir otra región (UFS_LU1/LU2).
        text.push_str(
            "# UFS: el preloader sale con region EMMC_BOOT_1 (valor eMMC); si SP Flash Tool lo rechaza, revisa la región del preloader para UFS.\n",
        );
    }
    text.push_str(
        "# Verifica las direcciones contra la GPT leída por DA (MTK Read partitions):\n",
    );
    text.push_str(
        "# el PIT es el mapa de Odin y puede no coincidir con la GPT del chip.\n",
    );
    if skipped.is_empty() {
        text.push_str("# Particiones saltadas: ninguna.\n");
    } else {
        text.push_str(&format!(
            "# Particiones saltadas (sin tamaño o tipo desconocido): {}.\n",
            skipped.join(", ")
        ));
    }
    text.push_str(
        "############################################################################################################\n#\n#  General Setting\n# \n############################################################################################################\n",
    );
    text.push_str("- general: MTK_PLATFORM_CFG\n  info:\n");
    text.push_str(&format!(
        "    - config_version: {SCATTER_CONFIG_VERSION}\n      platform: {}\n      project: {}\n      storage: {general_storage}\n      boot_channel: MSDC_0\n      block_size: 0x{SCATTER_BLOCK_SIZE:x}\n",
        options.platform, options.project
    ));
    text.push_str(
        "############################################################################################################\n#\n#  Layout Setting\n#\n############################################################################################################\n",
    );
    for partition in partitions {
        text.push_str(&partition);
    }
    ScatterDoc {
        text,
        partitions: written,
        preloader_included: options.preloader_size.is_some(),
        // generate_scatter no sabe si se pasó un BL: solo
        // scatter_from_tars rellena este campo.
        bl_had_no_preloader: false,
    }
}

/// Genera el scatter desde los tars del CSC y el BL (host-only,
/// sin equipo): lee el .pit del CSC, busca preloader.img en el
/// BL si se pasa, y genera el texto. `project` es el proyecto
/// del scatter; si no se conoce, pasa la plataforma.
pub fn scatter_from_tars(
    csc_tar: &Path,
    bl_tar: Option<&Path>,
    platform: &str,
    project: &str,
) -> Result<ScatterDoc, String> {
    let csc_name = csc_tar
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !csc_name.ends_with(".tar") && !csc_name.ends_with(".tar.md5") {
        return Err(format!(
            "el CSC debe ser un .tar/.tar.md5, no {}",
            csc_tar.display()
        ));
    }
    let planned = inspect_firmware_file(FirmwareSlot::Csc, csc_tar)?;
    let Some(pit_entry) = planned.iter().find(|entry| entry.is_pit) else {
        return Err(format!(
            "el tar CSC no trae ningún .pit: {}",
            csc_tar.display()
        ));
    };
    let pit_bytes = read_firmware_entry_bytes(csc_tar, &pit_entry.entry_name)?;
    let pit = parse_pit(&pit_bytes).map_err(|error| {
        format!(
            "el .pit {} del CSC no es válido: {error}",
            pit_entry.entry_name
        )
    })?;
    let mut preloader_size = None;
    let mut bl_had_no_preloader = false;
    if let Some(bl_tar) = bl_tar {
        let bl_planned = inspect_firmware_file(FirmwareSlot::Bl, bl_tar)?;
        if let Some(preloader) = bl_planned
            .iter()
            .find(|entry| is_preloader_entry_name(&entry.entry_name))
        {
            preloader_size = Some(preloader.size_bytes);
        } else {
            // Se pasó un BL pero no trae el preloader: avisar
            // en la salida, no fallar (el preloader es opcional).
            bl_had_no_preloader = true;
        }
    }
    let mut doc = generate_scatter(
        &pit.entries,
        &ScatterOptions {
            platform,
            project,
            preloader_size,
        },
    );
    doc.bl_had_no_preloader = bl_had_no_preloader;
    Ok(doc)
}

/// Carpeta por defecto para guardar el scatter: la del CSC.
pub fn default_scatter_dir(csc_tar: &Path) -> Option<PathBuf> {
    csc_tar
        .parent()
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samsung::odin::PIT_DEVICE_TYPE_MMC;

    /// Entrada PIT de prueba: solo importan nombre, tipo,
    /// bloque inicial, nº de bloques y flash_filename.
    fn test_entry(
        name: &str,
        device_type: u32,
        block_size: u32,
        block_count: u32,
        flash_filename: &str,
    ) -> PitEntry {
        PitEntry {
            binary_type: 0,
            device_type,
            partition_id: 1,
            attributes: 0,
            update_attributes: 0,
            block_size,
            block_count,
            name: name.to_string(),
            flash_filename: flash_filename.to_string(),
            fota_filename: String::new(),
        }
    }

    fn test_options() -> ScatterOptions<'static> {
        ScatterOptions {
            platform: "MT6765",
            project: "MT6765",
            preloader_size: None,
        }
    }

    #[test]
    fn super_entry_uses_start_block_times_sector() {
        // Valores del test de odin.rs (super del A137F):
        // bloque inicial 1.343.488, 12.533.760 bloques de 512 B.
        let entries = vec![test_entry(
            "SUPER",
            PIT_DEVICE_TYPE_MMC,
            1_343_488,
            12_533_760,
            "super.img",
        )];
        let doc = generate_scatter(&entries, &test_options());
        assert_eq!(doc.partitions, 1);
        assert!(!doc.preloader_included);
        assert!(doc.text.contains("Particiones saltadas: ninguna."));
        assert!(doc.text.contains("partition_index: SYS0"));
        assert!(doc.text.contains("partition_name: super"));
        assert!(doc.text.contains("file_name: super.img"));
        assert!(doc.text.contains("linear_start_addr: 0x29000000"));
        assert!(doc.text.contains("physical_start_addr: 0x29000000"));
        assert!(doc.text.contains("partition_size: 0x17e800000"));
        assert!(doc.text.contains("region: EMMC_USER"));
        assert!(doc.text.contains("storage: HW_STORAGE_EMMC"));
        assert!(doc.text.contains("operation_type: UPDATE"));
    }

    #[test]
    fn general_section_has_platform_project_and_storage() {
        let entries = vec![test_entry("BOOT", PIT_DEVICE_TYPE_MMC, 0, 128, "boot.img")];
        let doc = generate_scatter(&entries, &test_options());
        assert!(doc.text.contains("config_version: V1.1.2"));
        assert!(doc.text.contains("platform: MT6765"));
        assert!(doc.text.contains("project: MT6765"));
        assert!(doc.text.contains("storage: EMMC"));
        assert!(doc.text.contains("boot_channel: MSDC_0"));
        assert!(doc.text.contains("block_size: 0x20000"));
    }

    #[test]
    fn preloader_goes_first_and_shifts_the_rest() {
        let entries = vec![test_entry("BOOT", PIT_DEVICE_TYPE_MMC, 0, 128, "boot.img")];
        let options = ScatterOptions {
            platform: "MT6765",
            project: "MT6765",
            preloader_size: Some(0x400000),
        };
        let doc = generate_scatter(&entries, &options);
        assert!(doc.preloader_included);
        assert_eq!(doc.partitions, 1);
        assert!(doc.text.contains("partition_index: SYS0"));
        assert!(doc.text.contains("partition_name: preloader"));
        assert!(doc.text.contains("file_name: preloader.img"));
        assert!(doc.text.contains("type: SV5_BL_BIN"));
        assert!(doc.text.contains("linear_start_addr: 0x0"));
        assert!(doc.text.contains("partition_size: 0x400000"));
        assert!(doc.text.contains("region: EMMC_BOOT_1"));
        assert!(doc.text.contains("operation_type: PROTECTED"));
        // BOOT se desplaza a SYS1.
        assert!(doc.text.contains("partition_index: SYS1"));
        assert!(doc.text.contains("partition_name: boot"));
    }

    #[test]
    fn zero_block_count_entry_is_skipped_and_listed() {
        let entries = vec![
            test_entry("BOOT", PIT_DEVICE_TYPE_MMC, 0, 128, "boot.img"),
            test_entry("FOTA", PIT_DEVICE_TYPE_MMC, 0, 0, "fota.img"),
        ];
        let doc = generate_scatter(&entries, &test_options());
        assert_eq!(doc.partitions, 1);
        assert!(!doc.text.contains("partition_name: fota"));
        assert!(doc.text.contains("FOTA (block_count 0, sin tamaño)"));
    }

    #[test]
    fn unknown_device_type_is_skipped() {
        let entries = vec![
            test_entry("BOOT", PIT_DEVICE_TYPE_MMC, 0, 128, "boot.img"),
            test_entry("RARE", 99, 0, 128, "rare.img"),
        ];
        let doc = generate_scatter(&entries, &test_options());
        assert_eq!(doc.partitions, 1);
        assert!(!doc.text.contains("partition_name: rare"));
        assert!(doc.text.contains("RARE (device_type 99 desconocido)"));
    }

    #[test]
    fn ufs_sector_is_4096_bytes() {
        let entries = vec![test_entry("BOOT", PIT_DEVICE_TYPE_UFS, 100, 10, "boot.img")];
        let doc = generate_scatter(&entries, &test_options());
        assert!(doc.text.contains("linear_start_addr: 0x64000"));
        assert!(doc.text.contains("partition_size: 0xa000"));
        assert!(doc.text.contains("storage: UFS"));
        assert!(doc.text.contains("storage: HW_STORAGE_UFS"));
    }

    #[test]
    fn name_is_lowercased_and_file_name_falls_back_to_img() {
        let entries = vec![
            test_entry("BOOT", PIT_DEVICE_TYPE_MMC, 0, 128, "boot.img"),
            test_entry("MODEM", PIT_DEVICE_TYPE_MMC, 128, 64, ""),
        ];
        let doc = generate_scatter(&entries, &test_options());
        assert!(doc.text.contains("partition_name: boot"));
        assert!(doc.text.contains("file_name: boot.img"));
        assert!(doc.text.contains("partition_name: modem"));
        assert!(doc.text.contains("file_name: modem.img"));
    }

    #[test]
    fn scatter_file_name_adds_mt_only_when_missing() {
        assert_eq!(scatter_file_name("MT6765"), "MT6765_Android_scatter.txt");
        assert_eq!(scatter_file_name("6765"), "MT6765_Android_scatter.txt");
        assert_eq!(scatter_file_name("MT6789"), "MT6789_Android_scatter.txt");
    }

    #[test]
    fn preloader_entry_name_matches_basename() {
        assert!(is_preloader_entry_name("preloader.img"));
        assert!(is_preloader_entry_name("images/preloader.img"));
        assert!(is_preloader_entry_name("PRELOADER.IMG"));
        assert!(!is_preloader_entry_name("preloader.bin"));
        assert!(!is_preloader_entry_name("boot.img"));
        assert!(!is_preloader_entry_name("preloader.img.bak"));
    }

    #[test]
    fn header_notes_project_equals_platform() {
        // test_options usa project == platform ("MT6765").
        let entries = vec![test_entry("BOOT", PIT_DEVICE_TYPE_MMC, 0, 128, "boot.img")];
        let doc = generate_scatter(&entries, &test_options());
        assert!(doc
            .text
            .contains("Proyecto: igual que la plataforma (el PIT no trae codename de proyecto)."));
    }

    #[test]
    fn ufs_preloader_header_warns_about_region() {
        let entries = vec![test_entry("BOOT", PIT_DEVICE_TYPE_UFS, 100, 10, "boot.img")];
        let options = ScatterOptions {
            platform: "MT6789",
            project: "MT6789",
            preloader_size: Some(0x400000),
        };
        let doc = generate_scatter(&entries, &options);
        assert!(doc
            .text
            .contains("UFS: el preloader sale con region EMMC_BOOT_1"));
        // En eMMC no hay aviso: la región es la de siempre.
        let entries = vec![test_entry("BOOT", PIT_DEVICE_TYPE_MMC, 0, 128, "boot.img")];
        let doc = generate_scatter(&entries, &options);
        assert!(!doc.text.contains("UFS: el preloader sale"));
    }
}
