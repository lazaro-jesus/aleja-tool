// apps.rs — gestión de apps iPhone: listar, instalar,
// actualizar y desinstalar.
//
// Este módulo solo PARSEA salidas, construye argumentos y
// valida el .ipa: no toca USB ni lanza procesos (eso es
// cli.rs, mismo patrón que diagnostics.rs). Las funciones
// que hablan con el equipo están en cli.rs (list_apps,
// install_app, upgrade_app, uninstall_app).
//
// Fuentes verificadas contra el código de
// ideviceinstaller 1.1.1 (rama del paquete MSYS2
// mingw-w64-ucrt-x86_64-ideviceinstaller-1.1.1-2,
// src/ideviceinstaller.c), no contra el estudio web:
// - `ideviceinstaller -l [-o list_user|list_system|
//   list_all|xml]`: lista apps. Sin `-o xml` imprime
//   primero la cabecera `CFBundleIdentifier,
//   CFBundleVersion, CFBundleDisplayName` y luego una
//   línea por app: `<bundle-id>` + `, "<versión>"`
//   (solo si la app expone CFBundleVersion) + `, "<nombre>"`
//   (si no hay nombre, el bundle id). Las versiones y los
//   nombres van entrecomillados; el nombre puede llevar
//   comas dentro.
// - `ideviceinstaller -i <ipa>`: instala. El propio CLI
//   abre el .ipa como ZIP, lee `Payload/*.app/Info.plist`
//   (exige CFBundleExecutable y CFBundleIdentifier; el
//   .sinf de SC_Info es opcional: si falta solo avisa),
//   lo sube por AFC a PublicStaging y llama a
//   installation_proxy. Imprime `Copying '...' to
//   device... DONE.`, `Installing '<bundle-id>'` y líneas
//   de progreso `Install: <estado> (<n>%)` hasta
//   `Install: Complete`.
// - `ideviceinstaller -g <ipa>`: igual con `Upgrading` /
//   `Upgrade: Complete`.
// - `ideviceinstaller -U <bundle-id>`: desinstala.
//   Imprime `Uninstalling '<bundle-id>'` y `Uninstall:
//   Complete`.
// - En los tres casos el éxito se confirma con la frase
//   `...: Complete` en la salida; si algo falla, el CLI
//   escribe `ERROR: ...` por stderr y sale con código 128
//   (ver cli.rs).
// - Solo .ipa FIRMADO: iOS rechaza instalar un paquete
//   sin firma válida para el equipo (perfil de desarrollo
//   o ad hoc con su UDID). No hay sideload de apps sin
//   firmar ni tiendas alternativas: el instalador es el
//   de Apple (installation_proxy), el tool solo lo invoca.
// - Caveat (Fink): en libimobiledevice hay un bug
//   conocido por el que la transferencia de apps grandes
//   puede abortar por timeout; si una instalación grande
//   falla a mitad, reintentarlo con el equipo despierto y
//   el cable directo.

use std::fs::File;
use std::path::Path;

/// Ámbito del listado de apps (`-o list_user`,
/// `-o list_system`, `-o list_all`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppListScope {
    /// Solo apps instaladas por el usuario (por defecto
    /// en el CLI).
    #[default]
    User,
    /// Solo apps del sistema (firmware).
    System,
    /// Todas las apps.
    All,
}

impl AppListScope {
    /// Opción `-o` que se pasa al CLI.
    pub fn option(self) -> &'static str {
        match self {
            AppListScope::User => "list_user",
            AppListScope::System => "list_system",
            AppListScope::All => "list_all",
        }
    }

    /// Etiqueta en español para la GUI y la consola.
    pub fn label(self) -> &'static str {
        match self {
            AppListScope::User => "usuario",
            AppListScope::System => "sistema",
            AppListScope::All => "todas",
        }
    }
}

/// Una app instalada, de una línea de
/// `ideviceinstaller -l`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledApp {
    /// Identificador del paquete (p. ej.
    /// `com.apple.mobilesafari`).
    pub bundle_id: String,
    /// Nombre visible (si el equipo no lo expone, el
    /// bundle id).
    pub display_name: String,
    /// Versión corta (CFBundleVersion), si la app la
    /// expone.
    pub version: Option<String>,
}

