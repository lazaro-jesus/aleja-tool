// diagnostics.rs — diagnóstico iPhone: batería, almacenamiento,
// reinicio/apagado y captura de pantalla.
//
// Este módulo solo PARSEA salidas y construye argumentos: no
// toca USB ni lanza procesos (eso es cli.rs, mismo patrón que
// info.rs). Las funciones que hablan con el equipo están en
// cli.rs (battery_info, storage_info, restart_device,
// shutdown_device, take_screenshot).
//
// Fuentes verificadas contra el código de libimobiledevice
// (rama 1.4.0, cgit.libimobiledevice.org), no contra el
// estudio web:
// - tools/idevicediagnostics.c: `diagnostics [TYPE]` (All,
//   WiFi, GasGauge, NAND, HDMI), `mobilegestalt KEY [...]`,
//   `ioreg [PLANE]`, `ioregentry [KEY]` (p. ej.
//   AppleSmartBattery, AppleARMPMUCharger, ASPStorage),
//   `restart`, `shutdown`, `sleep`. Todas las consultas
//   devuelven un plist XML por stdout; restart/shutdown
//   imprimen "Restarting device." / "Shutting down
//   device." al tener éxito.
// - tools/idevicescreenshot.c: `idevicescreenshot [OPTIONS]
//   [FILE]`; la imagen es PNG en iOS 9+ y TIFF en versiones
//   anteriores; si FILE no tiene extensión se usa como
//   prefijo y se añade fecha + extensión. REQUIERE la
//   Developer Disk Image montada en el equipo: sin ella el
//   servicio screenshotr no está disponible y el comando
//   falla (no es un falso éxito: cli.rs lo convierte en
//   error claro).
// - tools/ideviceinfo.c: `-q com.apple.disk_usage` es un
//   dominio conocido y devuelve líneas `Clave: valor` con
//   TotalDiskCapacity, TotalDataCapacity,
//   TotalDataAvailable, AmountDataAvailable,
//   AmountDataReserved, TotalSystemCapacity y
//   TotalSystemAvailable (bytes).
//
// Salud de la batería: MaxCapacity / DesignCapacity × 100
// (si no hay MaxCapacity, AppleRawMaxCapacity y en último
// lugar NominalChargeCapacity). La temperatura de
// AppleSmartBattery se asume en centésimas de grado
// (2730 → 27.3 °C), la escala de IORegistry para esa clave.

use std::path::{Path, PathBuf};

/// Acción de energía por `idevicediagnostics`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    /// `restart`: reinicia el equipo.
    Restart,
    /// `shutdown`: apaga el equipo.
    Shutdown,
}

impl PowerAction {
    /// Subcomando que se pasa a `idevicediagnostics`.
    pub fn command(self) -> &'static str {
        match self {
            PowerAction::Restart => "restart",
            PowerAction::Shutdown => "shutdown",
        }
    }

    /// Frase que imprime el CLI al tener éxito (ver
    /// idevicediagnostics.c): si la salida no la trae, el
    /// comando no se dio por bueno (ver cli.rs).
    pub fn success_text(self) -> &'static str {
        match self {
            PowerAction::Restart => "Restarting device.",
            PowerAction::Shutdown => "Shutting down device.",
        }
    }

    /// Etiqueta en español para la GUI y la consola.
    pub fn label(self) -> &'static str {
        match self {
            PowerAction::Restart => "reiniciar",
            PowerAction::Shutdown => "apagar",
        }
    }
}

/// Información de la batería leída de AppleSmartBattery
/// (IORegistry) o de `diagnostics GasGauge`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BatteryInfo {
    /// Carga actual (mAh).
    pub current_capacity_mah: Option<u32>,
    /// Capacidad de diseño (mAh).
    pub design_capacity_mah: Option<u32>,
    /// Capacidad máxima actual (mAh): MaxCapacity, o
    /// AppleRawMaxCapacity / NominalChargeCapacity si el
    /// equipo no expone MaxCapacity.
    pub max_capacity_mah: Option<u32>,
    /// Ciclos de carga completos.
    pub cycle_count: Option<u32>,
    /// Temperatura en °C (valor IORegistry / 100).
    pub temperature_c: Option<f32>,
    /// Voltaje en mV.
    pub voltage_mv: Option<u32>,
    /// Corriente instantánea en mA (negativa al descargar).
    pub instant_amperage_ma: Option<i32>,
    /// True si está cargando.
    pub is_charging: Option<bool>,
    /// True si está totalmente cargada.
    pub fully_charged: Option<bool>,
    /// True si hay cargador externo conectado.
    pub external_connected: Option<bool>,
}

