// settings.rs — Ajustes persistentes de la GUI.
//
// Un JSON pequeño junto al .exe (aleja-settings.json), con
// el mismo patrón de ruta que el almacén del APK manager
// (apk_manager::store_path: current_exe -> directorio del
// trabajo como fallback). Hoy guarda el tema y el
// interruptor global de ADB; el formato admite más campos
// sin romper ficheros viejos (todo campo nuevo lleva
// #[serde(default)] o un default explícito).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::theme::Theme;

/// Nombre del fichero de ajustes, junto al .exe.
pub const SETTINGS_FILE_NAME: &str = "aleja-settings.json";

/// Ajustes de la GUI que sobreviven entre arranques.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Tema de la interfaz (por defecto, oscuro: el actual).
    #[serde(default)]
    pub theme: Theme,
    /// Interruptor global de ADB (por defecto, activado: el
    /// comportamiento actual). Con ADB apagado, ALEJA no
    /// lanza adb.exe en todo el programa (ver
    /// adb::cli::ADB_ENABLED). El default explícito es
    /// necesario: #[serde(default)] en un bool sería false y
    /// apagaría ADB en todos los ficheros viejos.
    #[serde(default = "default_adb_enabled")]
    pub adb_enabled: bool,
}

/// ADB activado: el comportamiento actual y el valor de los
/// ficheros de ajustes viejos, que no traen el campo.
fn default_adb_enabled() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            adb_enabled: true,
        }
    }
}

/// Ruta del fichero de ajustes: junto al .exe, con el
/// directorio de trabajo como fallback.
pub fn settings_path() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok());
    match base {
        Some(dir) => dir.join(SETTINGS_FILE_NAME),
        None => PathBuf::from(SETTINGS_FILE_NAME),
    }
}

impl AppSettings {
    /// Carga los ajustes. Si el fichero no existe, está
    /// corrupto o no se puede leer, devuelve los valores
    /// por defecto SIN aviso: un ajuste corrupto no debe
    /// molestar en cada arranque.
    pub fn load() -> AppSettings {
        Self::load_from(&settings_path())
    }

    /// Carga desde una ruta dada (la usan los tests).
    pub fn load_from(path: &std::path::Path) -> AppSettings {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Guarda los ajustes. Un fallo al escribir se ignora
    /// (la app sigue con el tema en memoria; el próximo
    /// arranque volverá al tema guardado anterior).
    pub fn save(&self) {
        let _ = self.save_to(&settings_path());
    }

    /// Guarda en una ruta dada (la usan los tests). Devuelve
    /// el error para que el llamador decida; `save` lo ignora.
    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self)
            .unwrap_or_else(|_| "{\"theme\":\"Dark\"}".to_string());
        std::fs::write(path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_path() -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("aleja-settings-test-{id}-{}", std::process::id()))
    }

    #[test]
    fn settings_round_trip() {
        let path = test_path();
        let settings = AppSettings {
            theme: Theme::Light,
            adb_enabled: false,
        };
        settings.save_to(&path).unwrap();
        assert_eq!(AppSettings::load_from(&path), settings);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_old_file_without_adb_enabled_defaults_to_enabled() {
        // Ficheros viejos (solo theme) deben seguir con ADB
        // activado: el comportamiento actual no cambia al
        // actualizar.
        let path = test_path();
        std::fs::write(&path, "{\"theme\":\"Light\"}").unwrap();
        assert_eq!(
            AppSettings::load_from(&path),
            AppSettings {
                theme: Theme::Light,
                adb_enabled: true,
            }
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_missing_or_corrupt_fall_back_to_dark() {
        let path = test_path();
        assert_eq!(AppSettings::load_from(&path), AppSettings::default());
        std::fs::write(&path, "esto no es json").unwrap();
        assert_eq!(AppSettings::load_from(&path), AppSettings::default());
        std::fs::write(&path, "{\"theme\":\"Sepia\"}").unwrap();
        assert_eq!(AppSettings::load_from(&path), AppSettings::default());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_default_is_dark() {
        assert_eq!(AppSettings::default().theme, Theme::Dark);
        assert!(AppSettings::default().adb_enabled);
    }
}
