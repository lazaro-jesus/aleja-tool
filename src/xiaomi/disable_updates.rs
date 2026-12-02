// xiaomi/disable_updates.rs — quitar (y restaurar) las
// actualizaciones del sistema Xiaomi por ADB.
//
// El método lo trajo Lachi (2026-12-02): suspender el
// paquete del actualizador de MIUI/HyperOS, negarle el
// app-op WRITE_SETTINGS y pararlo. No toca nada más: sin
// root, sin borrar datos, y reversible con unsuspend +
// appops allow. Si un comando falla (en algunas builds de
// HyperOS el suspend de un paquete del sistema puede estar
// protegido), se informa y se sigue con los demás, como en
// el módulo Samsung.
//
// Difiere del método Samsung (samsung/disable_updates.rs):
// allí se desinstala para el usuario 0 (`pm uninstall -k
// --user 0`) y se restaura con `pm install-existing`; aquí
// se suspende en vez de desinstalar, porque es lo que pide
// el método de Xiaomi. Y el criterio de éxito también es
// distinto: `pm` contesta "Success", pero `cmd` y `am` NO
// contestan igual en éxito:
// - `cmd package suspend` / `unsuspend` IMPRIMEN el estado
//   resultante: "Package <pkg> new suspended state: true"
//   (o false). No es salida vacía.
// - `cmd appops set` y `am force-stop` NO imprimen nada en
//   éxito (salida vacía).
// Un fallo real llega como Err del shell o como texto de
// error en la salida. Salidas reales verificadas contra el
// código AOSP (ver `cmd_succeeded` y
// `suspended_state_matches`): PackageManagerShellCommand
// .runSuspend, AppOpsService.Shell (set / parseUserPackageOp
// / strOpToOp / strModeToMode), ActivityManagerShellCommand
// .runForceStop y ShellCommand.exec (que vuelca cualquier
// excepción no capturada a stderr como "Security exception:
// ..." o "Exception occurred while dumping:" + stack trace;
// `adb shell` mezcla stderr en la salida que leemos).

use crate::adb::transport::AdbShell;

/// Paquete del actualizador del sistema de Xiaomi
/// (MIUI/HyperOS).
pub const XIAOMI_UPDATER_PACKAGE: &str = "com.android.updater";

/// Quita las actualizaciones del sistema: suspende el
/// actualizador (`cmd package suspend`), le niega el
/// app-op WRITE_SETTINGS (`cmd appops set ... deny`) y lo
/// para (`am force-stop`). Cada resultado queda en el log
/// (el paso o el error). Un comando que falla no para los
/// demás.
pub fn disable_xiaomi_system_updates(shell: &mut impl AdbShell, log: &mut dyn FnMut(&str)) {
    log("Desactivando las actualizaciones del sistema Xiaomi (suspend + appops + force-stop):");
    run_step(
        shell,
        log,
        "suspend",
        &format!("cmd package suspend {XIAOMI_UPDATER_PACKAGE}"),
        "suspender",
        Some(true),
    );
    run_step(
        shell,
        log,
        "appops",
        &format!("cmd appops set {XIAOMI_UPDATER_PACKAGE} WRITE_SETTINGS deny"),
        "negar WRITE_SETTINGS",
        None,
    );
    run_step(
        shell,
        log,
        "force-stop",
        &format!("am force-stop {XIAOMI_UPDATER_PACKAGE}"),
        "parar",
        None,
    );
}

/// Restaura las actualizaciones del sistema: quita la
/// suspensión (`cmd package unsuspend`) y vuelve a permitir
/// WRITE_SETTINGS (`cmd appops set ... allow`). Es el
/// deshacer de disable_xiaomi_system_updates. Igual que al
/// quitar: un comando que falla se informa sin parar el
/// otro. No se re-lanza el actualizador: al quitar la
/// suspensión el sistema lo vuelve a programar solo.
pub fn restore_xiaomi_system_updates(shell: &mut impl AdbShell, log: &mut dyn FnMut(&str)) {
    log("Restaurando las actualizaciones del sistema Xiaomi (unsuspend + appops allow):");
    run_step(
        shell,
        log,
        "unsuspend",
        &format!("cmd package unsuspend {XIAOMI_UPDATER_PACKAGE}"),
        "quitar la suspensión",
        Some(false),
    );
    run_step(
        shell,
        log,
        "appops",
        &format!("cmd appops set {XIAOMI_UPDATER_PACKAGE} WRITE_SETTINGS allow"),
        "permitir WRITE_SETTINGS",
        None,
    );
}