impl BatteryInfo {
    /// Salud de la batería en % (máxima / diseño × 100).
    /// None si falta alguna de las dos capacidades.
    pub fn health_percent(&self) -> Option<f32> {
        match (self.max_capacity_mah, self.design_capacity_mah) {
            (Some(max), Some(design)) if design > 0 => Some(max as f32 / design as f32 * 100.0),
            _ => None,
        }
    }

    /// Porcentaje de carga actual (actual / máxima × 100).
    pub fn charge_percent(&self) -> Option<f32> {
        match (self.current_capacity_mah, self.max_capacity_mah) {
            (Some(current), Some(max)) if max > 0 => Some(current as f32 / max as f32 * 100.0),
            _ => None,
        }
    }

    /// True si el parseo no encontró ningún dato de
    /// batería (la entrada del IORegistry no existe en
    /// este equipo o el servicio no devolvió nada).
    pub fn is_empty(&self) -> bool {
        self.current_capacity_mah.is_none()
            && self.design_capacity_mah.is_none()
            && self.max_capacity_mah.is_none()
            && self.cycle_count.is_none()
            && self.temperature_c.is_none()
            && self.voltage_mv.is_none()
            && self.instant_amperage_ma.is_none()
            && self.is_charging.is_none()
            && self.fully_charged.is_none()
            && self.external_connected.is_none()
    }

    /// Líneas para mostrar (solo los campos presentes, en
    /// orden fijo): la GUI y la consola usan las mismas.
    pub fn display_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if let Some(charge) = self.charge_percent() {
            lines.push(format!("Carga: {charge:.0} %"));
        }
        if let Some(current) = self.current_capacity_mah {
            lines.push(format!("Capacidad actual: {current} mAh"));
        }
        if let Some(max) = self.max_capacity_mah {
            lines.push(format!("Capacidad máxima: {max} mAh"));
        }
        if let Some(design) = self.design_capacity_mah {
            lines.push(format!("Capacidad de diseño: {design} mAh"));
        }
        if let Some(health) = self.health_percent() {
            lines.push(format!("Salud de la batería: {health:.1} %"));
        }
        if let Some(cycles) = self.cycle_count {
            lines.push(format!("Ciclos de carga: {cycles}"));
        }
        if let Some(temperature) = self.temperature_c {
            lines.push(format!("Temperatura: {temperature:.1} °C"));
        }
        if let Some(voltage) = self.voltage_mv {
            lines.push(format!("Voltaje: {voltage} mV"));
        }
        if let Some(amperage) = self.instant_amperage_ma {
            lines.push(format!("Corriente: {amperage} mA"));
        }
        if let Some(charging) = self.is_charging {
            lines.push(format!("Cargando: {}", if charging { "sí" } else { "no" }));
        }
        if let Some(fully) = self.fully_charged {
            lines.push(format!(
                "Carga completa: {}",
                if fully { "sí" } else { "no" }
            ));
        }
        if let Some(external) = self.external_connected {
            lines.push(format!(
                "Cargador conectado: {}",
                if external { "sí" } else { "no" }
            ));
        }
        lines
    }
}

/// Almacenamiento leído de `ideviceinfo -q
/// com.apple.disk_usage` (bytes). Los valores los reporta
/// el propio iOS: en iOS 17 TotalDataAvailable y
/// AmountDataAvailable no coinciden con lo que muestra
/// Ajustes (ver libimobiledevice#1572), así que se
/// muestran los dos sin inventar una fórmula.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageInfo {
    /// Capacidad total del disco.
    pub total_disk_capacity: Option<u64>,
    /// Capacidad total para datos de usuario.
    pub total_data_capacity: Option<u64>,
    /// Espacio total disponible para datos (según iOS).
    pub total_data_available: Option<u64>,
    /// Espacio disponible para datos (según iOS).
    pub amount_data_available: Option<u64>,
    /// Espacio reservado para datos.
    pub amount_data_reserved: Option<u64>,
    /// Capacidad total del sistema.
    pub total_system_capacity: Option<u64>,
    /// Espacio disponible del sistema.
    pub total_system_available: Option<u64>,
}

