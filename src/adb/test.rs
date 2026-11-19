// test.rs — módulo "Test ADB": comparador de métodos ADB.
//
// Prueba CADA vía de trabajar con ADB, en orden, e informa
// pasa/falla con el motivo. No recorta la lista: para eso es
// el módulo. Las vías:
//   1. USB propio en Rust (nusb: claim + CNXN).
//   2. adb.exe embebido por subprocess (devices + shell).
//   3. adb.exe instalado (PATH / ANDROID_HOME /
//      %USERPROFILE%\platform-tools) si existe.
//   4. kill-server/start-server + reintento (USB y CLI).
//   5. Cliente 5037 por TCP al servidor (server.rs).
//   6. fastboot `fastboot devices` (embebido o instalado).
//   7. Estado del driver de la interfaz ADB (WinUSB o no).
//
// No escribe nada en el equipo: solo conecta, lista y lee
// propiedades. `adb devices` y leer la información bastan,
// como pidió Lachi. El informe sirve para decidir qué vía
// funciona en cada PC sin adivinar.

use crate::adb::AdbConnection;
use crate::adb::cli::{self, CliDeviceState};
use crate::adb::server;
use crate::core::driver;
use crate::core::usb_monitor::{find_device_info, list_devices};
use crate::samsung::frp::{adb_connect_hint, find_devices_with_adb_interface};

/// Un método probado: nombre, pasa/falla y el motivo.
#[derive(Clone, Debug)]
pub struct AdbTestStep {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// Informe de todos los métodos probados.
#[derive(Clone, Debug, Default)]
pub struct AdbTestReport {
    pub steps: Vec<AdbTestStep>,
}

impl AdbTestReport {
    pub fn passed_count(&self) -> usize {
        self.steps.iter().filter(|step| step.passed).count()
    }

