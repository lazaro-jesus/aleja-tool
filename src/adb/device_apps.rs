// device_apps.rs — apps instaladas en el equipo por ADB:
// listar (`pm list packages -f`), backup de los APK
// (`pm path` + `adb pull`) y desinstalación
// (`adb uninstall` o `pm uninstall --user 0` para las apps
// del sistema).
//
// El backup solo baja los APK (base + splits): nunca los
// datos de usuario. La desinstalación es por app, explícita
// y confirmada por quien llama (GUI: ventana modal;
// consola: pregunta sí/no); no hay "desinstalar todas".
// Las apps del sistema no se borran del firmware: `pm
// uninstall --user 0` solo las quita para el usuario 0
// (mismo precedente que samsung/disable_updates.rs) y se
// pueden restaurar con `pm install-existing`.

use std::path::{Path, PathBuf};

use crate::adb::cli;
use crate::adb::transport::AdbShell;
use crate::core::bulk_channel::ChannelError;

/// Una app instalada, con sus rutas APK conocidas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceApp {
    /// Nombre del paquete (p. ej. com.example.app).
    pub package: String,
    /// Rutas APK conocidas: la primera es la base; `pm list
    /// packages -f` a veces repite el paquete con sus
    /// splits, y `pm path` devuelve base + splits.
    pub apk_paths: Vec<String>,
    /// App del sistema (ruta bajo /system/, /product/,
    /// /vendor/, /odm/, /oem/ o /apex/) o de terceros
    /// (bajo /data/).
    pub system: bool,
}

impl DeviceApp {
    /// Ruta del APK base (la primera conocida).
    pub fn apk_path(&self) -> &str {
        self.apk_paths.first().map(String::as_str).unwrap_or("")
    }

    /// Etiqueta del tipo para la lista y los mensajes.
    pub fn kind_label(&self) -> &'static str {
        if self.system {
            "sistema"
        } else {
            "terceros"
        }
    }

    /// Cómo se desinstala esta app (lo que se muestra en la
    /// confirmación): las de terceros con `adb uninstall`;
    /// las del sistema solo para el usuario 0.
    pub fn uninstall_method_label(&self) -> &'static str {
        if self.system {
            "pm uninstall --user 0 (solo para el usuario 0: la app sigue en el firmware)"
        } else {
            "adb uninstall"
        }
    }
}

/// ¿La ruta de un APK es de una app del sistema? Las de
/// terceros viven bajo /data/app/; las del sistema bajo
/// /system/, /product/, /vendor/, /odm/, /oem/ o /apex/.
/// Una ruta desconocida se trata como de terceros (nunca se
/// clasifica como sistema lo que no se reconoce).
pub fn path_is_system_apk(path: &str) -> bool {
    [
        "/system/",
        "/product/",
        "/vendor/",
        "/odm/",
        "/oem/",
        "/apex/",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
}

/// ¿El nombre de paquete es válido para interpolarlo en un
/// comando `pm`? Solo letras, dígitos, '.' y '_', sin ".."
/// ni '.' al principio o al final: los nombres salen del
/// equipo, pero nunca se confía en ellos para la shell.
pub fn is_valid_package_name(package: &str) -> bool {
    !package.is_empty()
        && !package.starts_with('.')
        && !package.ends_with('.')
        && !package.contains("..")
        && package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

/// Parseo defensivo de `pm list packages -f`:
///
/// ```text
/// package:/data/app/com.example.app-1/base.apk=com.example.app
/// package:/system/app/Settings/Settings.apk=com.android.settings
/// ```
///
/// Se ignoran las líneas vacías y las que no traen
/// `package:<ruta>=<paquete>`. Si el paquete se repite (sus
/// splits), las rutas se acumulan en el mismo DeviceApp
/// (la primera es la base). Nunca se inventa una app.
pub fn parse_pm_list_packages(output: &str) -> Vec<DeviceApp> {
    let mut apps: Vec<DeviceApp> = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("package:") else {
            continue;
        };
        let Some((path, package)) = rest.split_once('=') else {
            continue;
        };
        let path = path.trim();
        let package = package.trim();
        if path.is_empty() || package.is_empty() {
            continue;
        }
        match apps.iter_mut().find(|app| app.package == package) {
            Some(app) => {
                if !app.apk_paths.iter().any(|known| known == path) {
                    app.apk_paths.push(path.to_string());
                }
            }
            None => apps.push(DeviceApp {
                package: package.to_string(),
                apk_paths: vec![path.to_string()],
                system: path_is_system_apk(path),
            }),
        }
    }
    apps
}

/// Parseo defensivo de `pm path <paquete>` (base + splits):
///
/// ```text
/// package:/data/app/com.example.app-1/base.apk
/// package:/data/app/com.example.app-1/split_config.arm64_v8a.apk
/// ```
///
/// Solo se recogen las líneas `package:<ruta>` con ruta no
/// vacía; lo demás se ignora.
pub fn parse_pm_path(output: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        let Some(path) = line.strip_prefix("package:") else {
            continue;
        };
        let path = path.trim();
        if !path.is_empty() && !paths.iter().any(|known| known == path) {
            paths.push(path.to_string());
        }
    }
    paths
}

