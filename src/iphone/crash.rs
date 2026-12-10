// crash.rs — crash reports del iPhone por
// `idevicecrashreport`.
//
// Este módulo solo construye argumentos y lista los
// ficheros bajados: no toca USB ni lanza procesos (eso es
// cli.rs, mismo patrón que diagnostics.rs). La descarga
// está en cli.rs (download_crash_reports).
//
// Fuentes verificadas contra el código de libimobiledevice
// (rama 1.4.0, tools/idevicecrashreport.c), no contra el
// estudio web:
// - Uso: `idevicecrashreport [OPTIONS] DIRECTORIO`;
//   mueve los crash reports del equipo a un directorio
//   local. `-u UDID` elige el equipo; `-e` extrae el
//   informe crudo a un fichero `.crash` aparte (el
//   `description` del `.plist`); `-k` copia sin borrar
//   del equipo (sin `-k`, los MUEVE: los borra del
//   equipo); `-f NOMBRE` filtra por nombre (subcadena,
//   sensible a mayúsculas). `--remove-all` borra todos
//   los logs del equipo: el tool NO lo expone nunca.
// - Por defecto (sin `-k` ni `-e`) el CLI mueve los
//   `.plist` y los borra del equipo. ALEJA usa siempre
//   `-k -e` (copia + extrae el `.crash` legible): bajar
//   reportes no borra nada del equipo.
// - Por cada fichero imprime `Copy: <nombre>` (con
//   `-k`) o `Move: <nombre>` (sin ella), relativo a la
//   carpeta destino. Sin reportes sale con código 0 y
//   sin error. La carpeta destino tiene que existir: el
//   CLI falla si no existe (el tool la crea antes).
// - Los informes se copian recursivos (el equipo los
//   guarda en subcarpetas por tipo); los nombres con `:`
//   se guardan con `-` en Windows.

use std::path::{Path, PathBuf};

/// Opciones de la descarga de crash reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrashOptions {
    /// Copiar sin borrar del equipo (`-k`). Por defecto
    /// true: bajar reportes nunca borra nada del equipo.
    pub keep: bool,
    /// Extraer el informe crudo a un `.crash` aparte
    /// (`-e`). Por defecto true.
    pub extract: bool,
    /// Filtrar por nombre (`-f NOMBRE`, subcadena
    /// sensible a mayúsculas). None = todos.
    pub filter: Option<String>,
}

impl CrashOptions {
    /// Opciones seguras por defecto: copiar sin borrar y
    /// extraer el `.crash` legible.
    pub fn safe() -> Self {
        Self {
            keep: true,
            extract: true,
            filter: None,
        }
    }
}

/// Argumentos de `idevicecrashreport` con el UDID delante
/// (si lo hay): `-u UDID [-k] [-e] [-f NOMBRE]
/// <carpeta>`, misma convención que device_info en cli.rs.
pub fn crash_report_args(udid: Option<&str>, dir: &Path, options: &CrashOptions) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    if let Some(udid) = udid {
        if !udid.is_empty() {
            args.push("-u".to_string());
            args.push(udid.to_string());
        }
    }
    if options.keep {
        args.push("-k".to_string());
    }
    if options.extract {
        args.push("-e".to_string());
    }
    if let Some(filter) = &options.filter {
        if !filter.is_empty() {
            args.push("-f".to_string());
            args.push(filter.clone());
        }
    }
    args.push(dir.to_string_lossy().into_owned());
    args
}

/// Un crash report bajado a disco.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashReport {
    /// Nombre del fichero.
    pub name: String,
    /// Ruta completa.
    pub path: PathBuf,
    /// Tamaño en bytes.
    pub size_bytes: u64,
    /// True si es el `.crash` extraído (legible);
    /// false si es el `.plist` crudo del equipo.
    pub is_raw_crash: bool,
}

impl CrashReport {
    /// Línea para mostrar (nombre, tipo y tamaño).
    pub fn display_line(&self) -> String {
        let kind = if self.is_raw_crash { "crash" } else { "plist" };
        format!("{} ({kind}, {} bytes)", self.name, self.size_bytes)
    }
}

