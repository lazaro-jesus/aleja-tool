// samsung/disable_updates.rs — quitar (y restaurar) las
// actualizaciones del sistema Samsung por ADB.
//
// El método lo trajo Lachi (samsung_disable_update_0_zj7p.txt):
// desinstalar para el usuario 0 los dos paquetes del sistema de
// actualizaciones, con -k (se conservan sus datos). No toca
// nada más: sin root, sin borrar datos, y reversible con
// `pm install-existing` (los paquetes del sistema siguen en el
// firmware, solo se desinstalan para el usuario 0). Si un
// paquete no existe en ese equipo (otra One UI), su comando
// falla y se informa, sin parar el otro.

use crate::adb::transport::AdbShell;

/// Paquetes del sistema de actualizaciones de Samsung: el agente
/// de actualización (soagent) y el servicio OTA (wssyncmldm).
pub const DISABLE_UPDATES_PACKAGES: [&str; 2] =
    ["com.sec.android.soagent", "com.wssyncmldm"];

/// Quita las actualizaciones del sistema: `pm uninstall -k
/// --user 0 <paquete>` por cada paquete. Cada resultado queda en
/// el log (la salida del equipo o el error). Un `pm` que falla
/// devuelve Ok("Failure ...") en vez de Err, así que la salida
/// se comprueba: solo "Success" cuenta como desinstalado.
pub fn disable_system_updates(shell: &mut impl AdbShell, log: &mut dyn FnMut(&str)) {
    log("Desactivando las actualizaciones del sistema Samsung (pm uninstall -k --user 0):");
    for package in DISABLE_UPDATES_PACKAGES {
        match shell.shell(&format!("pm uninstall -k --user 0 {package}")) {
            Ok(output) => {
                let text = output.trim();
                if pm_output_succeeded(text) {
                    log(&format!("{package}: {text}"));
                } else {
                    log(&format!("{package}: no se pudo desinstalar ({text})"));
                }
            }
            Err(error) => log(&format!("{package}: no se pudo desinstalar ({error})")),
        }
    }
}

/// Restaura las actualizaciones del sistema: `pm
/// install-existing --user 0 <paquete>` por cada paquete. Es el
/// deshacer de disable_system_updates. Igual que al quitar: un
/// `pm` que falla devuelve Ok("Failure ..."), así que solo
/// "Success" cuenta como restaurado.
pub fn restore_system_updates(shell: &mut impl AdbShell, log: &mut dyn FnMut(&str)) {
    log("Restaurando las actualizaciones del sistema Samsung (pm install-existing --user 0):");
    for package in DISABLE_UPDATES_PACKAGES {
        match shell.shell(&format!("pm install-existing --user 0 {package}")) {
            Ok(output) => {
                let text = output.trim();
                if pm_output_succeeded(text) {
                    log(&format!("{package}: {text}"));
                } else {
                    log(&format!("{package}: no se pudo restaurar ({text})"));
                }
            }
            Err(error) => log(&format!("{package}: no se pudo restaurar ({error})")),
        }
    }
}