/// Lista las apps instaladas con `pm list packages -f`.
/// Devuelve la lista (vacía si el equipo no trae ninguna,
/// que no debería pasar). El equipo se resuelve por la
/// shell que se pasa (serie explícita, nunca por defecto).
pub fn list_apps(
    shell: &mut impl AdbShell,
    log: &mut dyn FnMut(&str),
) -> Result<Vec<DeviceApp>, ChannelError> {
    let output = shell.shell("pm list packages -f")?;
    let apps = parse_pm_list_packages(&output);
    log(&format!("Apps instaladas: {}", apps.len()));
    Ok(apps)
}

/// Todas las rutas APK de una app (`pm path <paquete>`:
/// base + splits). Error si el paquete no es válido o si
/// el equipo no devuelve ninguna ruta (paquete no
/// instalado).
pub fn app_apk_paths(
    shell: &mut impl AdbShell,
    package: &str,
) -> Result<Vec<String>, ChannelError> {
    if !is_valid_package_name(package) {
        return Err(ChannelError::Protocol(format!(
            "nombre de paquete no válido: {package}"
        )));
    }
    let output = shell.shell(&format!("pm path {package}"))?;
    let paths = parse_pm_path(&output);
    if paths.is_empty() {
        return Err(ChannelError::NotFound(format!(
            "pm path no devolvió ningún APK para {package}"
        )));
    }
    Ok(paths)
}

/// Un fichero del plan de backup: la ruta remota en el
/// equipo y su destino local.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupFile {
    /// Ruta del APK en el equipo.
    pub remote: String,
    /// Destino local (carpeta + nombre del APK).
    pub local: PathBuf,
}

/// Carpeta de backup por defecto, junto al .exe (mismo
/// patrón que apk_manager::store_path): `app-backups/
/// <serial>/<paquete>/`. Sin .exe legible, el directorio
/// actual.
pub fn default_backup_dir(serial: &str, package: &str) -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok());
    match base {
        Some(dir) => dir.join("app-backups").join(serial).join(package),
        None => PathBuf::from("app-backups").join(serial).join(package),
    }
}

/// Plan de backup: cada APK remoto baja a la carpeta de
/// destino con su propio nombre (base.apk, split_....apk).
/// Las rutas sin nombre de fichero se saltan (no se
/// inventa un destino).
pub fn backup_plan(apk_paths: &[String], dest_dir: &Path) -> Vec<BackupFile> {
    apk_paths
        .iter()
        .filter_map(|remote| {
            let name = Path::new(remote).file_name()?.to_str()?;
            Some(BackupFile {
                remote: remote.clone(),
                local: dest_dir.join(name),
            })
        })
        .collect()
}