impl StorageInfo {
    /// True si el parseo no encontró ningún dato.
    pub fn is_empty(&self) -> bool {
        self.total_disk_capacity.is_none()
            && self.total_data_capacity.is_none()
            && self.total_data_available.is_none()
            && self.amount_data_available.is_none()
            && self.amount_data_reserved.is_none()
            && self.total_system_capacity.is_none()
            && self.total_system_available.is_none()
    }

    /// Bytes usados por datos de usuario (total − libre),
    /// si el equipo reporta ambos.
    pub fn used_data_bytes(&self) -> Option<u64> {
        match (self.total_data_capacity, self.amount_data_available) {
            (Some(total), Some(free)) => Some(total.saturating_sub(free)),
            _ => None,
        }
    }

    /// Líneas para mostrar (solo los campos presentes).
    pub fn display_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if let Some(total) = self.total_disk_capacity {
            lines.push(format!(
                "Capacidad total del disco: {}",
                format_bytes(total)
            ));
        }
        if let Some(total) = self.total_data_capacity {
            lines.push(format!(
                "Capacidad total para datos: {}",
                format_bytes(total)
            ));
        }
        if let Some(used) = self.used_data_bytes() {
            lines.push(format!("Datos usados: {}", format_bytes(used)));
        }
        if let Some(free) = self.amount_data_available {
            lines.push(format!(
                "Datos libres (AmountDataAvailable): {}",
                format_bytes(free)
            ));
        }
        if let Some(free) = self.total_data_available {
            lines.push(format!(
                "Datos libres (TotalDataAvailable): {}",
                format_bytes(free)
            ));
        }
        if let Some(reserved) = self.amount_data_reserved {
            lines.push(format!("Datos reservados: {}", format_bytes(reserved)));
        }
        if let Some(total) = self.total_system_capacity {
            lines.push(format!(
                "Capacidad total del sistema: {}",
                format_bytes(total)
            ));
        }
        if let Some(free) = self.total_system_available {
            lines.push(format!("Sistema libre: {}", format_bytes(free)));
        }
        lines
    }
}

/// Bytes en GiB con un decimal (o MiB si no llega a 1
/// GiB).
pub fn format_bytes(bytes: u64) -> String {
    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    }
}

/// Valor escalar de un plist XML.
#[derive(Clone, Debug, PartialEq)]
pub enum PlistValue {
    /// `<integer>`.
    Integer(i64),
    /// `<real>`.
    Real(f64),
    /// `<true/>` / `<false/>`.
    Bool(bool),
    /// `<string>` (o `<date>`, que se guarda como texto).
    Text(String),
}

/// Extrae los pares clave → valor escalar de un plist XML,
/// en orden de aparición. Solo se leen `<integer>`,
/// `<real>`, `<true/>`, `<false/>`, `<string>` y `<date>`;
/// las claves cuyo valor es `<dict>` o `<array>` se saltan
/// (sus claves internas salen igual en el escaneo, en
/// orden, y el parseo de batería se queda con la primera
/// de cada nombre). No es un parser XML completo: basta
/// para la salida de `idevicediagnostics`, que es un
/// `<dict>` plano.
pub fn parse_plist_scalars(text: &str) -> Vec<(String, PlistValue)> {
    let mut pairs: Vec<(String, PlistValue)> = Vec::new();
    let mut rest = text;
    while let Some(key_start) = rest.find("<key>") {
        let after_key = &rest[key_start + "<key>".len()..];
        let Some(key_end) = after_key.find("</key>") else {
            break;
        };
        let key = after_key[..key_end].trim().to_string();
        rest = &after_key[key_end + "</key>".len()..];
        let value_text = rest.trim_start();
        let value = if let Some(inner) = value_text.strip_prefix("<integer>") {
            inner
                .find("</integer>")
                .and_then(|end| inner[..end].trim().parse::<i64>().ok())
                .map(PlistValue::Integer)
        } else if let Some(inner) = value_text.strip_prefix("<real>") {
            inner
                .find("</real>")
                .and_then(|end| inner[..end].trim().parse::<f64>().ok())
                .map(PlistValue::Real)
        } else if value_text.starts_with("<true/>") {
            Some(PlistValue::Bool(true))
        } else if value_text.starts_with("<false/>") {
            Some(PlistValue::Bool(false))
        } else if let Some(inner) = value_text.strip_prefix("<string>") {
            inner
                .find("</string>")
                .map(|end| PlistValue::Text(inner[..end].to_string()))
        } else if let Some(inner) = value_text.strip_prefix("<date>") {
            inner
                .find("</date>")
                .map(|end| PlistValue::Text(inner[..end].to_string()))
        } else {
            // <dict>, <array>, <data> o etiqueta desconocida:
            // la clave se salta.
            None
        };
        if let Some(value) = value {
            pairs.push((key, value));
        }
    }
    pairs
}

