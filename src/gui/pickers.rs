// pickers.rs — campo de ruta + botón "Browse…" con el
// diálogo nativo de ficheros (rfd).
//
// Antes todos los campos de ruta de los paneles eran texto
// plano que había que escribir a mano; este módulo es el
// único sitio que abre diálogos, para que el comportamiento
// sea el mismo en todos los paneles:
//   - "Browse…" abre el diálogo en la carpeta padre de la
//     ruta que ya hay en el campo (si existe); si el campo
//     está vacío, en `fallback_dir` (si se pasa y existe).
//   - Escribir a mano sigue funcionando igual; cancelar el
//     diálogo no cambia el campo.
//   - Los campos de salida usan el diálogo de guardar, con
//     el nombre del campo como sugerencia.
//   - El campo DA lleva además "Reset to default DA", que
//     devuelve el valor por defecto en disco
//     (mtk::da::assets::default_da_path).

use std::path::{Path, PathBuf};

use eframe::egui::{self, Ui};

/// Filtros del diálogo: (nombre que se muestra, extensiones
/// sin punto). Cada lista termina en "All files" como escape,
/// para poder elegir cualquier fichero aunque no case con el
/// filtro principal.
pub type FileFilters<'a> = &'a [(&'a str, &'a [&'a str])];

/// Ficheros binarios (.bin): DA, preloader, FDL, loader
/// Firehose, imágenes a programar y salidas de lectura.
pub const BIN_FILTERS: FileFilters<'static> = &[("Binary files", &["bin"]), ("All files", &["*"])];

/// Archivo de autenticación MTK (.auth): se envía con
/// SEND_AUTH antes de la DA cuando el BROM tiene DAA activo.
pub const AUTH_FILTERS: FileFilters<'static> = &[("Auth files", &["auth"]), ("All files", &["*"])];

/// ZIP de ROM Recovery (.zip) para el flash de Mi Assistant.
pub const ZIP_FILTERS: FileFilters<'static> =
    &[("Recovery ROM (ZIP)", &["zip"]), ("All files", &["*"])];

/// Ficheros de log (.log/.txt) para el destino de Pull File
/// de Mi Assistant (p. ej. /cache/recovery/log).
pub const LOG_FILTERS: FileFilters<'static> =
    &[("Log files", &["log", "txt"]), ("All files", &["*"])];

/// Informe de verificación del iPhone (.md).
pub const MD_FILTERS: FileFilters<'static> = &[("Markdown", &["md"]), ("All files", &["*"])];

/// Firmware Samsung (.lz4).
pub const LZ4_FILTERS: FileFilters<'static> = &[("LZ4 firmware", &["lz4"]), ("All files", &["*"])];

/// APK y XAPK para el gestor de APK (adb/apk_manager.rs).
pub const APK_FILTERS: FileFilters<'static> = &[
    ("APK / XAPK files", &["apk", "xapk"]),
    ("All files", &["*"]),
];

/// Imágenes a flashear por Fastboot (.img, .bin, .mbn, .elf).
pub const FASTBOOT_IMAGE_FILTERS: FileFilters<'static> = &[
    ("Image files", &["img", "bin", "mbn", "elf"]),
    ("All files", &["*"]),
];

/// Scripts de flasheo por Fastboot: .bat estilo Xiaomi y .xml
/// estilo Motorola (flashfile.xml / servicefile.xml).
pub const SCRIPT_FILTERS: FileFilters<'static> =
    &[("Fastboot scripts", &["bat", "xml"]), ("All files", &["*"])];

/// Firmware Samsung en .tar/.tar.md5 (o imagen suelta
/// .img/.img.lz4): el .tar.md5 se reconoce por la extensión
/// "md5" (el nombre entero es "AP.tar.md5").
pub const TAR_FILTERS: FileFilters<'static> = &[
    ("Samsung firmware", &["tar", "md5", "img", "lz4"]),
    ("All files", &["*"]),
];

/// Scatter de SP Flash Tool (.txt), generado desde el PIT
/// del CSC (samsung/scatter.rs).
pub const SCATTER_FILTERS: FileFilters<'static> =
    &[("Scatter files", &["txt"]), ("All files", &["*"])];

/// Firmware Apple (.ipsw) para el restore de iPhone
/// (iphone/restore.rs): solo IPSW firmado por Apple para el
/// modelo exacto.
pub const IPSW_FILTERS: FileFilters<'static> =
    &[("iPhone firmware", &["ipsw"]), ("All files", &["*"])];