impl InstalledApp {
    /// Una línea para mostrar: `nombre (bundle-id)`
    /// + ` - versión` si la hay.
    pub fn display_line(&self) -> String {
        match &self.version {
            Some(version) => format!("{} ({}) - {version}", self.display_name, self.bundle_id),
            None => format!("{} ({})", self.display_name, self.bundle_id),
        }
    }
}

/// Cabecera que imprime `ideviceinstaller -l` antes de
/// las apps.
pub const APPS_LIST_HEADER: &str = "CFBundleIdentifier, CFBundleVersion, CFBundleDisplayName";

/// Parsea la salida de `ideviceinstaller -l` a la lista
/// de apps. Se salta la cabecera y las líneas vacías.
/// Una línea es `<bundle-id>` + `, "<versión>"` (opcional)
/// + `, "<nombre>"`: los campos entrecomillados se
/// separan por `, "`. Si el nombre lleva `, "` dentro,
/// los trozos sobrantes se vuelven a unir al nombre.
pub fn parse_apps_list(text: &str) -> Vec<InstalledApp> {
    let mut apps: Vec<InstalledApp> = Vec::new();
    for line in text.lines() {
        if let Some(app) = parse_app_line(line) {
            apps.push(app);
        }
    }
    apps
}

/// Parsea una línea de la lista. None para la cabecera,
/// líneas vacías o líneas sin bundle id.
fn parse_app_line(line: &str) -> Option<InstalledApp> {
    let line = line.trim();
    if line.is_empty() || line.starts_with("CFBundleIdentifier,") {
        return None;
    }
    // Los campos entrecomillados se separan por `, "`;
    // cada uno termina en `"`.
    let parts: Vec<&str> = line.split(", \"").collect();
    let bundle_id = parts[0].trim().to_string();
    if bundle_id.is_empty() {
        return None;
    }
    let unquote = |field: &str| field.strip_suffix('"').unwrap_or(field).to_string();
    let (version, display_name) = match parts.len() {
        1 => (None, bundle_id.clone()),
        2 => (None, unquote(parts[1])),
        _ => (
            Some(unquote(parts[1])),
            // El nombre puede llevar `, "` dentro: los
            // trozos se vuelven a unir con `", ` (la
            // comilla es parte del contenido, no del
            // separador).
            parts[2..]
                .join("\", ")
                .strip_suffix('"')
                .map_or_else(|| parts[2..].join("\", "), str::to_string),
        ),
    };
    Some(InstalledApp {
        bundle_id,
        display_name,
        version,
    })
}

/// Valida un .ipa local ANTES de lanzar
/// ideviceinstaller: tiene que existir, ser un ZIP válido
/// y traer un `Payload/*.app/Info.plist`. No se intenta
/// leer el Info.plist aquí (suele ser binario, bplist00,
/// y el parser mínimo de plist solo lee XML): el propio
/// CLI lo lee y exige CFBundleExecutable y
/// CFBundleIdentifier antes de subir nada al equipo.
pub fn validate_ipa(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!("no existe el fichero: {}", path.display()));
    }
    let file = File::open(path)
        .map_err(|error| format!("no se pudo abrir {}: {error}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("{} no es un ZIP válido: {error}", path.display()))?;
    let mut found = false;
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        // zip 9.x: name() es Result porque el nombre puede
        // no ser UTF-8 válido; un nombre ilegible no es un
        // Payload válido.
        let Ok(name) = entry.name() else {
            continue;
        };
        if name.starts_with("Payload/")
            && name.ends_with(".app/Info.plist")
            && name.matches('/').count() == 2
        {
            found = true;
            break;
        }
    }
    if !found {
        return Err(format!(
            "{} no trae Payload/*.app/Info.plist: no es un .ipa válido",
            path.display()
        ));
    }
    Ok(())
}

/// Argumentos de `ideviceinstaller` con el UDID delante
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

/// Argumentos para listar apps: `ideviceinstaller -l
/// -o <ámbito>`.
pub fn list_apps_args(udid: Option<&str>, scope: AppListScope) -> Vec<String> {
    with_udid(udid, &["-l", "-o", scope.option()])
}

/// Argumentos para instalar: `ideviceinstaller -i <ipa>`.
pub fn install_app_args(udid: Option<&str>, ipa: &Path) -> Vec<String> {
    let mut args = with_udid(udid, &["-i"]);
    args.push(ipa.to_string_lossy().into_owned());
    args
}