fn plist_int(pairs: &[(String, PlistValue)], key: &str) -> Option<i64> {
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            PlistValue::Integer(number) => Some(*number),
            PlistValue::Real(number) => Some(*number as i64),
            _ => None,
        })
}

fn plist_bool(pairs: &[(String, PlistValue)], key: &str) -> Option<bool> {
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            PlistValue::Bool(flag) => Some(*flag),
            _ => None,
        })
}

/// Parsea la salida XML de `idevicediagnostics ioregentry
/// AppleSmartBattery` (o de `diagnostics GasGauge`) a
/// BatteryInfo. Las claves de capacidad aceptan los
/// alias que exponen distintos modelos/iOS: la carga
/// actual es CurrentCapacity o BatteryCurrentCapacity; la
/// máxima es MaxCapacity, AppleRawMaxCapacity o
/// NominalChargeCapacity (en ese orden).
pub fn parse_battery_plist(text: &str) -> BatteryInfo {
    let pairs = parse_plist_scalars(text);
    let current = plist_int(&pairs, "CurrentCapacity")
        .or_else(|| plist_int(&pairs, "BatteryCurrentCapacity"));
    let max = plist_int(&pairs, "MaxCapacity")
        .or_else(|| plist_int(&pairs, "AppleRawMaxCapacity"))
        .or_else(|| plist_int(&pairs, "NominalChargeCapacity"));
    let fully = plist_bool(&pairs, "FullyCharged").or_else(|| plist_bool(&pairs, "IsFullyCharged"));
    BatteryInfo {
        current_capacity_mah: current.and_then(|value| u32::try_from(value).ok()),
        design_capacity_mah: plist_int(&pairs, "DesignCapacity")
            .and_then(|value| u32::try_from(value).ok()),
        max_capacity_mah: max.and_then(|value| u32::try_from(value).ok()),
        cycle_count: plist_int(&pairs, "CycleCount").and_then(|value| u32::try_from(value).ok()),
        temperature_c: plist_int(&pairs, "Temperature").map(|value| value as f32 / 100.0),
        voltage_mv: plist_int(&pairs, "Voltage").and_then(|value| u32::try_from(value).ok()),
        instant_amperage_ma: plist_int(&pairs, "InstantAmperage")
            .and_then(|value| i32::try_from(value).ok()),
        is_charging: plist_bool(&pairs, "IsCharging"),
        fully_charged: fully,
        external_connected: plist_bool(&pairs, "ExternalConnected"),
    }
}

/// Parsea la salida de `ideviceinfo -q
/// com.apple.disk_usage` (líneas `Clave: valor`, bytes).
pub fn parse_storage_output(text: &str) -> StorageInfo {
    let mut info = StorageInfo::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let Ok(bytes) = value.trim().parse::<u64>() else {
            continue;
        };
        match key {
            "TotalDiskCapacity" => info.total_disk_capacity = Some(bytes),
            "TotalDataCapacity" => info.total_data_capacity = Some(bytes),
            "TotalDataAvailable" => info.total_data_available = Some(bytes),
            "AmountDataAvailable" => info.amount_data_available = Some(bytes),
            "AmountDataReserved" => info.amount_data_reserved = Some(bytes),
            "TotalSystemCapacity" => info.total_system_capacity = Some(bytes),
            "TotalSystemAvailable" => info.total_system_available = Some(bytes),
            _ => {}
        }
    }
    info
}

/// Argumentos de `idevicediagnostics` con el UDID delante
/// (si lo hay): `-u UDID <resto>`, misma convención que
/// device_info en cli.rs.
fn with_udid(udid: Option<&str>, rest: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    if let Some(udid) = udid {
        if !udid.is_empty() {
            args.push("-u".to_string());
            args.push(udid.to_string());
        }
    }
    args.extend(rest.iter().map(|arg| arg.to_string()));
    args
}