/// Captura de pantalla de iPhone (.png): `idevicescreenshot`
/// guarda PNG en iOS 9+ (ver iphone/diagnostics.rs).
pub const PNG_FILTERS: FileFilters<'static> = &[("PNG image", &["png"]), ("All files", &["*"])];

/// Paquete de app iOS (.ipa) para instalar/actualizar por
/// `ideviceinstaller` (ver iphone/apps.rs): solo .ipa
/// firmado para el equipo.
pub const IPA_FILTERS: FileFilters<'static> =
    &[("iOS app package", &["ipa"]), ("All files", &["*"])];

/// Carpeta inicial del diálogo: el padre de la ruta que ya
/// hay en el campo, si existe (o la propia ruta si es una
/// carpeta); si el campo está vacío o su carpeta no existe,
/// `fallback_dir` si existe. None si no hay ninguna.
fn start_dir(current: &str, fallback_dir: Option<&Path>) -> Option<PathBuf> {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        let path = Path::new(trimmed);
        let dir = if path.is_dir() {
            Some(path.to_path_buf())
        } else {
            path.parent().map(Path::to_path_buf)
        };
        if let Some(dir) = dir.filter(|dir| dir.is_dir()) {
            return Some(dir);
        }
    }
    fallback_dir
        .filter(|dir| dir.is_dir())
        .map(Path::to_path_buf)
}

/// Abre el diálogo (abrir o guardar) con los filtros, la
/// carpeta inicial y el nombre de fichero sugerido; None si
/// se cancela. El diálogo es modal y bloquea la UI mientras
/// está abierto, como cualquier diálogo nativo.
fn pick(
    filters: FileFilters<'_>,
    start: Option<PathBuf>,
    file_name: Option<&str>,
    save: bool,
) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    for &(name, extensions) in filters {
        dialog = dialog.add_filter(name, extensions);
    }
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    if let Some(name) = file_name {
        dialog = dialog.set_file_name(name);
    }
    if save {
        dialog.save_file()
    } else {
        dialog.pick_file()
    }
}

/// Fila campo de ruta + "Browse…" (+ botón de reset si
/// `reset` trae (etiqueta, valor por defecto)). El campo se
/// queda con el ancho que dejan los botones: sin ancho
/// explícito el TextEdit se comería toda la fila y los
/// botones no se verían.
fn file_field_row(
    ui: &mut Ui,
    value: &mut String,
    filters: FileFilters<'_>,
    fallback_dir: Option<PathBuf>,
    save: bool,
    reset: Option<(&str, fn() -> String)>,
) {
    ui.horizontal(|ui| {
        // Anchos aproximados de los botones (fuente por
        // defecto de egui + relleno): "Browse…" ~100 px,
        // el botón de reset ~180 px.
        let mut reserved = 100.0;
        if reset.is_some() {
            reserved += 180.0;
        }
        let field_width = (ui.available_width() - reserved).max(80.0);
        ui.add(egui::TextEdit::singleline(value).desired_width(field_width));
        if ui.button("Browse…").clicked() {
            let start = start_dir(value, fallback_dir.as_deref());
            let file_name = Path::new(value.trim())
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string);
            if let Some(picked) = pick(filters, start, file_name.as_deref(), save) {
                *value = picked.to_string_lossy().into_owned();
            }
        }
        if let Some((label, default)) = reset {
            if ui.button(label).clicked() {
                *value = default();
            }
        }
    });
}

/// Abre el diálogo (abrir) con los filtros y la carpeta inicial;
/// None si se cancela. Lo usa "Autocompletar" del panel de
/// firmware (el fichero elegido dice de qué carpeta rellenar).
pub fn pick_file(filters: FileFilters<'_>, fallback_dir: Option<PathBuf>) -> Option<PathBuf> {
    let start = fallback_dir.filter(|dir| dir.is_dir());
    pick(filters, start, None, false)
}