/// Argumentos para actualizar: `ideviceinstaller -g
/// <ipa>`.
pub fn upgrade_app_args(udid: Option<&str>, ipa: &Path) -> Vec<String> {
    let mut args = with_udid(udid, &["-g"]);
    args.push(ipa.to_string_lossy().into_owned());
    args
}

/// Argumentos para desinstalar: `ideviceinstaller -U
/// <bundle-id>`.
pub fn uninstall_app_args(udid: Option<&str>, bundle_id: &str) -> Vec<String> {
    with_udid(udid, &["-U", bundle_id])
}

/// Frase de éxito que confirma cada operación en la
/// salida del CLI (`Install: Complete`,
/// `Upgrade: Complete`, `Uninstall: Complete`).
pub fn install_success_marker() -> &'static str {
    "Install: Complete"
}

/// Frase de éxito de la actualización.
pub fn upgrade_success_marker() -> &'static str {
    "Upgrade: Complete"
}

/// Frase de éxito de la desinstalación.
pub fn uninstall_success_marker() -> &'static str {
    "Uninstall: Complete"
}

/// Bundle id de la línea `Installing '<bundle-id>'` (o
/// `Upgrading '<bundle-id>'`) que imprime el CLI al
/// empezar. None si la salida no trae esa línea.
pub fn installed_bundle_id(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\r');
        for prefix in ["Installing '", "Upgrading '"] {
            if let Some(rest) = line.strip_prefix(prefix) {
                if let Some(bundle_id) = rest.strip_suffix('\'') {
                    if !bundle_id.is_empty() {
                        return Some(bundle_id.to_string());
                    }
                }
            }
        }
    }
    None
}

