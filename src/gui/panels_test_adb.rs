// panels_test_adb.rs — Panel "Test ADB" de la GUI (egui):
// compara en este PC todos los métodos de trabajar con ADB e
// informa pasa/falla con el motivo de cada uno.
//
// Espejo de menu.rs::adb_test: llama a la MISMA función
// (adb::test::run_adb_tests) en un job, nunca en el hilo de UI.
// Los 7 métodos, en orden:
//   1. USB propio (nusb: claim + CNXN).
//   2. adb.exe embebido por subprocess.
//   3. adb.exe instalado (PATH / ANDROID_HOME /
//      %USERPROFILE%\platform-tools), si existe.
//   4. kill-server/start-server + reintento (USB y CLI).
//   5. Cliente 5037 por TCP al servidor.
//   6. fastboot `fastboot devices` con el fastboot embebido.
//   7. Estado del driver de la interfaz ADB (WinUSB o no).
// El módulo es el comparador de métodos: no recorta la lista.
// Un método que falla no detiene los demás: el informe trae
// todos, con su motivo.

use eframe::egui;

use crate::adb::cli::find_adb;
use crate::adb::test::run_adb_tests;

use super::app::{GuiApp, JobOutput};
use super::panels_adb::{send_block, send_line};
use super::panels_devices::show_output;

/// Panel de test ADB: botón "Probar métodos ADB" + salida del
/// informe. Arriba muestra qué adb.exe se va a usar (embebido
/// o instalado), para que el resultado tenga contexto.
pub fn show_test_adb(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("ADB: probar métodos (Test ADB)");
    ui.label(
        "Prueba cada forma de trabajar con ADB en este PC e informa \
         pasa/falla con el motivo: USB propio, adb.exe embebido, \
         adb.exe instalado, kill-server/start-server + reintento, \
         cliente 5037, fastboot y estado del driver de la interfaz ADB.",
    );
    match find_adb() {
        Some(location) => {
            ui.label(format!(
                "adb.exe: {} ({})",
                location.adb.display(),
                location.source.label()
            ));
        }
        None => {
            ui.label("adb.exe: no se encontró copia embebida ni instalada");
        }
    }
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Probar métodos ADB"))
        .clicked()
    {
        app.spawn_job("Test ADB", JobOutput::TestAdb, move |tx| {
            let mut log = |line: &str| send_line(&tx, line);
            let report = run_adb_tests(&mut log);
            send_block(&tx, &report.display());
        });
    }
    if app.is_busy() {
        ui.label("Probando…");
    }
    show_output(ui, &app.adb_state.test_output, app.is_busy());
}