    /// Una línea por método: "[OK] nombre: detalle" o
    /// "[FAIL] nombre: detalle".
    pub fn display(&self) -> String {
        let mut out = String::new();
        for step in &self.steps {
            out.push_str(&format!(
                "[{}] {}: {}\n",
                if step.passed { "OK" } else { "FAIL" },
                step.name,
                step.detail
            ));
        }
        out.push_str(&format!(
            "Test ADB: {}/{} métodos funcionan",
            self.passed_count(),
            self.steps.len()
        ));
        out
    }
}

fn ok(name: &'static str, detail: String) -> AdbTestStep {
    AdbTestStep {
        name,
        passed: true,
        detail,
    }
}

fn fail(name: &'static str, detail: String) -> AdbTestStep {
    AdbTestStep {
        name,
        passed: false,
        detail,
    }
}

/// Corre todas las pruebas, registrando cada paso en `log`.
/// El orden es el de la lista del módulo: USB, CLI embebido,
/// CLI instalado, recuperación, 5037, fastboot, driver.
pub fn run_adb_tests(log: &mut dyn FnMut(&str)) -> AdbTestReport {
    let mut report = AdbTestReport::default();
    let steps: Vec<AdbTestStep> = vec![
        test_usb(),
        test_cli_embedded(),
        test_cli_installed(),
        test_server_restart(),
        test_server_5037(),
        test_fastboot(),
        test_driver(),
    ];
    for step in steps {
        log(&format!(
            "[{}] {}: {}",
            if step.passed { "OK" } else { "FAIL" },
            step.name,
            step.detail
        ));
        report.steps.push(step);
    }
    log(&format!(
        "Test ADB: {}/{} métodos funcionan",
        report.passed_count(),
        report.steps.len()
    ));
    report
}

/// 1. USB propio: ¿hay interfaz ADB en el bus y se puede
/// reclamar (CNXN)? Un Unauthorized es pasa con aviso: el
/// transporte funciona, falta tocar Allow en el teléfono.
fn test_usb() -> AdbTestStep {
    const NAME: &str = "USB propio (nusb)";
    let Some(device) = find_devices_with_adb_interface().into_iter().next() else {
        return fail(NAME, "sin interfaz ADB (ff:42:01) en el bus".to_string());
    };
    let Some(info) = find_device_info(device.id) else {
        return fail(NAME, "el equipo desapareció del bus".to_string());
    };
    match AdbConnection::connect(&info) {
        Ok(connection) => {
            let state = format!("{:?}", connection.state);
            if connection.state == crate::adb::AdbState::Connected {
                ok(
                    NAME,
                    format!("CNXN ok con {} (estado: {state})", device.display()),
                )
            } else {
                ok(
                    NAME,
                    format!(
                        "CNXN ok con {} pero sin autorizar (estado: {state}): falta tocar Allow en el teléfono",
                        device.display()
                    ),
                )
            }
        }
        Err(error) => {
            let mut detail = format!("no conecta con {}: {error}", device.display());
            if let Some(hint) = adb_connect_hint(&error) {
                detail.push_str(&format!(" ({hint})"));
            }
            fail(NAME, detail)
        }
    }
}

/// Prueba un adb.exe concreto (embebido o instalado): lista
/// equipos y lee modelo + serie por shell. `unauthorized` /
/// `offline` se informan, nunca se dan por conectados.
fn probe_cli(location: &cli::AdbLocation, name: &'static str) -> AdbTestStep {
    let devices = match cli::devices(&location.adb) {
        Ok(devices) => devices,
        Err(error) => {
            return fail(
                name,
                format!("adb devices falló ({}): {error}", location.source.label()),
            );
        }
    };
    let Some(device) = devices
        .iter()
        .find(|device| device.state == CliDeviceState::Device)
    else {
        let states: Vec<String> = devices
            .iter()
            .map(|device| format!("{}:{}", device.serial, device.state.label()))
            .collect();
        return fail(
            name,
            format!(
                "adb devices no lista ningún equipo en estado device ({})",
                if states.is_empty() {
                    "lista vacía".to_string()
                } else {
                    states.join(", ")
                }
            ),
        );
    };
    let model = cli::getprop(&location.adb, &device.serial, "ro.product.model")
        .ok()
        .flatten()
        .unwrap_or_else(|| "-".to_string());
    let serial = cli::getprop(&location.adb, &device.serial, "ro.serialno")
        .ok()
        .flatten()
        .unwrap_or_else(|| device.serial.clone());
    ok(
        name,
        format!(
            "adb devices + shell ok ({}): modelo {model}, serie {serial}",
            location.source.label()
        ),
    )
}

/// 2. adb.exe embebido por subprocess.
fn test_cli_embedded() -> AdbTestStep {
    const NAME: &str = "adb.exe embebido (subprocess)";
    let Ok(dir) = crate::adb::embedded::ensure_extracted() else {
        return fail(
            NAME,
            "no se pudo extraer la copia embebida a la caché".to_string(),
        );
    };
    let adb = dir.join(if cfg!(windows) { "adb.exe" } else { "adb" });
    if !adb.is_file() {
        return fail(NAME, "la copia embebida no trae adb.exe".to_string());
    }
    let fastboot = dir.join(if cfg!(windows) {
        "fastboot.exe"
    } else {
        "fastboot"
    });
    probe_cli(
        &cli::AdbLocation {
            adb,
            fastboot: fastboot.is_file().then_some(fastboot),
            source: cli::AdbSource::Embedded,
        },
        NAME,
    )
}

/// 3. adb.exe instalado (PATH / ANDROID_HOME /
// %USERPROFILE%\platform-tools), si existe.
fn test_cli_installed() -> AdbTestStep {
    const NAME: &str = "adb.exe instalado";
    let Some(location) = cli::find_installed_adb() else {
        return fail(
            NAME,
            "no hay platform-tools instalado (PATH, ANDROID_HOME, %USERPROFILE%\\platform-tools)".to_string(),
        );
    };
    probe_cli(&location, NAME)
}

/// 4. kill-server/start-server + reintento (USB y CLI). Pasa
/// si alguna vía funciona tras el reinicio; el detalle dice
/// qué pasó en cada reintento.
fn test_server_restart() -> AdbTestStep {
    const NAME: &str = "kill-server/start-server + reintento";
    let Some(location) = cli::find_adb() else {
        return fail(NAME, "sin adb.exe para reiniciar el servidor".to_string());
    };
    let kill = cli::kill_server(&location.adb);
    let start = cli::start_server(&location.adb);
    if let Err(error) = kill {
        return fail(NAME, format!("adb kill-server falló: {error}"));
    }
    if let Err(error) = start {
        return fail(NAME, format!("adb start-server falló: {error}"));
    }
    let usb = test_usb();
    let cli = probe_cli(&location, NAME);
    let detail = format!(
        "servidor reiniciado; USB tras reinicio: {} ({}) | CLI tras reinicio: {} ({})",
        if usb.passed { "OK" } else { "FAIL" },
        usb.detail,
        if cli.passed { "OK" } else { "FAIL" },
        cli.detail
    );
    if usb.passed || cli.passed {
        ok(NAME, detail)
    } else {
        fail(NAME, detail)
    }
}

/// 5. Cliente 5037 por TCP al servidor (server.rs). Si no hay
/// servidor, el fallo lo dice (no es un fallo del protocolo).
fn test_server_5037() -> AdbTestStep {
    const NAME: &str = "cliente 5037 (TCP)";
    let devices = match server::devices() {
        Ok(devices) => devices,
        Err(error) => {
            return fail(
                NAME,
                format!("sin servidor en 127.0.0.1:5037 ({error})"),
            );
        }
    };
    let Some(device) = devices
        .iter()
        .find(|device| device.state == CliDeviceState::Device)
    else {
        return fail(
            NAME,
            "el servidor no lista ningún equipo en estado device".to_string(),
        );
    };
    match server::shell(&device.serial, "getprop ro.product.model") {
        Ok(model) => ok(
            NAME,
            format!(
                "host:devices + shell ok: modelo {} (serie {})",
                model.trim(),
                device.serial
            ),
        ),
        Err(error) => fail(NAME, format!("shell por 5037 falló: {error}")),
    }
}

/// 6. fastboot `fastboot devices` (embebido o instalado).
/// Pasa si el comando responde (aunque no haya equipos en
/// modo fastboot: el método funciona, no hay nada conectado).
fn test_fastboot() -> AdbTestStep {
    const NAME: &str = "fastboot devices";
    let fastboot = cli::find_adb()
        .and_then(|location| location.fastboot)
        .or_else(|| {
            cli::find_installed_adb().and_then(|location| location.fastboot)
        });
    let Some(fastboot) = fastboot else {
        return fail(NAME, "sin fastboot (ni embebido ni instalado)".to_string());
    };
    match cli::fastboot_devices(&fastboot) {
        Ok(serials) => ok(
            NAME,
            if serials.is_empty() {
                "fastboot responde; sin equipos en modo fastboot".to_string()
            } else {
                format!("fastboot responde; equipos: {}", serials.join(", "))
            },
        ),
        Err(error) => fail(NAME, format!("fastboot devices falló: {error}")),
    }
}

/// 7. Estado del driver de la interfaz ADB: ¿ligada a WinUSB
/// o no? Solo diagnóstico: no cambia nada, solo lo dice.
fn test_driver() -> AdbTestStep {
    const NAME: &str = "driver de la interfaz ADB";
    let Some(device) = find_devices_with_adb_interface().into_iter().next() else {
        return fail(
            NAME,
            "sin interfaz ADB en el bus (nada que comprobar)".to_string(),
        );
    };
    let Some(number) = driver::adb_interface_number(&device) else {
        return fail(NAME, "la interfaz ADB no tiene número".to_string());
    };
    match driver::adb_interface_service(device.vendor_id, device.product_id, number) {
        None => {
            if cfg!(windows) {
                fail(
                    NAME,
                    "SetupAPI no encontró el servicio de la interfaz".to_string(),
                )
            } else {
                fail(
                    NAME,
                    "solo Windows (SetupAPI): en Linux no aplica".to_string(),
                )
            }
        }
        Some(service) => {
            if driver::service_is_winusb(&service) {
                ok(
                    NAME,
                    format!("interfaz ligada a {service} (nusb puede abrirla)"),
                )
            } else {
                fail(
                    NAME,
                    format!(
                        "interfaz ligada a {service}, no a WinUSB: nusb no puede abrirla (adb.exe sí)"
                    ),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_display_counts() {
        let report = AdbTestReport {
            steps: vec![
                ok("USB propio (nusb)", "CNXN ok".to_string()),
                fail("driver de la interfaz ADB", "ligada a ssudbus".to_string()),
            ],
        };
        assert_eq!(report.passed_count(), 1);
        let text = report.display();
        assert!(text.contains("[OK] USB propio (nusb): CNXN ok"));
        assert!(text.contains("[FAIL] driver de la interfaz ADB: ligada a ssudbus"));
        assert!(text.contains("Test ADB: 1/2 métodos funcionan"));
    }

    #[test]
    fn report_empty_counts_zero() {
        let report = AdbTestReport::default();
        assert_eq!(report.passed_count(), 0);
        assert!(report.display().contains("0/0"));
    }
}
