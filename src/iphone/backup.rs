// backup.rs — copia de seguridad local del iPhone por
// `idevicebackup2`.
//
// Este módulo solo PARSEA salidas, construye argumentos y
// valida carpetas: no toca USB ni lanza procesos (eso es
// cli.rs, mismo patrón que apps.rs). Las funciones que
// hablan con el equipo están en cli.rs (create_backup,
// restore_backup, backup_info, list_backup_files).
//
// Fuentes verificadas contra el binario del zip jrjr
// v20261206-74585f8 (strings + objdump) y el manual de
// idevicebackup2 (libimobiledevice 1.4.0):
// - Uso: `idevicebackup2 [OPTIONS] CMD [CMDOPTIONS]
//   DIRECTORY`. Opciones globales: `-u UDID`, `-s UDID`
//   (backup de otro equipo), `-i` (contraseñas
//   interactivas), `-n` (red), `-d` (debug).
// - `backup [--full]`: crea la copia en
//   DIRECTORIO/<UDID>/ (Info.plist, Manifest.plist,
//   Status.plist). Sin --full es incremental. Progreso:
//   `Receiving <fichero> <n>% (<x> / <y>)`; al terminar
//   imprime `Backup Successful.` (o `Backup Aborted.` /
//   `Backup Failed (Error Code N).`).
// - `restore [--system] [--no-reboot] [--copy]
//   [--settings] [--remove] [--skip-apps] [--password
//   PWD]`: restaura la última copia correcta del equipo
//   (exige Status.plist con SnapshotState `finished`;
//   si no, `ERROR: Cannot ensure we restore from a
//   successful backup. Aborting.`). Progreso `Sending
//   ...`; al terminar `Restore Successful.` (o `Restore
//   Aborted.` / `Restore Failed (Error Code N).`). La
//   contraseña de un backup cifrado se pasa por la
//   variable BACKUP_PASSWORD, nunca por argv (el manual
//   desaconseja --password: se ve en la lista de
//   procesos).
// - `info`: detalles de la última copia (claves del
//   Info.plist: Device Name, Product Version, Product
//   Type, Serial Number, Target Identifier, Unique
//   Identifier, Last Backup Date, Build Version, ...).
// - `list`: ficheros de la última copia en CSV.
// - El directorio raíz tiene que existir (si no,
//   `ERROR: Backup directory "..." does not exist!`);
//   el tool lo crea antes con create_dir_all.
// - Cierre con objdump: idevicebackup2.exe solo enlaza
//   libimobiledevice-1.0, libimobiledevice-glue-1.0 y
//   libplist-2.0 (base); no añade DLLs nuevas.
// - La contraseña de cifrado del backup es la del
//   equipo (se activa con `encryption on`); este lote
//   no la cambia ni la quita: solo la pide al restaurar
//   un backup cifrado.

use std::path::{Path, PathBuf};

use super::diagnostics::{parse_plist_scalars, PlistValue};

/// Frase de éxito que confirma el backup en la salida
/// del CLI (`Backup Successful.`).
pub const BACKUP_SUCCESS_MARKER: &str = "Backup Successful.";

/// Frase de éxito que confirma el restore en la salida
/// del CLI (`Restore Successful.`).
pub const RESTORE_SUCCESS_MARKER: &str = "Restore Successful.";

/// Opciones de `idevicebackup2 backup`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackupOptions {
    /// `--full`: fuerza una copia completa en vez de
    /// incremental (por defecto el CLI hace incremental
    /// sobre la copia anterior del mismo equipo).
    pub full: bool,
}

/// Opciones de `idevicebackup2 restore`. Todas por
/// defecto en falso: el restore normal restaura los
/// datos del usuario y reinicia el equipo al terminar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackupRestoreOptions {
    /// `--system`: restaurar también los ficheros del
    /// sistema.
    pub system: bool,
    /// `--settings`: restaurar los ajustes del equipo
    /// desde el backup.
    pub settings: bool,
    /// `--copy`: hacer una copia de la carpeta del
    /// backup antes de restaurar (duplica el backup en
    /// disco; por defecto no se copia).
    pub copy: bool,
    /// `--remove`: borrar del equipo los elementos que
    /// no se restauran.
    pub remove: bool,
    /// `--skip-apps`: no reinstalar las apps tras el
    /// restore.
    pub skip_apps: bool,
}