/// ¿Es un fichero de crash report (`.crash` extraído o
/// `.plist` crudo)? Otras extensiones no son reportes.
fn is_crash_file(name: &str) -> Option<bool> {
    if name.ends_with(".crash") {
        Some(true)
    } else if name.ends_with(".plist") {
        Some(false)
    } else {
        None
    }
}

/// Lista los crash reports bajados en una carpeta (y sus
/// subcarpetas: el CLI copia recursivo). Ordenados por
/// nombre. Carpeta ausente o ilegible = lista vacía.
pub fn list_crash_files(dir: &Path) -> Vec<CrashReport> {
    let mut reports: Vec<CrashReport> = Vec::new();
    list_crash_files_in(dir, &mut reports);
    reports.sort_by(|a, b| a.name.cmp(&b.name));
    reports
}

fn list_crash_files_in(dir: &Path, reports: &mut Vec<CrashReport>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            list_crash_files_in(&path, reports);
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(is_raw_crash) = is_crash_file(&name) else {
            continue;
        };
        let size_bytes = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
        reports.push(CrashReport {
            name,
            path,
            size_bytes,
            is_raw_crash,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aleja-tool-test-iphone-crash-{name}-{}",
            std::process::id()
        ))
    }

    fn write_file(dir: &Path, name: &str, content: &[u8]) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, content).unwrap();
    }

    #[test]
    fn crash_report_args_use_safe_defaults() {
        let options = CrashOptions::safe();
        assert!(options.keep);
        assert!(options.extract);
        assert_eq!(
            crash_report_args(
                Some("00008030-001A2B3C4D5E6F7"),
                Path::new("crash-reports"),
                &options
            ),
            vec![
                "-u".to_string(),
                "00008030-001A2B3C4D5E6F7".to_string(),
                "-k".to_string(),
                "-e".to_string(),
                "crash-reports".to_string(),
            ]
        );
        // Sin UDID y con filtro por nombre.
        let options = CrashOptions {
            keep: true,
            extract: true,
            filter: Some("SpringBoard".to_string()),
        };
        assert_eq!(
            crash_report_args(None, Path::new("crash-reports"), &options),
            vec![
                "-k".to_string(),
                "-e".to_string(),
                "-f".to_string(),
                "SpringBoard".to_string(),
                "crash-reports".to_string(),
            ]
        );
        // Filtro vacío no se pasa al CLI.
        let options = CrashOptions {
            filter: Some(String::new()),
            ..CrashOptions::safe()
        };
        assert!(!crash_report_args(None, Path::new("c"), &options)
            .iter()
            .any(|arg| arg == "-f"));
    }

    #[test]
    fn list_crash_files_finds_crash_and_plist_recursively() {
        let dir = test_dir("list");
        let _ = std::fs::remove_dir_all(&dir);
        write_file(&dir, "App-2026-12-10-103000.crash", b"crash");
        write_file(&dir, "App-2026-12-10-103000.plist", b"plist");
        write_file(&dir, "sub/Other-2026-12-09-090000.plist", b"p");
        write_file(&dir, "nota.txt", b"no es un reporte");
        let reports = list_crash_files(&dir);
        assert_eq!(reports.len(), 3);
        assert!(reports
            .iter()
            .any(|report| report.name == "App-2026-12-10-103000.crash" && report.is_raw_crash));
        assert!(reports
            .iter()
            .any(|report| report.name == "App-2026-12-10-103000.plist" && !report.is_raw_crash));
        assert!(reports
            .iter()
            .any(|report| report.name == "Other-2026-12-09-090000.plist"));
        // Ordenados por nombre.
        assert!(reports.windows(2).all(|pair| pair[0].name <= pair[1].name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_crash_files_empty_without_directory() {
        let dir = test_dir("ausente");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(list_crash_files(&dir).is_empty());
    }

    #[test]
    fn crash_report_display_line_shows_kind_and_size() {
        let report = CrashReport {
            name: "App-2026-12-10-103000.crash".to_string(),
            path: PathBuf::from("crash-reports/App-2026-12-10-103000.crash"),
            size_bytes: 1234,
            is_raw_crash: true,
        };
        assert_eq!(
            report.display_line(),
            "App-2026-12-10-103000.crash (crash, 1234 bytes)"
        );
    }
}
