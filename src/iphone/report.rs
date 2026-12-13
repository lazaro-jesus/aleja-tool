// report.rs — informe de verificación del iPhone
// (lote 6, estilo 3uTools).
//
// Reúne en un solo documento lo que ALEJA ya sabe
// comprobar del equipo: modelo, iOS, batería, almacenamiento,
// apps instaladas, copias de seguridad locales y estado del
// motor. No inventa datos: cada comprobación que no se puede
// leer queda como aviso con su motivo, y el resumen dice
// «todo correcto» solo si no hay ningún aviso.
//
// Este módulo solo AGREGA datos ya leídos y los renderiza:
// no toca USB ni lanza procesos (eso es cli.rs,
// generate_report, que llama a device_info, battery_info,
// storage_info, list_apps y list_local_backups y construye
// el informe con lo que cada una devolvió o con su error).

use std::path::PathBuf;

use super::apps::InstalledApp;
use super::backup::LocalBackup;
use super::cli::AppleMobileDeviceStatus;
use super::diagnostics::{format_bytes, BatteryInfo, StorageInfo};
use super::info::IphoneInfo;

/// Salud de batería por debajo de la cual el informe avisa
/// (3uTools marca la batería como degradada en ese rango).
pub const BATTERY_HEALTH_WARN_PERCENT: f32 = 80.0;

/// Espacio libre para datos por debajo del cual el informe
/// avisa (porcentaje de la capacidad total para datos).
pub const STORAGE_FREE_WARN_PERCENT: f64 = 10.0;

/// Estado del motor libimobiledevice y del requisito de
/// Apple, tal como lo ve el informe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineCheck {
    /// Herramientas base que FALTAN (vacío = base completa).
    pub missing_core_tools: Vec<String>,
    /// Ficheros del motor extendido (restore/DFU) que FALTAN.
    pub missing_extended_files: Vec<String>,
    /// True si la gestión de apps está disponible
    /// (ideviceinstaller + libzip.dll).
    pub apps_ready: bool,
    /// Estado del requisito previo de Apple.
    pub apple_mobile_device: AppleMobileDeviceStatus,
}

impl EngineCheck {
    /// True si el restore y el DFU por irecovery están
    /// disponibles (base completa y extendido completo).
    pub fn extended_ready(&self) -> bool {
        self.missing_core_tools.is_empty() && self.missing_extended_files.is_empty()
    }

    /// Avisos del motor (vacío = motor completo y AMDS bien).
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings: Vec<String> = Vec::new();
        if !self.missing_core_tools.is_empty() {
            warnings.push(format!(
                "faltan herramientas del motor base: {}",
                self.missing_core_tools.join(", ")
            ));
        }
        if !self.missing_extended_files.is_empty() {
            warnings.push(format!(
                "el restore y el DFU por irecovery no están disponibles (faltan: {})",
                self.missing_extended_files.join(", ")
            ));
        }
        if self.missing_core_tools.is_empty() && !self.apps_ready {
            warnings.push(
                "la gestión de apps no está disponible (falta ideviceinstaller o libzip.dll)"
                    .to_string(),
            );
        }
        match self.apple_mobile_device {
            AppleMobileDeviceStatus::Available => {}
            AppleMobileDeviceStatus::MissingDriver => {
                warnings.push(
                    "falta Apple Mobile Device Support (driver de Apple, no empaquetable)"
                        .to_string(),
                );
            }
            AppleMobileDeviceStatus::ServiceNotRunning => {
                warnings.push(
                    "el servicio «Apple Mobile Device Service» no está en marcha".to_string(),
                );
            }
        }
        warnings
    }

    /// Líneas para mostrar (una por comprobación).
    pub fn display_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if self.missing_core_tools.is_empty() {
            lines.push("Motor base (libimobiledevice): completo.".to_string());
        } else {
            lines.push(format!(
                "Motor base (libimobiledevice): faltan {}.",
                self.missing_core_tools.join(", ")
            ));
        }
        if self.extended_ready() {
            lines.push("Motor extendido (restore/DFU): disponible.".to_string());
        } else if self.missing_core_tools.is_empty() {
            lines.push(format!(
                "Motor extendido (restore/DFU): faltan {}.",
                self.missing_extended_files.join(", ")
            ));
        } else {
            lines.push(
                "Motor extendido (restore/DFU): sin comprobar (falta el motor base).".to_string(),
            );
        }
        lines.push(format!(
            "Gestión de apps (ideviceinstaller): {}.",
            if self.apps_ready {
                "disponible"
            } else {
                "no disponible"
            }
        ));
        lines.push(format!(
            "Apple Mobile Device Support: {}.",
            match self.apple_mobile_device {
                AppleMobileDeviceStatus::Available => "disponible",
                AppleMobileDeviceStatus::MissingDriver => "falta el driver",
                AppleMobileDeviceStatus::ServiceNotRunning => "servicio no en marcha",
            }
        ));
        lines
    }
}