/// Argumentos para leer la batería por IORegistry:
/// `idevicediagnostics ioregentry <entrada>`. La entrada
/// es AppleSmartBattery en los modelos actuales; en
/// iPhone 7 y anteriores la batería va por
/// AppleARMPMUCharger.
pub fn battery_ioregentry_args(udid: Option<&str>, entry: &str) -> Vec<String> {
    with_udid(udid, &["ioregentry", entry])
}

/// Argumentos para leer la batería por GasGauge:
/// `idevicediagnostics diagnostics GasGauge` (respaldo si
/// el IORegistry no trae la entrada de batería).
pub fn battery_gas_gauge_args(udid: Option<&str>) -> Vec<String> {
    with_udid(udid, &["diagnostics", "GasGauge"])
}

/// Argumentos para reiniciar o apagar:
/// `idevicediagnostics restart|shutdown`.
pub fn power_args(udid: Option<&str>, action: PowerAction) -> Vec<String> {
    with_udid(udid, &[action.command()])
}

/// Argumentos para leer el almacenamiento:
/// `ideviceinfo -q com.apple.disk_usage`.
pub fn storage_args(udid: Option<&str>) -> Vec<String> {
    with_udid(udid, &["-q", "com.apple.disk_usage"])
}

/// Argumentos para la captura: `idevicescreenshot
/// <ruta>`.
pub fn screenshot_args(udid: Option<&str>, path: &Path) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(udid) = udid {
        if !udid.is_empty() {
            args.push("-u".to_string());
            args.push(udid.to_string());
        }
    }
    args.push(path.to_string_lossy().into_owned());
    args
}

/// Ruta final de la captura: `idevicescreenshot` trata una
/// ruta sin extensión como prefijo y le añade fecha +
/// extensión, así que una ruta sin extensión se completa
/// con `.png` (PNG en iOS 9+). Una extensión distinta de
/// png se rechaza: el CLI no convierte formatos.
pub fn screenshot_output_path(path: &Path) -> Result<PathBuf, String> {
    match path.extension().and_then(|ext| ext.to_str()) {
        None => Ok(path.with_extension("png")),
        Some(ext) if ext.eq_ignore_ascii_case("png") => Ok(path.to_path_buf()),
        Some(ext) => Err(format!(
            "la captura se guarda como PNG (iOS 9+): la extensión «.{ext}» no vale; usa .png"
        )),
    }
}

/// Comprueba los primeros bytes del fichero guardado por
/// `idevicescreenshot`: PNG (iOS 9+) o TIFF (anterior).
/// Devuelve el formato detectado; Err si no es ninguno
/// (el CLI dijo éxito pero no dejó una imagen válida).
pub fn check_screenshot_bytes(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        Ok("PNG")
    } else if bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00])
        || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
    {
        Ok("TIFF")
    } else {
        Err("el fichero guardado no es una imagen PNG ni TIFF válida".to_string())
    }
}

/// Entradas del IORegistry que se prueban para la batería,
/// en orden: la actual primero y la de los modelos viejos
/// después.
pub const BATTERY_IOREG_ENTRIES: &[&str] = &["AppleSmartBattery", "AppleARMPMUCharger"];

/// Aviso que acompaña a un fallo de captura: el motivo más
/// probable es que falte la Developer Disk Image.
pub const SCREENSHOT_DDI_HINT: &str = "La captura requiere la Developer Disk Image montada en el equipo (sin ella el servicio screenshotr no está disponible). En iOS 17+ activa el modo desarrollador y monta la DDI antes de intentarlo.";

#[cfg(test)]
mod tests {
    use super::*;

    const BATTERY_PLIST: &str = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<plist version=\"1.0\">
<dict>
\t<key>CurrentCapacity</key>
\t<integer>2850</integer>
\t<key>DesignCapacity</key>
\t<integer>3349</integer>
\t<key>MaxCapacity</key>
\t<integer>3012</integer>
\t<key>CycleCount</key>
\t<integer>412</integer>
\t<key>Temperature</key>
\t<integer>2730</integer>
\t<key>Voltage</key>
\t<integer>4120</integer>
\t<key>InstantAmperage</key>
\t<integer>-350</integer>
\t<key>IsCharging</key>
\t<false/>
\t<key>FullyCharged</key>
\t<false/>
\t<key>ExternalConnected</key>
\t<true/>
</dict>
</plist>
";

    const STORAGE_SAMPLE: &str = "\
TotalDiskCapacity : 127881756672
TotalDataCapacity : 120000000000
TotalDataAvailable : 70000000000
AmountDataAvailable : 65000000000
AmountDataReserved : 167772160
TotalSystemCapacity : 524288000
TotalSystemAvailable : 76472320
";