/// Backup de una app: resuelve sus APK con `pm path`
/// (base + splits) y baja cada uno con `adb pull` a la
/// carpeta de destino. En dry-run solo registra el plan
/// (qué bajaría y adónde), sin copiar nada ni crear la
/// carpeta. Devuelve cuántos APK bajó (o bajaría).
/// `adb` es None solo en dry-run (sin dry-run hace falta
/// adb.exe para el pull).
pub fn backup_app(
    adb: Option<&Path>,
    shell: &mut impl AdbShell,
    serial: &str,
    app: &DeviceApp,
    dest_dir: &Path,
    dry_run: bool,
    log: &mut dyn FnMut(&str),
) -> Result<usize, ChannelError> {
    let paths = app_apk_paths(shell, &app.package)?;
    let plan = backup_plan(&paths, dest_dir);
    if plan.is_empty() {
        return Err(ChannelError::Protocol(format!(
            "sin APK que bajar para {}",
            app.package
        )));
    }
    if dry_run {
        log(&format!(
            "dry-run: backup de {} ({} APK) a {}:",
            app.package,
            plan.len(),
            dest_dir.display()
        ));
        for file in &plan {
            log(&format!("  {} -> {}", file.remote, file.local.display()));
        }
        return Ok(plan.len());
    }
    let Some(adb) = adb else {
        return Err(ChannelError::NotFound(
            "backup sin adb.exe: no hay adb incluido ni instalado".to_string(),
        ));
    };
    std::fs::create_dir_all(dest_dir).map_err(|error| {
        ChannelError::Usb(format!(
            "no se pudo crear {}: {error}",
            dest_dir.display()
        ))
    })?;
    let mut pulled = 0;
    for file in &plan {
        log(&format!(
            "Bajando {} -> {} ...",
            file.remote,
            file.local.display()
        ));
        cli::pull(adb, serial, &file.remote, &file.local)?;
        pulled += 1;
    }
    log(&format!(
        "Backup de {} terminado: {pulled} APK en {}.",
        app.package,
        dest_dir.display()
    ));
    Ok(pulled)
}

/// La salida de `pm uninstall` en caso de éxito es
/// "Success"; en caso de fallo es "Failure [...]" pero
/// sigue llegando como Ok. Solo el prefijo "Success"
/// cuenta como éxito (mismo patrón que
/// samsung/disable_updates.rs).
fn pm_uninstall_succeeded(output: &str) -> bool {
    output.trim_start().starts_with("Success")
}