/// Informe de verificación de un iPhone: todo lo que ALEJA
/// comprobó, con los avisos de lo que no se pudo leer.
#[derive(Clone, Debug)]
pub struct VerificationReport {
    /// Fecha y hora de generación (UTC, "2026-12-10 15:30:00").
    pub generated_at: String,
    /// UDID del equipo informado (None = sin equipo elegido).
    pub udid: Option<String>,
    /// Información del equipo, si se pudo leer.
    pub info: Option<IphoneInfo>,
    /// Motivo por el que no se pudo leer la información.
    pub info_error: Option<String>,
    /// Batería, si se pudo leer.
    pub battery: Option<BatteryInfo>,
    /// Motivo por el que no se pudo leer la batería.
    pub battery_error: Option<String>,
    /// Almacenamiento, si se pudo leer.
    pub storage: Option<StorageInfo>,
    /// Motivo por el que no se pudo leer el almacenamiento.
    pub storage_error: Option<String>,
    /// Apps de usuario, si se pudieron listar (vacío =
    /// equipo sin apps de usuario, no es un error).
    pub apps: Option<Vec<InstalledApp>>,
    /// Motivo por el que no se pudieron listar las apps.
    pub apps_error: Option<String>,
    /// Copias locales de ESTE equipo en la carpeta indicada.
    pub local_backups: Vec<LocalBackup>,
    /// Carpeta de copias comprobada (vacía = no se comprobó
    /// ninguna carpeta).
    pub backup_dir: PathBuf,
    /// Estado del motor y del requisito de Apple.
    pub engine: EngineCheck,
    /// Avisos: todo lo que no se pudo comprobar o está fuera
    /// de lo esperado. Vacío = todo correcto.
    pub warnings: Vec<String>,
}