/// Abre el diálogo de selección de carpeta (el mismo
/// diálogo nativo rfd que pick_file); None si se cancela.
/// La carpeta inicial es `fallback_dir` si existe.
pub fn pick_folder(fallback_dir: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(dir) = fallback_dir.filter(|dir| dir.is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder()
}

/// Abre el diálogo de guardar con los filtros, la carpeta
/// inicial y el nombre sugerido; None si se cancela.
pub fn pick_save_file(
    filters: FileFilters<'_>,
    fallback_dir: Option<PathBuf>,
    file_name: Option<&str>,
) -> Option<PathBuf> {
    let start = fallback_dir.filter(|dir| dir.is_dir());
    pick(filters, start, file_name, true)
}

/// Campo de ruta para abrir un fichero + "Browse…".
pub fn open_file_field(
    ui: &mut Ui,
    value: &mut String,
    filters: FileFilters<'_>,
    fallback_dir: Option<PathBuf>,
) {
    file_field_row(ui, value, filters, fallback_dir, false, None);
}

/// Campo de ruta para guardar un fichero + "Browse…"
/// (diálogo de guardar, con el nombre del campo como
/// sugerencia).
pub fn save_file_field(
    ui: &mut Ui,
    value: &mut String,
    filters: FileFilters<'_>,
    fallback_dir: Option<PathBuf>,
) {
    file_field_row(ui, value, filters, fallback_dir, true, None);
}

/// Campo de ruta para elegir una carpeta + "Browse…"
/// (diálogo nativo de carpetas; cancelar no cambia el
/// campo). La carpeta inicial es la del campo si existe.
pub fn open_folder_field(ui: &mut Ui, value: &mut String) {
    ui.horizontal(|ui| {
        let field_width = (ui.available_width() - 100.0).max(80.0);
        ui.add(egui::TextEdit::singleline(value).desired_width(field_width));
        if ui.button("Browse…").clicked() {
            let start = start_dir(value, None);
            if let Some(picked) = pick_folder(start.as_deref()) {
                *value = picked.to_string_lossy().into_owned();
            }
        }
    });
}

/// Fila completa del campo DA: texto + "Browse…" + "Reset to
/// default DA". La carpeta inicial es la carpeta mtk-da junto
/// al .exe (o la del repo) cuando el campo está vacío.
pub fn da_file_field(ui: &mut Ui, da_path: &mut String) {
    let fallback = crate::mtk::da::assets::asset_dirs().into_iter().next();
    file_field_row(
        ui,
        da_path,
        BIN_FILTERS,
        fallback,
        false,
        Some((
            "Reset to default DA",
            crate::mtk::da::assets::default_da_path,
        )),
    );
}

/// Fila completa del campo de la extensión XFlash (da_x.bin):
/// texto + "Browse…" + "Reset to default" (resuelve el valor
/// por defecto en disco, mtk-da/ junto al .exe o assets/ del
/// repo; nunca embebido). La carpeta inicial es la carpeta
/// mtk-da cuando el campo está vacío.
pub fn da_x_file_field(ui: &mut Ui, da_x_path: &mut String) {
    let fallback = crate::mtk::da::assets::asset_dirs().into_iter().next();
    file_field_row(
        ui,
        da_x_path,
        BIN_FILTERS,
        fallback,
        false,
        Some((
            "Reset to default",
            crate::mtk::da::assets::default_da_x_path,
        )),
    );
}

/// Fila completa del campo de la extensión XML (da_xml.bin):
/// texto + "Browse…" + "Reset to default" (resuelve el valor
/// por defecto en disco, mtk-da/ junto al .exe o assets/ del
/// repo; nunca embebido). La carpeta inicial es la carpeta
/// mtk-da cuando el campo está vacío.
pub fn da_xml_file_field(ui: &mut Ui, da_xml_path: &mut String) {
    let fallback = crate::mtk::da::assets::asset_dirs().into_iter().next();
    file_field_row(
        ui,
        da_xml_path,
        BIN_FILTERS,
        fallback,
        false,
        Some((
            "Reset to default",
            crate::mtk::da::assets::default_da_xml_path,
        )),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aleja-tool-test-pickers-{name}-{}",
            std::process::id()
        ))
    }

    #[test]
    fn start_dir_uses_parent_of_current_path() {
        let dir = test_dir("parent");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("da.bin");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(start_dir(file.to_str().unwrap(), None), Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_dir_uses_current_dir_itself() {
        let dir = test_dir("itself");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(start_dir(dir.to_str().unwrap(), None), Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_dir_falls_back_when_field_empty() {
        let dir = test_dir("fallback");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(start_dir("", Some(dir.as_path())), Some(dir.clone()));
        assert_eq!(start_dir("   ", Some(dir.as_path())), Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_dir_falls_back_when_parent_missing() {
        let dir = test_dir("missing");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("no-such-dir").join("da.bin");
        assert_eq!(
            start_dir(missing.to_str().unwrap(), Some(dir.as_path())),
            Some(dir.clone())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_dir_none_when_nothing_exists() {
        assert_eq!(start_dir("", None), None);
        assert_eq!(
            start_dir("/no/such/dir/da.bin", Some(Path::new("/no/such/dir"))),
            None
        );
    }
}