/// Un bundle id válido es reverse-DNS sin espacios: el
/// CLI lo rechaza si no, pero se comprueba antes de
/// lanzar nada para no llamar con un argumento vacío o
/// con espacios (que getopt partiría en dos).
pub fn validate_bundle_id(bundle_id: &str) -> Result<(), String> {
    let bundle_id = bundle_id.trim();
    if bundle_id.is_empty() {
        return Err("el bundle id está vacío".to_string());
    }
    if bundle_id.chars().any(char::is_whitespace) {
        return Err(format!(
            "el bundle id «{bundle_id}» lleva espacios; tiene que ser un identificador reverse-DNS"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const LIST_SAMPLE: &str = "\
CFBundleIdentifier, CFBundleVersion, CFBundleDisplayName
com.apple.mobilesafari, \"1.0\", \"Safari\"
com.example.app, \"2.3.1\", \"Mi App, con coma\"
com.example.noversion, \"Sin versión\"
";

    #[test]
    fn parse_apps_list_reads_all_apps() {
        let apps = parse_apps_list(LIST_SAMPLE);
        assert_eq!(apps.len(), 3);
        assert_eq!(apps[0].bundle_id, "com.apple.mobilesafari");
        assert_eq!(apps[0].display_name, "Safari");
        assert_eq!(apps[0].version.as_deref(), Some("1.0"));
        // El nombre con coma dentro se reconstruye entero.
        assert_eq!(apps[1].bundle_id, "com.example.app");
        assert_eq!(apps[1].display_name, "Mi App, con coma");
        assert_eq!(apps[1].version.as_deref(), Some("2.3.1"));
        // Sin versión: solo nombre.
        assert_eq!(apps[2].bundle_id, "com.example.noversion");
        assert_eq!(apps[2].display_name, "Sin versión");
        assert_eq!(apps[2].version, None);
    }

    #[test]
    fn parse_apps_list_empty_without_apps() {
        // Solo cabecera: lista vacía, no error (un equipo
        // sin apps de usuario es válido).
        assert!(
            parse_apps_list("CFBundleIdentifier, CFBundleVersion, CFBundleDisplayName\n")
                .is_empty()
        );
        assert!(parse_apps_list("").is_empty());
        assert!(parse_apps_list("\n  \n").is_empty());
    }

    #[test]
    fn parse_apps_list_skips_header_and_blank_lines() {
        let apps = parse_apps_list(
            "\nCFBundleIdentifier, CFBundleVersion, CFBundleDisplayName\n\ncom.a.b, \"App\"\n\n",
        );
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].bundle_id, "com.a.b");
    }

    #[test]
    fn parse_app_line_falls_back_to_bundle_id_without_name() {
        // Una línea sin campos entrecomillados: solo el
        // bundle id, nombre = bundle id.
        let app = parse_app_line("com.a.b").unwrap();
        assert_eq!(app.bundle_id, "com.a.b");
        assert_eq!(app.display_name, "com.a.b");
        assert_eq!(app.version, None);
        assert!(parse_app_line("").is_none());
        assert!(
            parse_app_line("CFBundleIdentifier, CFBundleVersion, CFBundleDisplayName").is_none()
        );
    }

    #[test]
    fn app_display_line_shows_name_bundle_and_version() {
        let app = parse_apps_list(LIST_SAMPLE)[0].clone();
        assert_eq!(app.display_line(), "Safari (com.apple.mobilesafari) - 1.0");
        let no_version = parse_apps_list(LIST_SAMPLE)[2].clone();
        assert_eq!(
            no_version.display_line(),
            "Sin versión (com.example.noversion)"
        );
    }

    #[test]
    fn args_put_udid_first_and_omit_empty_udid() {
        assert_eq!(
            list_apps_args(Some("U"), AppListScope::User),
            vec!["-u", "U", "-l", "-o", "list_user"]
        );
        assert_eq!(
            list_apps_args(None, AppListScope::All),
            vec!["-l", "-o", "list_all"]
        );
        assert_eq!(
            list_apps_args(None, AppListScope::System),
            vec!["-l", "-o", "list_system"]
        );
        assert_eq!(
            install_app_args(Some("U"), Path::new("app.ipa")),
            vec!["-u", "U", "-i", "app.ipa"]
        );
        assert_eq!(
            upgrade_app_args(None, Path::new("app.ipa")),
            vec!["-g", "app.ipa"]
        );
        assert_eq!(
            uninstall_app_args(Some("U"), "com.a.b"),
            vec!["-u", "U", "-U", "com.a.b"]
        );
    }

    #[test]
    fn scope_labels_are_spanish() {
        assert_eq!(AppListScope::User.label(), "usuario");
        assert_eq!(AppListScope::System.label(), "sistema");
        assert_eq!(AppListScope::All.label(), "todas");
    }

    #[test]
    fn installed_bundle_id_reads_installing_line() {
        let text = "Copying 'app.ipa' to device... DONE.\nInstalling 'com.example.app'\nInstall: Uploading (42%)\rInstall: Complete\n";
        assert_eq!(
            installed_bundle_id(text).as_deref(),
            Some("com.example.app")
        );
        let text = "Upgrading 'com.example.app'\nUpgrade: Complete\n";
        assert_eq!(
            installed_bundle_id(text).as_deref(),
            Some("com.example.app")
        );
        assert!(installed_bundle_id("Install: Complete\n").is_none());
        assert!(installed_bundle_id("").is_none());
    }

    #[test]
    fn validate_bundle_id_rejects_empty_and_spaces() {
        assert!(validate_bundle_id("com.a.b").is_ok());
        assert!(validate_bundle_id("").is_err());
        assert!(validate_bundle_id("  ").is_err());
        assert!(validate_bundle_id("com.a b").is_err());
    }

    /// Construye un .ipa en memoria: con o sin
    /// `Payload/*.app/Info.plist`.
    fn ipa_zip_bytes(with_info_plist: bool) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            if with_info_plist {
                writer
                    .start_file("Payload/Test.app/Info.plist", options)
                    .unwrap();
                writer
                    .write_all(b"<?xml version=\"1.0\"?><plist></plist>")
                    .unwrap();
            }
            writer.start_file("other.txt", options).unwrap();
            writer.write_all(b"hola").unwrap();
            writer.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn validate_ipa_accepts_zip_with_info_plist() {
        let dir = std::env::temp_dir().join(format!("aleja-tool-test-ipa-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("app.ipa");
        std::fs::write(&path, ipa_zip_bytes(true)).unwrap();
        assert!(validate_ipa(&path).is_ok());
        // Sin Info.plist: no es un .ipa válido.
        let bad = dir.join("bad.ipa");
        std::fs::write(&bad, ipa_zip_bytes(false)).unwrap();
        assert!(validate_ipa(&bad).is_err());
        // Ni ZIP: tampoco.
        let not_zip = dir.join("not.ipa");
        std::fs::write(&not_zip, b"no es un zip").unwrap();
        assert!(validate_ipa(&not_zip).is_err());
        assert!(validate_ipa(&dir.join("falta.ipa")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