/// Información de una copia de seguridad (del `info` del
/// CLI o del Info.plist de la carpeta).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackupInfo {
    /// Nombre del equipo (`Device Name`).
    pub device_name: Option<String>,
    /// Nombre visible (`Display Name`).
    pub display_name: Option<String>,
    /// Versión de iOS (`Product Version`).
    pub product_version: Option<String>,
    /// Modelo (`Product Type`, p. ej. `iPhone15,2`).
    pub product_type: Option<String>,
    /// Número de serie (`Serial Number`).
    pub serial_number: Option<String>,
    /// UDID del equipo (`Target Identifier`).
    pub target_identifier: Option<String>,
    /// UDID (`Unique Identifier`).
    pub unique_identifier: Option<String>,
    /// Fecha de la última copia (`Last Backup Date`).
    pub last_backup_date: Option<String>,
    /// Versión de compilación (`Build Version`).
    pub build_version: Option<String>,
    /// GUID del backup (`GUID`).
    pub guid: Option<String>,
    /// Tipo de destino (`Target Type`).
    pub target_type: Option<String>,
    /// True si el backup está cifrado (`IsEncrypted`).
    pub is_encrypted: bool,
}

impl BackupInfo {
    /// True si no trae ningún dato (ni nombre ni UDID ni
    /// fecha): la salida no era un `info` válido.
    pub fn is_empty(&self) -> bool {
        self.device_name.is_none()
            && self.product_version.is_none()
            && self.target_identifier.is_none()
            && self.unique_identifier.is_none()
            && self.last_backup_date.is_none()
    }

    /// Líneas para mostrar: nombre, versión, UDID, fecha
    /// y si está cifrado.
    pub fn display_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if let Some(name) = &self.device_name {
            lines.push(format!("Equipo: {name}"));
        }
        if let Some(version) = &self.product_version {
            lines.push(format!("iOS: {version}"));
        }
        if let Some(udid) = self
            .target_identifier
            .as_ref()
            .or(self.unique_identifier.as_ref())
        {
            lines.push(format!("UDID: {udid}"));
        }
        if let Some(date) = &self.last_backup_date {
            lines.push(format!("Última copia: {date}"));
        }
        lines.push(if self.is_encrypted {
            "Cifrado: sí".to_string()
        } else {
            "Cifrado: no".to_string()
        });
        lines
    }
}

/// Una copia local en la carpeta de backups
/// (`<raíz>/<UDID>/` con Info.plist y Manifest.plist).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalBackup {
    /// Carpeta de la copia (`<raíz>/<UDID>`).
    pub dir: PathBuf,
    /// UDID del equipo (nombre de la carpeta).
    pub udid: String,
    /// Información leída del Info.plist.
    pub info: BackupInfo,
    /// Tamaño total de la carpeta en bytes.
    pub size_bytes: u64,
}

impl LocalBackup {
    /// Una línea para mostrar: `nombre (UDID) — fecha —
    /// tamaño`.
    pub fn display_line(&self) -> String {
        let name = self
            .info
            .device_name
            .clone()
            .unwrap_or_else(|| self.udid.clone());
        let date = self
            .info
            .last_backup_date
            .clone()
            .unwrap_or_else(|| "sin fecha".to_string());
        format!(
            "{} ({}) — {} — {}",
            name,
            self.udid,
            date,
            super::diagnostics::format_bytes(self.size_bytes)
        )
    }
}

/// Carpeta de la copia de un equipo dentro de la raíz de
/// backups: `<raíz>/<UDID>`.
pub fn backup_dir_for(root: &Path, udid: &str) -> PathBuf {
    root.join(udid)
}

/// Argumentos de `idevicebackup2` con el UDID delante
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

/// Argumentos para crear el backup:
/// `idevicebackup2 [-u UDID] backup [--full] <carpeta>`.
pub fn backup_args(udid: Option<&str>, dir: &Path, options: BackupOptions) -> Vec<String> {
    let mut rest: Vec<&str> = vec!["backup"];
    if options.full {
        rest.push("--full");
    }
    let mut args = with_udid(udid, &rest);
    args.push(dir.to_string_lossy().into_owned());
    args
}