/// La salida de `pm` en caso de éxito es "Success"; en caso de
/// fallo es "Failure [...]" pero sigue llegando como Ok. Solo
/// el prefijo "Success" (tras quitar espacios) cuenta como éxito.
fn pm_output_succeeded(output: &str) -> bool {
    output.trim_start().starts_with("Success")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::bulk_channel::ChannelError;
    use std::time::Duration;

    /// Shell que graba los comandos y devuelve "Success", salvo
    /// el paquete que se le pida que falle (como Err) o que
    /// devuelva un "Failure ..." como Ok, que es lo que hace
    /// `pm` de verdad cuando el paquete no está.
    struct RecordingShell {
        commands: std::cell::RefCell<Vec<String>>,
        fail_on: Option<&'static str>,
        fail_output_on: Option<&'static str>,
    }

    impl RecordingShell {
        fn new(fail_on: Option<&'static str>) -> Self {
            Self {
                commands: std::cell::RefCell::new(Vec::new()),
                fail_on,
                fail_output_on: None,
            }
        }

        fn new_failure_output(fail_output_on: Option<&'static str>) -> Self {
            Self {
                commands: std::cell::RefCell::new(Vec::new()),
                fail_on: None,
                fail_output_on,
            }
        }

        fn commands(&self) -> Vec<String> {
            self.commands.borrow().clone()
        }
    }

    impl AdbShell for RecordingShell {
        fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
            self.commands.borrow_mut().push(command.to_string());
            if let Some(package) = self.fail_on {
                if command.contains(package) {
                    return Err(ChannelError::Usb("Failure [DELETE_FAILED_INTERNAL_ERROR]".to_string()));
                }
            }
            if let Some(package) = self.fail_output_on {
                if command.contains(package) {
                    return Ok("Failure [not installed for 0]".to_string());
                }
            }
            Ok("Success".to_string())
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
    fn disable_runs_pm_uninstall_for_both_packages() {
        let mut shell = RecordingShell::new(None);
        let mut lines = Vec::new();
        disable_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(
            shell.commands(),
            vec![
                "pm uninstall -k --user 0 com.sec.android.soagent".to_string(),
                "pm uninstall -k --user 0 com.wssyncmldm".to_string(),
            ]
        );
        assert!(lines.iter().any(|line| line.contains("com.sec.android.soagent")));
        assert!(lines.iter().any(|line| line.contains("com.wssyncmldm")));
        assert!(lines.iter().any(
            |line| line.contains("com.sec.android.soagent") && line.contains("Success")
        ));
        assert!(lines
            .iter()
            .any(|line| line.contains("com.wssyncmldm") && line.contains("Success")));
    }

    #[test]
    fn restore_runs_pm_install_existing_for_both_packages() {
        let mut shell = RecordingShell::new(None);
        let mut lines = Vec::new();
        restore_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(
            shell.commands(),
            vec![
                "pm install-existing --user 0 com.sec.android.soagent".to_string(),
                "pm install-existing --user 0 com.wssyncmldm".to_string(),
            ]
        );
    }

    #[test]
    fn a_failed_package_does_not_stop_the_other() {
        let mut shell = RecordingShell::new(Some("com.sec.android.soagent"));
        let mut lines = Vec::new();
        disable_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(shell.commands().len(), 2);
        assert!(lines
            .iter()
            .any(|line| line.contains("com.sec.android.soagent")
                && line.contains("no se pudo desinstalar")));
        assert!(lines
            .iter()
            .any(|line| line.contains("com.wssyncmldm") && line.contains("Success")));
    }

    #[test]
    fn a_pm_failure_output_is_reported_as_failure() {
        let mut shell = RecordingShell::new_failure_output(Some("com.sec.android.soagent"));
        let mut lines = Vec::new();
        disable_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(shell.commands().len(), 2);
        assert!(lines.iter().any(|line| line.contains("com.sec.android.soagent")
            && line.contains("no se pudo desinstalar")
            && line.contains("Failure [not installed for 0]")));
        assert!(lines
            .iter()
            .any(|line| line.contains("com.wssyncmldm") && line.contains("Success")));
    }

    #[test]
    fn a_pm_failure_output_on_restore_is_reported_as_failure() {
        let mut shell = RecordingShell::new_failure_output(Some("com.wssyncmldm"));
        let mut lines = Vec::new();
        restore_system_updates(&mut shell, &mut |line| lines.push(line.to_string()));
        assert_eq!(shell.commands().len(), 2);
        assert!(lines.iter().any(|line| line.contains("com.sec.android.soagent")
            && line.contains("Success")));
        assert!(lines.iter().any(|line| line.contains("com.wssyncmldm")
            && line.contains("no se pudo restaurar")
            && line.contains("Failure [not installed for 0]")));
    }
}