/// Desinstala una app. Terceros: `adb uninstall [-k]
/// <paquete>`; sistema: `pm uninstall [-k] --user 0
/// <paquete>` por shell (solo para el usuario 0, la app
/// sigue en el firmware). En dry-run solo registra el
/// comando que se ejecutaría, sin tocar el equipo.
/// `adb` es None solo en dry-run (sin dry-run hace falta
/// adb.exe para el uninstall de terceros).
pub fn uninstall_app(
    adb: Option<&Path>,
    shell: &mut impl AdbShell,
    serial: &str,
    app: &DeviceApp,
    keep_data: bool,
    dry_run: bool,
    log: &mut dyn FnMut(&str),
) -> Result<(), ChannelError> {
    if !is_valid_package_name(&app.package) {
        return Err(ChannelError::Protocol(format!(
            "nombre de paquete no válido: {}",
            app.package
        )));
    }
    let keep = if keep_data { " -k" } else { "" };
    if app.system {
        let command = format!("pm uninstall{keep} --user 0 {}", app.package);
        if dry_run {
            log(&format!("dry-run: adb -s {serial} shell {command}"));
            log("dry-run: la app del sistema solo se quitaría para el usuario 0.");
            return Ok(());
        }
        log(&format!(
            "Desinstalando {} para el usuario 0 (app del sistema, sigue en el firmware)...",
            app.package
        ));
        let output = shell.shell(&command)?;
        let text = output.trim();
        if pm_uninstall_succeeded(text) {
            log(&format!("{}: {text}", app.package));
            Ok(())
        } else {
            Err(ChannelError::Protocol(format!(
                "{}: no se pudo desinstalar ({text})",
                app.package
            )))
        }
    } else {
        if dry_run {
            log(&format!(
                "dry-run: adb -s {serial} uninstall{keep} {}",
                app.package
            ));
            return Ok(());
        }
        let Some(adb) = adb else {
            return Err(ChannelError::NotFound(
                "desinstalar sin adb.exe: no hay adb incluido ni instalado".to_string(),
            ));
        };
        log(&format!("Desinstalando {} ...", app.package));
        cli::uninstall(adb, serial, &app.package, keep_data)?;
        log(&format!("{}: desinstalada.", app.package));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::bulk_channel::ChannelError;
    use std::time::Duration;

    /// Shell que devuelve una salida fija por comando (por
    /// prefijo) y graba los comandos recibidos.
    struct FixedShell {
        list_output: String,
        path_output: String,
        commands: std::cell::RefCell<Vec<String>>,
    }

    impl FixedShell {
        fn new(list_output: &str, path_output: &str) -> Self {
            Self {
                list_output: list_output.to_string(),
                path_output: path_output.to_string(),
                commands: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn commands(&self) -> Vec<String> {
            self.commands.borrow().clone()
        }
    }

    impl AdbShell for FixedShell {
        fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
            self.commands.borrow_mut().push(command.to_string());
            if command.starts_with("pm list packages") {
                Ok(self.list_output.clone())
            } else if command.starts_with("pm path ") {
                Ok(self.path_output.clone())
            } else if command.contains("pm uninstall") {
                Ok("Success".to_string())
            } else {
                Ok(String::new())
            }
        }

        fn shell_with_timeout(
            &mut self,
            command: &str,
            _timeout: Duration,
        ) -> Result<String, ChannelError> {
            self.shell(command)
        }
    }

    #[test]
    fn parse_list_packages_typical() {
        let output = "package:/data/app/com.example.app-1/base.apk=com.example.app\n\
                      package:/system/app/Settings/Settings.apk=com.android.settings\n";
        let apps = parse_pm_list_packages(output);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].package, "com.example.app");
        assert_eq!(
            apps[0].apk_paths,
            vec!["/data/app/com.example.app-1/base.apk".to_string()]
        );
        assert!(!apps[0].system);
        assert_eq!(apps[0].kind_label(), "terceros");
        assert_eq!(apps[1].package, "com.android.settings");
        assert!(apps[1].system);
        assert_eq!(apps[1].kind_label(), "sistema");
    }

    #[test]
    fn parse_list_packages_ignores_weird_lines() {
        let output = "\n\
                      package:/data/app/com.example.app-1/base.apk=com.example.app\n\
                      package:sin-igual\n\
                      package:=com.empty.path\n\
                      package:/data/app/x/base.apk=\n\
                      not-a-package-line\n\
                      package:  /data/app/com.other-2/base.apk  =  com.other  \n";
        let apps = parse_pm_list_packages(output);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].package, "com.example.app");
        // Espacios alrededor de la ruta y el paquete se recortan.
        assert_eq!(apps[1].package, "com.other");
        assert_eq!(
            apps[1].apk_paths,
            vec!["/data/app/com.other-2/base.apk".to_string()]
        );
    }

    #[test]
    fn parse_list_packages_merges_split_lines_for_the_same_package() {
        // Algunos equipos repiten el paquete con sus splits
        // en el listado: las rutas se acumulan, no se duplica
        // la app.
        let output = "package:/data/app/com.example.app-1/base.apk=com.example.app\n\
                      package:/data/app/com.example.app-1/split_config.arm64_v8a.apk=com.example.app\n\
                      package:/data/app/com.example.app-1/split_config.xxhdpi.apk=com.example.app\n";
        let apps = parse_pm_list_packages(output);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].apk_paths.len(), 3);
        assert_eq!(apps[0].apk_path(), "/data/app/com.example.app-1/base.apk");
    }

    #[test]
    fn parse_list_packages_empty() {
        assert!(parse_pm_list_packages("").is_empty());
        assert!(parse_pm_list_packages("package:sin-igual\n").is_empty());
    }

    #[test]
    fn system_detection_uses_known_prefixes_only() {
        for path in [
            "/system/app/X/X.apk",
            "/system/priv-app/X/X.apk",
            "/product/app/X/X.apk",
            "/vendor/app/X/X.apk",
            "/odm/app/X/X.apk",
            "/oem/app/X/X.apk",
            "/apex/com.android.foo/X.apk",
        ] {
            assert!(path_is_system_apk(path), "{path} debería ser sistema");
        }
        for path in [
            "/data/app/com.example.app-1/base.apk",
            "/data/user/0/com.example.app/base.apk",
            "/mnt/expand/abc/app/com.example.app-1/base.apk",
            "relative/path.apk",
            "",
        ] {
            assert!(!path_is_system_apk(path), "{path} no debería ser sistema");
        }
    }

    #[test]
    fn parse_pm_path_collects_base_and_splits() {
        let output = "package:/data/app/com.example.app-1/base.apk\n\
                      package:/data/app/com.example.app-1/split_config.arm64_v8a.apk\n\
                      package:/data/app/com.example.app-1/split_config.xxhdpi.apk\n";
        assert_eq!(
            parse_pm_path(output),
            vec![
                "/data/app/com.example.app-1/base.apk".to_string(),
                "/data/app/com.example.app-1/split_config.arm64_v8a.apk".to_string(),
                "/data/app/com.example.app-1/split_config.xxhdpi.apk".to_string(),
            ]
        );
    }

    #[test]
    fn parse_pm_path_ignores_weird_lines_and_duplicates() {
        let output = "package:/data/app/x/base.apk\n\
                      \n\
                      something else\n\
                      package:\n\
                      package:/data/app/x/base.apk\n\
                      package:/data/app/x/split_a.apk\n";
        assert_eq!(
            parse_pm_path(output),
            vec![
                "/data/app/x/base.apk".to_string(),
                "/data/app/x/split_a.apk".to_string(),
            ]
        );
    }

    #[test]
    fn valid_package_names() {
        assert!(is_valid_package_name("com.example.app"));
        assert!(is_valid_package_name("com.sec.android.soagent"));
        assert!(is_valid_package_name("com.example_app1"));
        assert!(!is_valid_package_name(""));
        assert!(!is_valid_package_name("com.example app"));
        assert!(!is_valid_package_name("com.example;rm -rf"));
        assert!(!is_valid_package_name("com.example.app|cat"));
        assert!(!is_valid_package_name(".com.example"));
        assert!(!is_valid_package_name("com.example."));
        assert!(!is_valid_package_name("com..example"));
        assert!(!is_valid_package_name("com/example"));
    }

    #[test]
    fn list_apps_runs_pm_list_and_parses() {
        let mut shell = FixedShell::new(
            "package:/data/app/a-1/base.apk=com.a\npackage:/system/app/B/B.apk=com.b\n",
            "",
        );
        let mut lines = Vec::new();
        let apps = list_apps(&mut shell, &mut |line| lines.push(line.to_string()))
            .expect("listar no debería fallar");
        assert_eq!(shell.commands(), vec!["pm list packages -f".to_string()]);
        assert_eq!(apps.len(), 2);
        assert!(lines.iter().any(|line| line.contains("Apps instaladas: 2")));
    }

    #[test]
    fn app_apk_paths_rejects_invalid_package_and_empty_output() {
        let mut shell = FixedShell::new("", "");
        assert!(app_apk_paths(&mut shell, "com.bad;name").is_err());
        let error = app_apk_paths(&mut shell, "com.missing")
            .unwrap_err()
            .to_string();
        assert!(error.contains("ningún APK"));
    }

    #[test]
    fn default_backup_dir_is_app_backups_by_serial_and_package() {
        let dir = default_backup_dir("R28M326Z4AB", "com.example.app");
        assert!(dir.ends_with("app-backups/R28M326Z4AB/com.example.app")
            || dir.ends_with("app-backups\\R28M326Z4AB\\com.example.app"));
    }

    #[test]
    fn backup_plan_keeps_remote_names_in_the_dest_dir() {
        let dest = Path::new("app-backups/R28/com.example.app");
        let plan = backup_plan(
            &[
                "/data/app/com.example.app-1/base.apk".to_string(),
                "/data/app/com.example.app-1/split_config.xxhdpi.apk".to_string(),
            ],
            dest,
        );
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].remote, "/data/app/com.example.app-1/base.apk");
        assert_eq!(plan[0].local, dest.join("base.apk"));
        assert_eq!(plan[1].local, dest.join("split_config.xxhdpi.apk"));
    }

    #[test]
    fn backup_plan_skips_paths_without_a_file_name() {
        let dest = Path::new("dest");
        let plan = backup_plan(&["/data/app/x/".to_string()], dest);
        assert!(plan.is_empty());
    }

    #[test]
    fn backup_app_dry_run_only_logs_the_plan() {
        let mut shell = FixedShell::new(
            "",
            "package:/data/app/com.example.app-1/base.apk\n\
             package:/data/app/com.example.app-1/split_config.xxhdpi.apk\n",
        );
        let app = DeviceApp {
            package: "com.example.app".to_string(),
            apk_paths: vec!["/data/app/com.example.app-1/base.apk".to_string()],
            system: false,
        };
        let mut lines = Vec::new();
        let dest = Path::new("app-backups/R28/com.example.app");
        let pulled = backup_app(
            None,
            &mut shell,
            "R28",
            &app,
            dest,
            true,
            &mut |line| lines.push(line.to_string()),
        )
        .expect("dry-run no debería fallar");
        assert_eq!(pulled, 2);
        assert!(lines.iter().any(|line| line.contains("dry-run: backup de com.example.app")));
        assert!(lines.iter().any(|line| line.contains("base.apk")));
        assert!(lines
            .iter()
            .any(|line| line.contains("split_config.xxhdpi.apk")));
        // En dry-run no se crea la carpeta.
        assert!(!dest.exists());
    }

    #[test]
    fn uninstall_system_app_uses_pm_user0_with_keep_data() {
        let mut shell = FixedShell::new("", "");
        let app = DeviceApp {
            package: "com.sec.android.soagent".to_string(),
            apk_paths: vec!["/system/app/SoAgent/SoAgent.apk".to_string()],
            system: true,
        };
        let mut lines = Vec::new();
        uninstall_app(
            None,
            &mut shell,
            "R28",
            &app,
            true,
            false,
            &mut |line| lines.push(line.to_string()),
        )
        .expect("desinstalar por usuario 0 no debería fallar");
        assert_eq!(
            shell.commands(),
            vec!["pm uninstall -k --user 0 com.sec.android.soagent".to_string()]
        );
        assert!(lines
            .iter()
            .any(|line| line.contains("usuario 0")));
    }

    #[test]
    fn uninstall_system_app_without_keep_data_omits_k() {
        let mut shell = FixedShell::new("", "");
        let app = DeviceApp {
            package: "com.sec.android.soagent".to_string(),
            apk_paths: vec!["/system/app/SoAgent/SoAgent.apk".to_string()],
            system: true,
        };
        let mut lines = Vec::new();
        uninstall_app(
            None,
            &mut shell,
            "R28",
            &app,
            false,
            false,
            &mut |line| lines.push(line.to_string()),
        )
        .expect("desinstalar por usuario 0 no debería fallar");
        assert_eq!(
            shell.commands(),
            vec!["pm uninstall --user 0 com.sec.android.soagent".to_string()]
        );
    }

    #[test]
    fn uninstall_dry_run_only_logs_the_command() {
        let mut shell = FixedShell::new("", "");
        let third_party = DeviceApp {
            package: "com.example.app".to_string(),
            apk_paths: vec!["/data/app/com.example.app-1/base.apk".to_string()],
            system: false,
        };
        let mut lines = Vec::new();
        uninstall_app(
            None,
            &mut shell,
            "R28",
            &third_party,
            true,
            true,
            &mut |line| lines.push(line.to_string()),
        )
        .expect("dry-run no debería fallar");
        assert!(shell.commands().is_empty());
        assert!(lines
            .iter()
            .any(|line| line.contains("dry-run: adb -s R28 uninstall -k com.example.app")));
        let system = DeviceApp {
            package: "com.sec.android.soagent".to_string(),
            apk_paths: vec!["/system/app/SoAgent/SoAgent.apk".to_string()],
            system: true,
        };
        let mut lines = Vec::new();
        uninstall_app(
            None,
            &mut shell,
            "R28",
            &system,
            false,
            true,
            &mut |line| lines.push(line.to_string()),
        )
        .expect("dry-run no debería fallar");
        assert!(shell.commands().is_empty());
        assert!(lines.iter().any(|line| line
            .contains("dry-run: adb -s R28 shell pm uninstall --user 0 com.sec.android.soagent")));
    }

    #[test]
    fn uninstall_rejects_an_invalid_package_name() {
        let mut shell = FixedShell::new("", "");
        let app = DeviceApp {
            package: "com.bad;name".to_string(),
            apk_paths: vec![],
            system: false,
        };
        let mut lines = Vec::new();
        assert!(uninstall_app(None, &mut shell, "R28", &app, false, false, &mut |line| {
            lines.push(line.to_string())
        })
        .is_err());
        assert!(shell.commands().is_empty());
    }

    #[test]
    fn pm_uninstall_succeeded_needs_the_success_prefix() {
        assert!(pm_uninstall_succeeded("Success"));
        assert!(pm_uninstall_succeeded("  Success\n"));
        assert!(!pm_uninstall_succeeded("Failure [not installed for 0]"));
        assert!(!pm_uninstall_succeeded(""));
        // Prefijo, como en disable_updates.rs: la salida real
        // es "Success" a secas; "Successful..." también
        // contaría, pero `pm` nunca la emite.
        assert!(pm_uninstall_succeeded("Successful uninstall"));
    }
}