/// Argumentos para restaurar el backup:
/// `idevicebackup2 [-u UDID] restore [--system]
/// [--settings] [--copy] [--remove] [--skip-apps]
/// <carpeta>`. La contraseña NO va en argv: va por la
/// variable BACKUP_PASSWORD (ver cli.rs).
pub fn restore_backup_args(
    udid: Option<&str>,
    dir: &Path,
    options: BackupRestoreOptions,
) -> Vec<String> {
    let mut rest: Vec<&str> = vec!["restore"];
    if options.system {
        rest.push("--system");
    }
    if options.settings {
        rest.push("--settings");
    }
    if options.copy {
        rest.push("--copy");
    }
    if options.remove {
        rest.push("--remove");
    }
    if options.skip_apps {
        rest.push("--skip-apps");
    }
    let mut args = with_udid(udid, &rest);
    args.push(dir.to_string_lossy().into_owned());
    args
}

/// Argumentos para la información de la última copia:
/// `idevicebackup2 [-u UDID] [-s UDID] info <carpeta>`.
/// `-s` elige de qué equipo es el backup (sin él, el
/// CLI usa el equipo conectado).
pub fn backup_info_args(udid: Option<&str>, dir: &Path) -> Vec<String> {
    let mut args = with_udid(udid, &[]);
    if let Some(udid) = udid {
        if !udid.is_empty() {
            args.push("-s".to_string());
            args.push(udid.to_string());
        }
    }
    args.push("info".to_string());
    args.push(dir.to_string_lossy().into_owned());
    args
}

/// Argumentos para listar los ficheros de la última
/// copia en CSV: `idevicebackup2 [-u UDID] [-s UDID]
/// list <carpeta>`.
pub fn backup_list_args(udid: Option<&str>, dir: &Path) -> Vec<String> {
    let mut args = with_udid(udid, &[]);
    if let Some(udid) = udid {
        if !udid.is_empty() {
            args.push("-s".to_string());
            args.push(udid.to_string());
        }
    }
    args.push("list".to_string());
    args.push(dir.to_string_lossy().into_owned());
    args
}

/// Parsea la salida de `idevicebackup2 info`: líneas
/// `Clave: valor` (con el valor recortado). Las claves
/// conocidas van a sus campos; `IsEncrypted: true`
/// (o `1`) marca el backup como cifrado. La línea `This
/// is an encrypted backup.` también lo marca.
pub fn parse_backup_info(text: &str) -> BackupInfo {
    let mut info = BackupInfo::default();
    for line in text.lines() {
        let line = line.trim();
        if line == "This is an encrypted backup." {
            info.is_encrypted = true;
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().to_string();
        if value.is_empty() {
            continue;
        }
        match key {
            "Device Name" => info.device_name = Some(value),
            "Display Name" => info.display_name = Some(value),
            "Product Version" => info.product_version = Some(value),
            "Product Type" => info.product_type = Some(value),
            "Serial Number" => info.serial_number = Some(value),
            "Target Identifier" => info.target_identifier = Some(value),
            "Unique Identifier" => info.unique_identifier = Some(value),
            "Last Backup Date" => info.last_backup_date = Some(value),
            "Build Version" => info.build_version = Some(value),
            "GUID" => info.guid = Some(value),
            "Target Type" => info.target_type = Some(value),
            "IsEncrypted" => {
                info.is_encrypted = value == "true" || value == "1";
            }
            _ => {}
        }
    }
    info
}

/// Parsea el Info.plist de una carpeta de backup (XML)
/// con el parser mínimo de plist: las mismas claves que
/// parse_backup_info, con `IsEncrypted` como booleano.
pub fn parse_backup_info_plist(text: &str) -> BackupInfo {
    let pairs = parse_plist_scalars(text);
    let text_value = |key: &str| {
        pairs
            .iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| match value {
                PlistValue::Text(text) => Some(text.clone()),
                PlistValue::Integer(number) => Some(number.to_string()),
                PlistValue::Real(number) => Some(number.to_string()),
                PlistValue::Bool(flag) => Some(flag.to_string()),
            })
    };
    let is_encrypted = pairs
        .iter()
        .find(|(name, _)| name == "IsEncrypted")
        .map(|(_, value)| matches!(value, PlistValue::Bool(true)))
        .unwrap_or(false);
    BackupInfo {
        device_name: text_value("Device Name"),
        display_name: text_value("Display Name"),
        product_version: text_value("Product Version"),
        product_type: text_value("Product Type"),
        serial_number: text_value("Serial Number"),
        target_identifier: text_value("Target Identifier"),
        unique_identifier: text_value("Unique Identifier"),
        last_backup_date: text_value("Last Backup Date"),
        build_version: text_value("Build Version"),
        guid: text_value("GUID"),
        target_type: text_value("Target Type"),
        is_encrypted,
    }
}