    #[test]
    fn parse_battery_plist_reads_all_fields() {
        let battery = parse_battery_plist(BATTERY_PLIST);
        assert_eq!(battery.current_capacity_mah, Some(2850));
        assert_eq!(battery.design_capacity_mah, Some(3349));
        assert_eq!(battery.max_capacity_mah, Some(3012));
        assert_eq!(battery.cycle_count, Some(412));
        assert_eq!(battery.temperature_c, Some(27.3));
        assert_eq!(battery.voltage_mv, Some(4120));
        assert_eq!(battery.instant_amperage_ma, Some(-350));
        assert_eq!(battery.is_charging, Some(false));
        assert_eq!(battery.fully_charged, Some(false));
        assert_eq!(battery.external_connected, Some(true));
        assert!(!battery.is_empty());
    }

    #[test]
    fn health_is_max_over_design() {
        let battery = parse_battery_plist(BATTERY_PLIST);
        let health = battery.health_percent().unwrap();
        assert!((health - 89.94).abs() < 0.05, "{health}");
        // Carga actual: 2850 / 3012 ≈ 94.6 %.
        let charge = battery.charge_percent().unwrap();
        assert!((charge - 94.62).abs() < 0.05, "{charge}");
    }

    #[test]
    fn parse_battery_plist_accepts_raw_max_capacity_alias() {
        let plist =
            BATTERY_PLIST.replace("<key>MaxCapacity</key>", "<key>AppleRawMaxCapacity</key>");
        let battery = parse_battery_plist(&plist);
        assert_eq!(battery.max_capacity_mah, Some(3012));
        assert!((battery.health_percent().unwrap() - 89.94).abs() < 0.05);
    }

    #[test]
    fn parse_battery_plist_accepts_nominal_charge_capacity_alias() {
        let plist =
            BATTERY_PLIST.replace("<key>MaxCapacity</key>", "<key>NominalChargeCapacity</key>");
        let battery = parse_battery_plist(&plist);
        assert_eq!(battery.max_capacity_mah, Some(3012));
    }

    #[test]
    fn parse_battery_plist_empty_without_battery_keys() {
        // Un plist sin claves de batería (p. ej. GasGauge
        // vacío o una entrada que no existe): vacío, no
        // datos inventados.
        let battery = parse_battery_plist(
            "<plist version=\"1.0\"><dict><key>WiFi</key><string>on</string></dict></plist>",
        );
        assert!(battery.is_empty());
        assert!(battery.health_percent().is_none());
        assert!(battery.display_lines().is_empty());
    }

    #[test]
    fn parse_plist_scalars_reads_all_scalar_kinds() {
        let pairs = parse_plist_scalars(
            "<dict><key>A</key><integer>-7</integer><key>B</key><real>1.5</real>\
             <key>C</key><true/><key>D</key><string>hola</string></dict>",
        );
        assert_eq!(pairs.len(), 4);
        assert_eq!(pairs[0], ("A".to_string(), PlistValue::Integer(-7)));
        assert_eq!(pairs[1], ("B".to_string(), PlistValue::Real(1.5)));
        assert_eq!(pairs[2], ("C".to_string(), PlistValue::Bool(true)));
        assert_eq!(
            pairs[3],
            ("D".to_string(), PlistValue::Text("hola".to_string()))
        );
    }