/// Un paso del quitar/restaurar: corre el comando y registra
/// el resultado. Un `cmd`/`am` que falla devuelve Err, o
/// devuelve Ok con texto de error; en ambos casos se informa
/// el fallo sin parar los demás pasos. `expected_suspended`
/// es Some solo en suspend/unsuspend: además del criterio
/// de palabras clave, el estado que el propio comando
/// imprime tiene que ser el pedido (ver
/// `suspended_state_matches`).
fn run_step(
    shell: &mut impl AdbShell,
    log: &mut dyn FnMut(&str),
    step: &str,
    command: &str,
    verb: &str,
    expected_suspended: Option<bool>,
) {
    match shell.shell(command) {
        Ok(output) => {
            let text = output.trim();
            if cmd_succeeded(text) && suspended_state_matches(text, expected_suspended) {
                if text.is_empty() {
                    log(&format!("{XIAOMI_UPDATER_PACKAGE}: {step} ok"));
                } else {
                    // Salida no vacía sin marca de error: se
                    // registra tal cual (el equipo dijo algo
                    // que no es un error) y cuenta como éxito.
                    log(&format!("{XIAOMI_UPDATER_PACKAGE}: {step} ok ({text})"));
                }
            } else {
                log(&format!(
                    "{XIAOMI_UPDATER_PACKAGE}: no se pudo {verb} ({text})"
                ));
            }
        }
        Err(error) => log(&format!(
            "{XIAOMI_UPDATER_PACKAGE}: no se pudo {verb} ({error})"
        )),
    }
}

/// Criterio de éxito de un `cmd`/`am`, verificado contra
/// las salidas REALES del código AOSP (no contra lo que
/// "suele" imprimir):
///
/// `cmd package suspend` / `unsuspend`
/// (PackageManagerShellCommand.runSuspend):
/// - Éxito: "Package <pkg> new suspended state: true"
///   (suspend) o "...: false" (unsuspend). NO es vacío.
/// - "Error: Unknown option: <opt>", "Error: package name
///   not specified" (contienen "error").
/// - Paquete inexistente o no suspendible: el catch imprime
///   `e.toString()`, p. ej.
///   "java.lang.IllegalArgumentException: Unknown package:
///   <pkg>" (contiene "exception" y "unknown"); un
///   RemoteException llega como "Remote exception: ..."
///   (contiene "exception").
/// - Un SecurityException (sin permiso SUSPEND_APPS) no lo
///   captura runSuspend: sube a ShellCommand.exec, que lo
///   vuelca a stderr como "Security exception: ..." + stack
///   trace (contiene "exception"); cualquier otra excepción
///   no capturada sale como "Exception occurred while
///   dumping:" + stack trace (contiene "exception").
/// - AGUJERO que las palabras clave NO cubren: si el
///   paquete no es suspendible, el sistema lo salta EN
///   SILENCIO (setPackagesSuspendedAsUser devuelve la lista
///   de paquetes no suspendidos y runSuspend ignora ese
///   retorno) y solo queda la línea de estado con el valor
///   contrario ("new suspended state: false" tras un
///   suspend). Eso lo cubre `suspended_state_matches`, no
///   esta lista.
///
/// `cmd appops set` (AppOpsService.Shell: set,
/// parseUserPackageOp, strOpToOp, strModeToMode):
/// - Éxito: salida VACÍA (no imprime nada).
/// - Todos los fallos de argumentos imprimen "Error: ..."
///   a stderr: "Error: Package name not specified.",
///   "Error: Operation not specified.", "Error: No UID for
///   <pkg> in user <id>" (paquete inexistente), "Error:
///   Mode not specified.", "Error: Mode <modo> is not
///   valid", "Error: <mensaje>" (op desconocida).
/// - Un fallo del propio setMode (SecurityException,
///   RemoteException) sube a ShellCommand.exec y sale como
///   "Security exception: ..."/"Exception occurred while
///   dumping:" (contienen "exception").
/// - Único silencio conocido: la rama --uid cuando el
///   paquete no existe devuelve -1 sin imprimir nada; NO
///   nos afecta (nuestro comando no usa --uid) y no se
///   puede detectar desde la salida.
///
/// `am force-stop` (ActivityManagerShellCommand
/// .runForceStop):
/// - Éxito: salida VACÍA.
/// - "Error: Unknown option: <opt>" (contiene "error");
///   RemoteException -> "Remote exception: ..." (contiene
///   "exception"); sin permiso FORCE_STOP_PACKAGES el
///   servicio lanza SecurityException("Permission Denial:
///   forceStopPackage() from pid=..., uid=...") y exec lo
///   vuelca como "Security exception: ..." (contiene
///   "exception"; ojo: "denial" NO está en la lista, lo
///   que la cubre es "exception").
/// - Silencios conocidos (sin salida, indistinguibles de
///   éxito desde el texto): paquete inexistente (el
///   servicio solo lo anota en logcat: "Invalid
///   packageName: ...") y paquete protegido
///   (isPackageStateProtected: "Ignoring request to force
///   stop protected package ..."). Para nuestro paquete
///   (existe) el segundo caso es el único riesgo y no se
///   puede detectar desde la salida; queda documentado.
///
/// "failed" cubre la frase "Failed to ..." que AOSP usa en
/// sus errores de shell (p. ej. runInstall: "Error: Failed
/// to parse APK file"); es defensiva para el caso de que
/// una versión o variante del fabricante de runSuspend
/// informe así un suspend fallido. Ninguna salida de éxito
/// verificada contiene ninguna de estas palabras.
fn cmd_succeeded(output: &str) -> bool {
    let lower = output.to_lowercase();
    !lower.contains("error")
        && !lower.contains("failure")
        && !lower.contains("failed")
        && !lower.contains("exception")
        && !lower.contains("no package")
        && !lower.contains("not found")
        && !lower.contains("denied")
        && !lower.contains("can't")
        && !lower.contains("cannot")
        && !lower.contains("unknown")
}