/// Tamaño total de una carpeta en bytes (recursivo;
/// 0 si no se puede leer).
fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total += dir_size_bytes(&path);
        } else {
            total += entry.metadata().map(|meta| meta.len()).unwrap_or(0);
        }
    }
    total
}

/// Lista las copias locales en una carpeta raíz de
/// backups: cada subcarpeta `<raíz>/<UDID>/` con
/// Info.plist y Manifest.plist es una copia (la del
/// `idevicebackup2 backup`). Sin Info.plist no es una
/// copia válida y se salta. Ordenadas por fecha de la
/// última copia (la más reciente primero; sin fecha al
/// final) y por UDID. La raíz no existe o no se puede
/// leer → lista vacía, no error.
pub fn list_local_backups(root: &Path) -> Vec<LocalBackup> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut backups: Vec<LocalBackup> = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let info_path = dir.join("Info.plist");
        let manifest_path = dir.join("Manifest.plist");
        if !info_path.is_file() || !manifest_path.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&info_path) else {
            continue;
        };
        let info = parse_backup_info_plist(&text);
        let udid = entry.file_name().to_string_lossy().into_owned();
        backups.push(LocalBackup {
            size_bytes: dir_size_bytes(&dir),
            dir,
            udid,
            info,
        });
    }
    backups.sort_by(|a, b| {
        b.info
            .last_backup_date
            .cmp(&a.info.last_backup_date)
            .then_with(|| a.udid.cmp(&b.udid))
    });
    backups
}

/// Comprueba en el host que una carpeta de backup es
/// válida para restaurar, ANTES de lanzar nada: tiene
/// que existir `<carpeta>/<UDID>/` con Info.plist y
/// Manifest.plist. Devuelve la información leída del
/// Info.plist. Si el backup está cifrado y no se pasa
/// contraseña, Err (hay que pedirla: sin ella el CLI
/// aborta con `ERROR: a backup password is required...`).
pub fn validate_backup_dir(
    root: &Path,
    udid: &str,
    password: Option<&str>,
) -> Result<BackupInfo, String> {
    let dir = backup_dir_for(root, udid);
    if !dir.is_dir() {
        return Err(format!(
            "no existe la carpeta del backup: {}",
            dir.display()
        ));
    }
    let info_path = dir.join("Info.plist");
    if !info_path.is_file() {
        return Err(format!(
            "la carpeta {} no trae Info.plist: no es un backup válido",
            dir.display()
        ));
    }
    if !dir.join("Manifest.plist").is_file() {
        return Err(format!(
            "la carpeta {} no trae Manifest.plist: no es un backup válido",
            dir.display()
        ));
    }
    let text = std::fs::read_to_string(&info_path)
        .map_err(|error| format!("no se pudo leer {}: {error}", info_path.display()))?;
    let info = parse_backup_info_plist(&text);
    if info.is_encrypted && password.map(str::is_empty).unwrap_or(true) {
        return Err(
            "el backup está cifrado y no se dio contraseña: escríbela para restaurar".to_string(),
        );
    }
    Ok(info)
}

/// Porcentaje de progreso de una línea del CLI
/// (`Receiving <fichero> 42% (...)` o `Sending ...
/// 99.5%`): el último `N%` o `N.N%` de la línea. None
/// si la línea no trae porcentaje.
pub fn backup_progress_percent(line: &str) -> Option<f64> {
    let mut percent: Option<f64> = None;
    for (index, _) in line.match_indices('%') {
        let before = &line[..index];
        let digits: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Ok(value) = digits.parse::<f64>() {
            percent = Some(value);
        }
    }
    percent
}