    #[test]
    fn parse_plist_scalars_skips_dict_values() {
        // Una clave con valor <dict> se salta; las claves
        // internas salen igual en el escaneo.
        let pairs = parse_plist_scalars(
            "<dict><key>Outer</key><dict><key>Inner</key><integer>3</integer></dict></dict>",
        );
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].0, "Inner");
    }

    #[test]
    fn parse_storage_output_reads_all_fields() {
        let storage = parse_storage_output(STORAGE_SAMPLE);
        assert_eq!(storage.total_disk_capacity, Some(127_881_756_672));
        assert_eq!(storage.total_data_capacity, Some(120_000_000_000));
        assert_eq!(storage.total_data_available, Some(70_000_000_000));
        assert_eq!(storage.amount_data_available, Some(65_000_000_000));
        assert_eq!(storage.amount_data_reserved, Some(167_772_160));
        assert_eq!(storage.total_system_capacity, Some(524_288_000));
        assert_eq!(storage.total_system_available, Some(76_472_320));
        assert_eq!(
            storage.used_data_bytes(),
            Some(120_000_000_000 - 65_000_000_000)
        );
        assert!(!storage.is_empty());
    }

    #[test]
    fn parse_storage_output_ignores_non_numeric_lines() {
        let storage =
            parse_storage_output("TotalDiskCapacity : no-numérico\nBasura sin dos puntos\n");
        assert!(storage.is_empty());
    }

    #[test]
    fn format_bytes_uses_gib_and_mib() {
        assert_eq!(format_bytes(127_881_756_672), "119.1 GiB");
        assert_eq!(format_bytes(524_288_000), "500.0 MiB");
        assert_eq!(format_bytes(0), "0.0 MiB");
    }

    #[test]
    fn battery_display_lines_show_health_and_charge() {
        let lines = parse_battery_plist(BATTERY_PLIST).display_lines();
        assert!(lines
            .iter()
            .any(|line| line.starts_with("Salud de la batería: 89.9 %")));
        assert!(lines.iter().any(|line| line.starts_with("Carga: 95 %")));
        assert!(lines.iter().any(|line| line == "Temperatura: 27.3 °C"));
        assert!(lines.iter().any(|line| line == "Ciclos de carga: 412"));
    }

    #[test]
    fn storage_display_lines_show_both_free_values() {
        // Los dos valores de libre se muestran (iOS 17: no
        // coinciden con Ajustes, así que no se elige uno).
        let lines = parse_storage_output(STORAGE_SAMPLE).display_lines();
        assert!(lines
            .iter()
            .any(|line| line.contains("AmountDataAvailable")));
        assert!(lines.iter().any(|line| line.contains("TotalDataAvailable")));
    }

    #[test]
    fn args_put_udid_first_and_omit_empty_udid() {
        assert_eq!(
            battery_ioregentry_args(Some("00008030-001A2B3C4D5E6F7"), "AppleSmartBattery"),
            vec![
                "-u".to_string(),
                "00008030-001A2B3C4D5E6F7".to_string(),
                "ioregentry".to_string(),
                "AppleSmartBattery".to_string(),
            ]
        );
        assert_eq!(
            battery_ioregentry_args(None, "AppleSmartBattery"),
            vec!["ioregentry".to_string(), "AppleSmartBattery".to_string()]
        );
        assert_eq!(
            battery_gas_gauge_args(None),
            vec!["diagnostics".to_string(), "GasGauge".to_string()]
        );
        assert_eq!(
            power_args(None, PowerAction::Restart),
            vec!["restart".to_string()]
        );
        assert_eq!(
            power_args(Some("U"), PowerAction::Shutdown),
            vec!["-u".to_string(), "U".to_string(), "shutdown".to_string()]
        );
        assert_eq!(
            storage_args(None),
            vec!["-q".to_string(), "com.apple.disk_usage".to_string()]
        );
        assert_eq!(
            screenshot_args(None, Path::new("cap.png")),
            vec!["cap.png".to_string()]
        );
    }

    #[test]
    fn power_action_success_text_matches_upstream() {
        assert_eq!(PowerAction::Restart.success_text(), "Restarting device.");
        assert_eq!(
            PowerAction::Shutdown.success_text(),
            "Shutting down device."
        );
    }

    #[test]
    fn screenshot_output_path_adds_png_and_rejects_other_extensions() {
        assert_eq!(
            screenshot_output_path(Path::new("cap")).unwrap(),
            PathBuf::from("cap.png")
        );
        assert_eq!(
            screenshot_output_path(Path::new("cap.PNG")).unwrap(),
            PathBuf::from("cap.PNG")
        );
        assert!(screenshot_output_path(Path::new("cap.jpg")).is_err());
    }

    #[test]
    fn check_screenshot_bytes_detects_png_and_tiff() {
        assert_eq!(
            check_screenshot_bytes(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0]),
            Ok("PNG")
        );
        assert_eq!(
            check_screenshot_bytes(&[0x49, 0x49, 0x2A, 0x00, 0, 0]),
            Ok("TIFF")
        );
        assert_eq!(
            check_screenshot_bytes(&[0x4D, 0x4D, 0x00, 0x2A, 0, 0]),
            Ok("TIFF")
        );
        assert!(check_screenshot_bytes(b"no es una imagen").is_err());
        assert!(check_screenshot_bytes(&[]).is_err());
    }
}