/// El suspend/unsuspend informa el estado resultante en la
/// propia salida ("Package <pkg> new suspended state:
/// true|false", PackageManagerShellCommand.runSuspend). Si
/// esa línea está presente, el estado tiene que ser el
/// pedido: un suspend que deja "new suspended state:
/// false" NO suspendió (paquete no suspendible, saltado en
/// silencio por el sistema) y es un fallo aunque no haya
/// ninguna marca de error; simétricamente, un unsuspend
/// que deja "new suspended state: true" tampoco quitó la
/// suspensión. Si la línea NO está (otras versiones o
/// variantes del fabricante no la imprimen), no hay nada
/// que comprobar aquí y decide solo `cmd_succeeded`.
/// `expected` es None en los pasos que no son
/// suspend/unsuspend (appops, force-stop).
fn suspended_state_matches(output: &str, expected: Option<bool>) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    let lower = output.to_lowercase();
    if !lower.contains("new suspended state:") {
        return true;
    }
    let want = if expected {
        "new suspended state: true"
    } else {
        "new suspended state: false"
    };
    lower.contains(want)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::bulk_channel::ChannelError;
    use std::time::Duration;

    /// Shell que graba los comandos y devuelve cadena vacía
    /// (éxito de `cmd`/`am`), salvo el comando que se le pida
    /// que falle (como Err) o que devuelva un "Error: ..."
    /// como Ok, que es lo que hace `cmd` de verdad cuando el
    /// paquete está protegido. `new_with_output` devuelve una
    /// salida exacta (p. ej. la línea de estado real de
    /// `cmd package suspend`) para un paso.
    struct RecordingShell {
        commands: std::cell::RefCell<Vec<String>>,
        fail_on: Option<&'static str>,
        fail_output_on: Option<&'static str>,
        output_on: Option<(&'static str, &'static str)>,
    }

    impl RecordingShell {
        fn new(fail_on: Option<&'static str>) -> Self {
            Self {
                commands: std::cell::RefCell::new(Vec::new()),
                fail_on,
                fail_output_on: None,
                output_on: None,
            }
        }

        fn new_failure_output(fail_output_on: Option<&'static str>) -> Self {
            Self {
                commands: std::cell::RefCell::new(Vec::new()),
                fail_on: None,
                fail_output_on,
                output_on: None,
            }
        }

        fn new_with_output(step: &'static str, output: &'static str) -> Self {
            Self {
                commands: std::cell::RefCell::new(Vec::new()),
                fail_on: None,
                fail_output_on: None,
                output_on: Some((step, output)),
            }
        }

        fn commands(&self) -> Vec<String> {
            self.commands.borrow().clone()
        }
    }

    impl AdbShell for RecordingShell {
        fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
            self.commands.borrow_mut().push(command.to_string());
            if let Some(step) = self.fail_on {
                if command.contains(step) {
                    return Err(ChannelError::Usb(format!("Error: {step} failed")));
                }
            }
            if let Some(step) = self.fail_output_on {
                if command.contains(step) {
                    return Ok(format!("Error: failed to run {step}"));
                }
            }
            if let Some((step, output)) = self.output_on {
                if command.contains(step) {
                    return Ok(output.to_string());
                }
            }
            Ok(String::new())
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
    fn disable_runs_the_three_xiaomi_commands() {
        let mut shell = RecordingShell::new(None);
        let mut lines = Vec::new();
        disable_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(
            shell.commands(),
            vec![
                "cmd package suspend com.android.updater".to_string(),
                "cmd appops set com.android.updater WRITE_SETTINGS deny".to_string(),
                "am force-stop com.android.updater".to_string(),
            ]
        );
        // Salida vacía en éxito: cada paso se registra como ok.
        assert!(lines.iter().any(|line| line.contains("suspend ok")));
        assert!(lines.iter().any(|line| line.contains("appops ok")));
        assert!(lines.iter().any(|line| line.contains("force-stop ok")));
        assert!(lines
            .iter()
            .all(|line| !line.contains("no se pudo")));
    }

    #[test]
    fn restore_runs_unsuspend_and_appops_allow() {
        let mut shell = RecordingShell::new(None);
        let mut lines = Vec::new();
        restore_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(
            shell.commands(),
            vec![
                "cmd package unsuspend com.android.updater".to_string(),
                "cmd appops set com.android.updater WRITE_SETTINGS allow".to_string(),
            ]
        );
        assert!(lines.iter().any(|line| line.contains("unsuspend ok")));
        assert!(lines.iter().any(|line| line.contains("appops ok")));
        assert!(lines
            .iter()
            .all(|line| !line.contains("no se pudo")));
    }

    #[test]
    fn a_failed_step_does_not_stop_the_others() {
        let mut shell = RecordingShell::new(Some("suspend"));
        let mut lines = Vec::new();
        disable_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(shell.commands().len(), 3);
        assert!(lines
            .iter()
            .any(|line| line.contains("no se pudo suspender")));
        assert!(lines.iter().any(|line| line.contains("appops ok")));
        assert!(lines.iter().any(|line| line.contains("force-stop ok")));
    }

    #[test]
    fn an_error_output_step_is_reported_as_failure() {
        let mut shell = RecordingShell::new_failure_output(Some("suspend"));
        let mut lines = Vec::new();
        disable_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(shell.commands().len(), 3);
        assert!(lines.iter().any(|line| line.contains("no se pudo suspender")
            && line.contains("Error: failed to run suspend")));
        assert!(lines.iter().any(|line| line.contains("appops ok")));
        assert!(lines.iter().any(|line| line.contains("force-stop ok")));
    }

    #[test]
    fn an_error_output_on_restore_is_reported_as_failure() {
        let mut shell = RecordingShell::new_failure_output(Some("unsuspend"));
        let mut lines = Vec::new();
        restore_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(shell.commands().len(), 2);
        assert!(lines.iter().any(|line| line.contains("no se pudo quitar la suspensión")
            && line.contains("Error: failed to run unsuspend")));
        assert!(lines.iter().any(|line| line.contains("appops ok")));
    }

    #[test]
    fn cmd_success_criterion_empty_ok_error_not() {
        // Vacío: éxito (lo normal en `cmd appops set` y
        // `am force-stop`, que no imprimen nada en éxito).
        assert!(cmd_succeeded(""));
        assert!(cmd_succeeded("   \n"));
        // La línea de estado real de `cmd package suspend` /
        // `unsuspend` (PackageManagerShellCommand.runSuspend):
        // éxito en sí, sin marca de error.
        assert!(cmd_succeeded(
            "Package com.android.updater new suspended state: true"
        ));
        assert!(cmd_succeeded(
            "Package com.android.updater new suspended state: false"
        ));
        // Textos de error reales de AOSP (ver el doc de
        // `cmd_succeeded`): fallo.
        assert!(!cmd_succeeded("Error: failed to suspend"));
        assert!(!cmd_succeeded("Error: Unknown option: --foo"));
        assert!(!cmd_succeeded("Error: package name not specified"));
        assert!(!cmd_succeeded(
            "java.lang.IllegalArgumentException: Unknown package: com.android.updater"
        ));
        assert!(!cmd_succeeded(
            "java.lang.SecurityException: Cannot suspend package"
        ));
        assert!(!cmd_succeeded("Failure [suspend failed]"));
        assert!(!cmd_succeeded("Failed to suspend package: com.android.updater"));
        assert!(!cmd_succeeded("Error: No UID for com.android.updater in user 0"));
        assert!(!cmd_succeeded("Error: Mode foo is not valid"));
        assert!(!cmd_succeeded("Error: Package name not specified."));
        assert!(!cmd_succeeded("Remote exception: android.os.RemoteException"));
        assert!(!cmd_succeeded("Security exception: Permission Denial: forceStopPackage() from pid=123, uid=2000"));
        assert!(!cmd_succeeded("Exception occurred while dumping:"));
        // Salida no vacía sin marca de error: éxito (se
        // registra tal cual en el log).
        assert!(cmd_succeeded("Package suspended"));
    }

    #[test]
    fn suspended_state_matches_expected_states() {
        // Suspend: la línea tiene que decir true; unsuspend,
        // false. Sin línea no hay nada que comprobar.
        assert!(suspended_state_matches(
            "Package com.android.updater new suspended state: true",
            Some(true)
        ));
        assert!(!suspended_state_matches(
            "Package com.android.updater new suspended state: false",
            Some(true)
        ));
        assert!(suspended_state_matches(
            "Package com.android.updater new suspended state: false",
            Some(false)
        ));
        assert!(!suspended_state_matches(
            "Package com.android.updater new suspended state: true",
            Some(false)
        ));
        assert!(suspended_state_matches("", Some(true)));
        assert!(suspended_state_matches("", Some(false)));
        assert!(suspended_state_matches("anything", None));
        assert!(suspended_state_matches(
            "Package com.android.updater new suspended state: false",
            None
        ));
    }

    #[test]
    fn suspend_leaving_state_false_is_reported_as_failure() {
        // El caso que las palabras clave no cubren: el
        // sistema salta en silencio un paquete no
        // suspendible y solo queda la línea de estado en
        // false. Tiene que contar como fallo y no parar
        // los demás pasos.
        let mut shell = RecordingShell::new_with_output(
            "suspend",
            "Package com.android.updater new suspended state: false",
        );
        let mut lines = Vec::new();
        disable_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(shell.commands().len(), 3);
        assert!(lines.iter().any(|line| line.contains("no se pudo suspender")
            && line.contains("new suspended state: false")));
        assert!(lines.iter().any(|line| line.contains("appops ok")));
        assert!(lines.iter().any(|line| line.contains("force-stop ok")));
    }

    #[test]
    fn unsuspend_leaving_state_true_is_reported_as_failure() {
        let mut shell = RecordingShell::new_with_output(
            "unsuspend",
            "Package com.android.updater new suspended state: true",
        );
        let mut lines = Vec::new();
        restore_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(shell.commands().len(), 2);
        assert!(lines.iter().any(|line| line.contains("no se pudo quitar la suspensión")
            && line.contains("new suspended state: true")));
        assert!(lines.iter().any(|line| line.contains("appops ok")));
    }

    #[test]
    fn suspend_with_matching_state_line_is_ok() {
        let mut shell = RecordingShell::new_with_output(
            "suspend",
            "Package com.android.updater new suspended state: true",
        );
        let mut lines = Vec::new();
        disable_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert!(lines.iter().any(|line| line.contains("suspend ok")
            && line.contains("new suspended state: true")));
        assert!(lines
            .iter()
            .all(|line| !line.contains("no se pudo")));
    }

    #[test]
    fn unsuspend_with_matching_state_line_is_ok() {
        let mut shell = RecordingShell::new_with_output(
            "unsuspend",
            "Package com.android.updater new suspended state: false",
        );
        let mut lines = Vec::new();
        restore_xiaomi_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert!(lines.iter().any(|line| line.contains("unsuspend ok")
            && line.contains("new suspended state: false")));
        assert!(lines
            .iter()
            .all(|line| !line.contains("no se pudo")));
    }
}