impl VerificationReport {
    /// Construye el informe con los datos ya leídos y
    /// calcula los avisos. Las reglas están aquí (y en
    /// EngineCheck::warnings), no en la GUI ni en la
    /// consola, para que el informe sea el mismo en los dos
    /// sitios.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        generated_at: String,
        udid: Option<String>,
        info: Option<IphoneInfo>,
        info_error: Option<String>,
        battery: Option<BatteryInfo>,
        battery_error: Option<String>,
        storage: Option<StorageInfo>,
        storage_error: Option<String>,
        apps: Option<Vec<InstalledApp>>,
        apps_error: Option<String>,
        local_backups: Vec<LocalBackup>,
        backup_dir: PathBuf,
        engine: EngineCheck,
    ) -> Self {
        let mut warnings: Vec<String> = Vec::new();
        if info.is_none() {
            match &info_error {
                Some(error) => warnings.push(format!(
                    "no se pudo leer la información del equipo: {error}"
                )),
                None => warnings.push("no se pudo leer la información del equipo".to_string()),
            }
        } else if let Some(state) = info
            .as_ref()
            .and_then(|info| info.activation_state.as_deref())
        {
            if state != "Activated" {
                warnings.push(format!("estado de activación: «{state}» (no «Activated»)"));
            }
        }
        match &battery {
            None => match &battery_error {
                Some(error) => warnings.push(format!("no se pudo leer la batería: {error}")),
                None => warnings.push("no se pudo leer la batería".to_string()),
            },
            Some(battery) => {
                if let Some(health) = battery.health_percent() {
                    if health < BATTERY_HEALTH_WARN_PERCENT {
                        warnings.push(format!(
                            "salud de la batería baja: {health:.1} % (menos del {BATTERY_HEALTH_WARN_PERCENT:.0} %)"
                        ));
                    }
                }
            }
        }
        match &storage {
            None => match &storage_error {
                Some(error) => warnings.push(format!("no se pudo leer el almacenamiento: {error}")),
                None => warnings.push("no se pudo leer el almacenamiento".to_string()),
            },
            Some(storage) => {
                if let (Some(total), Some(free)) =
                    (storage.total_data_capacity, storage.amount_data_available)
                {
                    if total > 0 && (free as f64 / total as f64 * 100.0) < STORAGE_FREE_WARN_PERCENT
                    {
                        warnings.push(format!(
                            "poco espacio libre para datos: {} de {} (menos del {STORAGE_FREE_WARN_PERCENT:.0} %)",
                            format_bytes(free),
                            format_bytes(total)
                        ));
                    }
                }
            }
        }
        if apps.is_none() {
            match &apps_error {
                Some(error) => warnings.push(format!("no se pudieron listar las apps: {error}")),
                None => warnings.push("no se pudieron listar las apps".to_string()),
            }
        }
        if !backup_dir.as_os_str().is_empty() && local_backups.is_empty() {
            warnings.push(format!(
                "sin copia de seguridad local en {}",
                backup_dir.display()
            ));
        }
        warnings.extend(engine.warnings());
        Self {
            generated_at,
            udid,
            info,
            info_error,
            battery,
            battery_error,
            storage,
            storage_error,
            apps,
            apps_error,
            local_backups,
            backup_dir,
            engine,
            warnings,
        }
    }

    /// True si no hay ningún aviso.
    pub fn is_ok(&self) -> bool {
        self.warnings.is_empty()
    }

    /// Resumen en una línea: «TODO CORRECTO» o el número de
    /// avisos.
    pub fn summary_line(&self) -> String {
        if self.warnings.is_empty() {
            "TODO CORRECTO: todas las comprobaciones pasaron.".to_string()
        } else {
            format!(
                "AVISOS ({}): {}",
                self.warnings.len(),
                self.warnings.join("; ")
            )
        }
    }

    /// Nombre del equipo para la cabecera (nombre comercial
    /// + modelo interno, o lo que haya).
    fn device_title(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(info) = &self.info {
            if let Some(name) = &info.device_name {
                parts.push(name.clone());
            }
            if let Some(product) = &info.product_name {
                parts.push(product.clone());
            } else if let Some(product_type) = &info.product_type {
                parts.push(product_type.clone());
            }
            if let Some(version) = &info.product_version {
                parts.push(format!("iOS {version}"));
            }
        }
        if parts.is_empty() {
            "iPhone (sin datos del equipo)".to_string()
        } else {
            parts.join(" — ")
        }
    }

    /// El informe en Markdown, listo para guardar en un
    /// fichero .md. Las mismas líneas salen por
    /// display_lines (consola y salida del panel).
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# Informe de verificación — iPhone\n\n");
        out.push_str(&format!("Generado: {} UTC\n\n", self.generated_at));
        out.push_str(&format!("Equipo: {}\n", self.device_title()));
        if let Some(udid) = &self.udid {
            out.push_str(&format!("UDID: {udid}\n"));
        }
        out.push('\n');
        out.push_str("## Resumen\n\n");
        out.push_str(&self.summary_line());
        out.push('\n');
        for warning in &self.warnings {
            out.push_str(&format!("\n- AVISO: {warning}"));
        }
        out.push_str("\n\n## Equipo\n\n");
        match &self.info {
            Some(info) => {
                for line in info.display_lines() {
                    out.push_str(&format!("- {line}\n"));
                }
            }
            None => {
                out.push_str("Sin datos del equipo.");
                if let Some(error) = &self.info_error {
                    out.push_str(&format!(" ({error})"));
                }
                out.push('\n');
            }
        }
        out.push_str("\n## Batería\n\n");
        match &self.battery {
            Some(battery) => {
                for line in battery.display_lines() {
                    out.push_str(&format!("- {line}\n"));
                }
            }
            None => {
                out.push_str("Sin datos de batería.");
                if let Some(error) = &self.battery_error {
                    out.push_str(&format!(" ({error})"));
                }
                out.push('\n');
            }
        }
        out.push_str("\n## Almacenamiento\n\n");
        match &self.storage {
            Some(storage) => {
                for line in storage.display_lines() {
                    out.push_str(&format!("- {line}\n"));
                }
            }
            None => {
                out.push_str("Sin datos de almacenamiento.");
                if let Some(error) = &self.storage_error {
                    out.push_str(&format!(" ({error})"));
                }
                out.push('\n');
            }
        }
        out.push_str("\n## Apps instaladas\n\n");
        match &self.apps {
            Some(apps) => {
                out.push_str(&format!("{} apps de usuario.\n", apps.len()));
                for app in apps {
                    out.push_str(&format!("- {}\n", app.display_line()));
                }
            }
            None => {
                out.push_str("Sin lista de apps.");
                if let Some(error) = &self.apps_error {
                    out.push_str(&format!(" ({error})"));
                }
                out.push('\n');
            }
        }
        out.push_str("\n## Copias de seguridad locales\n\n");
        if self.backup_dir.as_os_str().is_empty() {
            out.push_str("Sin carpeta de copias indicada: no se comprobaron copias locales.\n");
        } else if self.local_backups.is_empty() {
            out.push_str(&format!("Sin copias en {}.\n", self.backup_dir.display()));
        } else {
            out.push_str(&format!(
                "{} copias en {}.\n",
                self.local_backups.len(),
                self.backup_dir.display()
            ));
            for backup in &self.local_backups {
                out.push_str(&format!("- {}\n", backup.display_line()));
            }
        }
        out.push_str("\n## Motor\n\n");
        for line in self.engine.display_lines() {
            out.push_str(&format!("- {line}\n"));
        }
        out.push_str("\n_Generado por ALEJA Tool (módulo iPhone, libimobiledevice)._\n");
        out
    }

    /// Las líneas del informe (el Markdown, por líneas):
    /// la consola y la salida del panel usan las mismas.
    pub fn display_lines(&self) -> Vec<String> {
        self.to_markdown().lines().map(str::to_string).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iphone::diagnostics::parse_battery_plist;
    use crate::iphone::info::parse_ideviceinfo_output;

    fn full_engine() -> EngineCheck {
        EngineCheck {
            missing_core_tools: Vec::new(),
            missing_extended_files: Vec::new(),
            apps_ready: true,
            apple_mobile_device: AppleMobileDeviceStatus::Available,
        }
    }

    fn sample_info() -> IphoneInfo {
        parse_ideviceinfo_output(
            "DeviceName: iPhone de Lachi\nProductType: iPhone16,1\nProductName: iPhone 15 Pro\n\
             ProductVersion: 27.0.1\nBuildVersion: 24A446\nActivationState: Activated\n",
        )
    }

    fn sample_battery() -> BatteryInfo {
        parse_battery_plist(
            "<dict><key>CurrentCapacity</key><integer>2850</integer>\
             <key>DesignCapacity</key><integer>3349</integer>\
             <key>MaxCapacity</key><integer>3012</integer>\
             <key>CycleCount</key><integer>412</integer></dict>",
        )
    }

    fn sample_storage() -> StorageInfo {
        crate::iphone::diagnostics::parse_storage_output(
            "TotalDataCapacity : 120000000000\nAmountDataAvailable : 65000000000\n",
        )
    }

    fn sample_report() -> VerificationReport {
        VerificationReport::new(
            "2026-12-10 15:00:00".to_string(),
            Some("00008030-001A2B3C4D5E6F7".to_string()),
            Some(sample_info()),
            None,
            Some(sample_battery()),
            None,
            Some(sample_storage()),
            None,
            Some(vec![InstalledApp {
                bundle_id: "com.apple.mobilesafari".to_string(),
                display_name: "Safari".to_string(),
                version: Some("1.0".to_string()),
            }]),
            None,
            vec![LocalBackup {
                dir: PathBuf::from("iphone-backups/00008030-001A2B3C4D5E6F7"),
                udid: "00008030-001A2B3C4D5E6F7".to_string(),
                info: Default::default(),
                size_bytes: 1024,
            }],
            PathBuf::from("iphone-backups"),
            full_engine(),
        )
    }

    #[test]
    fn full_report_is_ok_and_renders_all_sections() {
        let report = sample_report();
        assert!(report.is_ok());
        assert!(report.summary_line().starts_with("TODO CORRECTO"));
        let text = report.to_markdown();
        assert!(text.contains("# Informe de verificación — iPhone"));
        assert!(text.contains("Generado: 2026-12-10 15:00:00 UTC"));
        assert!(text.contains("iPhone 15 Pro"));
        assert!(text.contains("Salud de la batería: 89.9 %"));
        assert!(text.contains("Safari (com.apple.mobilesafari) - 1.0"));
        assert!(text.contains("Motor base (libimobiledevice): completo."));
        assert!(text.contains("Apple Mobile Device Support: disponible."));
        assert!(!text.contains("AVISO"));
    }

    #[test]
    fn missing_data_becomes_warnings_not_invented_data() {
        let report = VerificationReport::new(
            "2026-12-10 15:00:00".to_string(),
            Some("U".to_string()),
            None,
            Some("sin equipo conectado".to_string()),
            None,
            Some("sin batería".to_string()),
            None,
            Some("sin almacenamiento".to_string()),
            None,
            Some("sin apps".to_string()),
            Vec::new(),
            PathBuf::from("iphone-backups"),
            full_engine(),
        );
        assert!(!report.is_ok());
        assert_eq!(report.warnings.len(), 5);
        assert!(report.summary_line().starts_with(
            "AVISOS (5): no se pudo leer la información del equipo: sin equipo conectado"
        ));
        let text = report.to_markdown();
        assert!(text.contains("Sin datos del equipo. (sin equipo conectado)"));
        assert!(text.contains("Sin copias en iphone-backups."));
    }

    #[test]
    fn low_battery_health_and_low_storage_warn() {
        let battery = parse_battery_plist(
            "<dict><key>DesignCapacity</key><integer>3349</integer>\
             <key>MaxCapacity</key><integer>2000</integer></dict>",
        );
        assert!((battery.health_percent().unwrap() - 59.7).abs() < 0.1);
        let storage = crate::iphone::diagnostics::parse_storage_output(
            "TotalDataCapacity : 100000000000\nAmountDataAvailable : 5000000000\n",
        );
        let report = VerificationReport::new(
            "2026-12-10 15:00:00".to_string(),
            None,
            Some(sample_info()),
            None,
            Some(battery),
            None,
            Some(storage),
            None,
            Some(Vec::new()),
            None,
            vec![LocalBackup::default()],
            PathBuf::from("iphone-backups"),
            full_engine(),
        );
        assert_eq!(report.warnings.len(), 2);
        assert!(report.warnings[0].contains("salud de la batería baja: 59.7 %"));
        assert!(report.warnings[1].contains("poco espacio libre para datos"));
    }

    #[test]
    fn unactivated_device_warns_and_empty_backup_dir_skips_check() {
        let mut info = sample_info();
        info.activation_state = Some("Unactivated".to_string());
        let report = VerificationReport::new(
            "2026-12-10 15:00:00".to_string(),
            None,
            Some(info),
            None,
            Some(sample_battery()),
            None,
            Some(sample_storage()),
            None,
            Some(Vec::new()),
            None,
            Vec::new(),
            PathBuf::from(""),
            full_engine(),
        );
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].contains("estado de activación: «Unactivated»"));
        assert!(report
            .to_markdown()
            .contains("Sin carpeta de copias indicada: no se comprobaron copias locales."));
    }

    #[test]
    fn engine_warnings_cover_missing_tools_and_amds() {
        let engine = EngineCheck {
            missing_core_tools: vec!["ideviceinfo.exe".to_string()],
            missing_extended_files: vec!["idevicerestore.exe".to_string()],
            apps_ready: false,
            apple_mobile_device: AppleMobileDeviceStatus::ServiceNotRunning,
        };
        assert!(!engine.extended_ready());
        let warnings = engine.warnings();
        assert_eq!(warnings.len(), 3);
        assert!(warnings[0].contains("faltan herramientas del motor base: ideviceinfo.exe"));
        assert!(warnings[1].contains("idevicerestore.exe"));
        assert!(warnings[2].contains("no está en marcha"));
        let lines = engine.display_lines();
        assert!(lines
            .iter()
            .any(|line| line.contains("Motor extendido (restore/DFU): sin comprobar")));
    }
}