/// Parsea la salida CSV de `idevicebackup2 list`: una
/// fila por línea (campos entrecomillados que pueden
/// llevar comas dentro). Las líneas vacías se saltan.
pub fn parse_backup_file_list(text: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        rows.push(split_csv_line(line));
    }
    rows
}

/// Parte una línea CSV por comas, respetando los campos
/// entre comillas dobles (las comillas dobles dentro de
/// un campo se escriben `""`).
fn split_csv_line(line: &str) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    current.push('"');
                    chars.next();
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                fields.push(current.trim().to_string());
                current = String::new();
            }
            _ => current.push(c),
        }
    }
    fields.push(current.trim().to_string());
    fields
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    const INFO_SAMPLE: &str = "\
Device Name: iPhone de Lachi
Product Version: 17.5.1
Product Type: iPhone15,2
Serial Number: F2LX12345678
Target Identifier: 00008030-001A2B3C4D5E6F7
Unique Identifier: 00008030-001A2B3C4D5E6F7
Last Backup Date: 2026-12-10 10:00:00
Build Version: 21F90
IsEncrypted: true
";

    const INFO_PLIST_SAMPLE: &str = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<plist version=\"1.0\"><dict>
<key>Device Name</key><string>iPhone de Lachi</string>
<key>Product Version</key><string>17.5.1</string>
<key>Product Type</key><string>iPhone15,2</string>
<key>Serial Number</key><string>F2LX12345678</string>
<key>Target Identifier</key><string>00008030-001A2B3C4D5E6F7</string>
<key>Last Backup Date</key><date>2026-12-10T10:00:00Z</date>
<key>IsEncrypted</key><true/>
</dict></plist>
";

    #[test]
    fn parse_backup_info_reads_known_keys() {
        let info = parse_backup_info(INFO_SAMPLE);
        assert_eq!(info.device_name.as_deref(), Some("iPhone de Lachi"));
        assert_eq!(info.product_version.as_deref(), Some("17.5.1"));
        assert_eq!(info.product_type.as_deref(), Some("iPhone15,2"));
        assert_eq!(info.serial_number.as_deref(), Some("F2LX12345678"));
        assert_eq!(
            info.target_identifier.as_deref(),
            Some("00008030-001A2B3C4D5E6F7")
        );
        assert_eq!(
            info.last_backup_date.as_deref(),
            Some("2026-12-10 10:00:00")
        );
        assert_eq!(info.build_version.as_deref(), Some("21F90"));
        assert!(info.is_encrypted);
        assert!(!info.is_empty());
        assert_eq!(info.display_lines().len(), 5);
    }

    #[test]
    fn parse_backup_info_marks_encrypted_line() {
        let info = parse_backup_info("This is an encrypted backup.\nDevice Name: X\n");
        assert!(info.is_encrypted);
        let plain = parse_backup_info("Device Name: X\nIsEncrypted: false\n");
        assert!(!plain.is_encrypted);
        assert!(parse_backup_info("").is_empty());
    }

    #[test]
    fn parse_backup_info_plist_reads_xml() {
        let info = parse_backup_info_plist(INFO_PLIST_SAMPLE);
        assert_eq!(info.device_name.as_deref(), Some("iPhone de Lachi"));
        assert_eq!(info.product_version.as_deref(), Some("17.5.1"));
        assert_eq!(
            info.last_backup_date.as_deref(),
            Some("2026-12-10T10:00:00Z")
        );
        assert!(info.is_encrypted);
    }

    #[test]
    fn args_put_udid_first_and_flags() {
        assert_eq!(
            backup_args(
                Some("U"),
                Path::new("C:\\copias"),
                BackupOptions { full: true }
            ),
            vec!["-u", "U", "backup", "--full", "C:\\copias"]
        );
        assert_eq!(
            backup_args(None, Path::new("copias"), BackupOptions::default()),
            vec!["backup", "copias"]
        );
        assert_eq!(
            restore_backup_args(
                Some("U"),
                Path::new("copias"),
                BackupRestoreOptions {
                    system: true,
                    settings: true,
                    copy: false,
                    remove: false,
                    skip_apps: true,
                }
            ),
            vec![
                "-u",
                "U",
                "restore",
                "--system",
                "--settings",
                "--skip-apps",
                "copias"
            ]
        );
        assert_eq!(
            backup_info_args(Some("U"), Path::new("copias")),
            vec!["-u", "U", "-s", "U", "info", "copias"]
        );
        assert_eq!(
            backup_list_args(None, Path::new("copias")),
            vec!["list", "copias"]
        );
    }

    #[test]
    fn backup_progress_percent_reads_last_percent() {
        assert_eq!(
            backup_progress_percent("Receiving foo 42% (1.0 MB / 2.4 MB)"),
            Some(42.0)
        );
        assert_eq!(
            backup_progress_percent("Sending bar 99.5% (9.9 MB / 10.0 MB)"),
            Some(99.5)
        );
        // Varios porcentajes: el último manda.
        assert_eq!(backup_progress_percent("42% ... 7% (x / y)"), Some(7.0));
        assert!(backup_progress_percent("Backup directory is \"x\"").is_none());
        assert!(backup_progress_percent("").is_none());
    }

    #[test]
    fn parse_backup_file_list_splits_csv() {
        let rows = parse_backup_file_list(
            "\"a/b.txt\", 1234, \"2026-12-10\"\n\"c, con coma.txt\", 56, \"x\"\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], vec!["a/b.txt", "1234", "2026-12-10"]);
        assert_eq!(rows[1], vec!["c, con coma.txt", "56", "x"]);
        assert!(parse_backup_file_list("").is_empty());
    }

    fn test_root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aleja-tool-test-iphone-backup-{name}-{}",
            std::process::id()
        ))
    }

    fn make_backup(root: &Path, udid: &str, encrypted: bool) -> PathBuf {
        let dir = root.join(udid);
        std::fs::create_dir_all(&dir).unwrap();
        let plist = INFO_PLIST_SAMPLE.replace(
            "<key>IsEncrypted</key><true/>",
            if encrypted {
                "<key>IsEncrypted</key><true/>"
            } else {
                "<key>IsEncrypted</key><false/>"
            },
        );
        std::fs::write(dir.join("Info.plist"), plist).unwrap();
        let mut manifest = File::create(dir.join("Manifest.plist")).unwrap();
        manifest.write_all(b"fake-manifest").unwrap();
        let mut data = File::create(dir.join("0000000000000000000000000000000000000001")).unwrap();
        data.write_all(b"12345678").unwrap();
        dir
    }

    #[test]
    fn list_local_backups_scans_root() {
        let root = test_root("list");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        make_backup(&root, "00008030-001A2B3C4D5E6F7", true);
        make_backup(&root, "00008030-001A2B3C4D5E6F8", false);
        // Sin Manifest.plist: no es una copia, se salta.
        let incomplete = root.join("00008030-001A2B3C4D5E6F9");
        std::fs::create_dir_all(&incomplete).unwrap();
        std::fs::write(incomplete.join("Info.plist"), INFO_PLIST_SAMPLE).unwrap();
        std::fs::write(root.join("suelto.txt"), b"x").unwrap();

        let backups = list_local_backups(&root);
        assert_eq!(backups.len(), 2);
        assert!(backups.iter().any(|b| b.info.is_encrypted));
        assert!(backups.iter().any(|b| !b.info.is_encrypted));
        assert!(backups[0].size_bytes > 0);
        assert_eq!(backups[0].dir, backup_dir_for(&root, &backups[0].udid));
        // Raíz inexistente: lista vacía, no error.
        assert!(list_local_backups(&root.join("no-existe")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_backup_dir_checks_files_and_password() {
        let root = test_root("validate");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        make_backup(&root, "U1", true);
        make_backup(&root, "U2", false);
        // Cifrado sin contraseña: error.
        assert!(validate_backup_dir(&root, "U1", None).is_err());
        assert!(validate_backup_dir(&root, "U1", Some("")).is_err());
        // Cifrado con contraseña: ok.
        assert!(validate_backup_dir(&root, "U1", Some("clave")).is_ok());
        // Sin cifrar no hace falta contraseña.
        assert!(validate_backup_dir(&root, "U2", None).is_ok());
        // Sin carpeta: error.
        assert!(validate_backup_dir(&root, "U9", None).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
