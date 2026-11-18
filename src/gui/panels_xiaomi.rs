// panels_xiaomi.rs — Paneles Xiaomi de la GUI (egui):
// estado del bootloader, anti-rollback y entrada a EDL.
//
// Espejo de menu.rs (xiaomi_device_info_action,
// xiaomi_anti_action, xiaomi_enter_edl_action): llaman a las
// MISMAS APIs de xiaomi/ (device_info, anti_rollback,
// enter_edl_via_adb, enter_edl_via_fastboot), que reusan el
// camino de comandos Fastboot/ADB existente, sin protocolo
// nuevo. Todo el trabajo USB que bloquea va por
// GuiApp::spawn_job, nunca en el hilo de UI. Los resultados
// del job llegan al log de GuiApp por el canal; cada panel
// muestra la salida propia del panel (ver show_output en
// panels_devices.rs): el truncado del registro global no
// puede desplazarla.
//
// Solo lectura, salvo la entrada a EDL (que reinicia el
// equipo a Qualcomm 9008: después, el que habla es la
// sección Qualcomm (EDL)). El desbloqueo del bootloader NO
// está aquí: exige cuenta Mi y es decisión del servidor de
// Xiaomi (ver xiaomi/mod.rs).

use eframe::egui;

use crate::core::usb_monitor::DeviceMode;
use crate::gui::app::{GuiApp, JobOutput};
use crate::xiaomi::{
    anti_rollback, device_info as xiaomi_device_info, enter_edl_via_adb,
    enter_edl_via_fastboot, is_xiaomi_device,
};

use super::panels_adb::{connect_adb_by_id, send_line};
use super::panels_devices::{
    selected_device_in_mode, selected_device_line, show_output,
};

/// Estado propio de los paneles Xiaomi. Vive en
/// GuiApp::xiaomi_state.
pub struct XiaomiState {
    /// Salida propia del último job de device-info.
    pub device_info_output: Vec<String>,
    /// Salida propia del último job de anti-rollback.
    pub anti_output: Vec<String>,
    /// Salida propia del último job de entrada a EDL.
    pub edl_output: Vec<String>,
}

impl Default for XiaomiState {
    fn default() -> Self {
        Self {
            device_info_output: Vec::new(),
            anti_output: Vec::new(),
            edl_output: Vec::new(),
        }
    }
}

/// Aviso si el equipo seleccionado no es un Xiaomi (VID
/// 0x2717): los comandos de xiaomi/ solo tienen sentido en
/// un Xiaomi, pero se deja intentar (el bootloader dirá si
/// no conoce el comando).
fn xiaomi_warning(app: &GuiApp, ui: &mut egui::Ui) {
    if let Some(device) = app
        .selected
        .and_then(|index| app.devices.get(index))
    {
        if !is_xiaomi_device(device.vendor_id) {
            ui.label(format!(
                "Aviso: el equipo seleccionado ({}) no es un Xiaomi (VID 0x2717).",
                device.display()
            ));
        }
    }
}

/// Panel de estado del bootloader: `fastboot oem device-info`
/// (solo lectura). El equipo tiene que estar en Fastboot.
pub fn show_xiaomi_device_info(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Xiaomi: estado del bootloader");
    ui.label(selected_device_line(app));
    xiaomi_warning(app, ui);
    let device = match selected_device_in_mode(app, DeviceMode::Fastboot) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            show_output(ui, &app.xiaomi_state.device_info_output, app.is_busy());
            return;
        }
    };
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Leer estado del bootloader"))
        .clicked()
    {
        let device_id = device.id;
        app.spawn_job(
            "Xiaomi device-info",
            JobOutput::XiaomiDeviceInfo,
            move |tx| {
                match crate::fastboot::FastbootConnection::open_by_id(device_id) {
                    Ok(mut connection) => match xiaomi_device_info(&mut connection) {
                        Ok(info) => send_line(&tx, &info.display()),
                        Err(error) => send_line(
                            &tx,
                            &format!("No se pudo leer el estado del bootloader: {error}"),
                        ),
                    },
                    Err(error) => send_line(
                        &tx,
                        &format!("No se pudo conectar por Fastboot: {error}"),
                    ),
                }
            },
        );
    }
    if app.is_busy() {
        ui.label("Leyendo…");
    }
    show_output(ui, &app.xiaomi_state.device_info_output, app.is_busy());
}

/// Panel de anti-rollback: `fastboot getvar anti` (solo
/// lectura). El equipo tiene que estar en Fastboot.
pub fn show_xiaomi_anti(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Xiaomi: anti-rollback");
    ui.label(selected_device_line(app));
    xiaomi_warning(app, ui);
    let device = match selected_device_in_mode(app, DeviceMode::Fastboot) {
        Ok(device) => device,
        Err(message) => {
            ui.label(message);
            show_output(ui, &app.xiaomi_state.anti_output, app.is_busy());
            return;
        }
    };
    let busy = app.is_busy();
    if ui
        .add_enabled(!busy, egui::Button::new("Leer anti-rollback"))
        .clicked()
    {
        let device_id = device.id;
        app.spawn_job("Xiaomi anti-rollback", JobOutput::XiaomiAnti, move |tx| {
            match crate::fastboot::FastbootConnection::open_by_id(device_id) {
                Ok(mut connection) => match anti_rollback(&mut connection) {
                    Ok(Some(level)) => {
                        send_line(&tx, &format!("Xiaomi anti-rollback: {level}"))
                    }
                    Ok(None) => send_line(
                        &tx,
                        "Xiaomi anti-rollback: sin dato (el bootloader no devolvió un número)",
                    ),
                    Err(error) => send_line(
                        &tx,
                        &format!("No se pudo leer el anti-rollback: {error}"),
                    ),
                },
                Err(error) => send_line(
                    &tx,
                    &format!("No se pudo conectar por Fastboot: {error}"),
                ),
            }
        });
    }
    if app.is_busy() {
        ui.label("Leyendo…");
    }
    show_output(ui, &app.xiaomi_state.anti_output, app.is_busy());
}

/// Panel de entrada a EDL: dos botones, uno por vía (ADB y
/// Fastboot). El equipo se reinicia a Qualcomm 9008; después,
/// el que habla es la sección Qualcomm (EDL) con Sahara +
/// Firehose.
pub fn show_xiaomi_edl(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("Xiaomi: entrar a EDL");
    ui.label(selected_device_line(app));
    xiaomi_warning(app, ui);
    ui.label("El equipo se reinicia a Qualcomm 9008 (EDL). Después, usa la sección Qualcomm (EDL).");
    let busy = app.is_busy();
    ui.horizontal(|ui| {
        // Vía ADB: el equipo tiene que estar arrancado, en
        // modo ADB y autorizado.
        let adb_device = selected_device_in_mode(app, DeviceMode::Adb);
        let adb_ok = adb_device.is_ok();
        if ui
            .add_enabled(!busy && adb_ok, egui::Button::new("Entrar a EDL por ADB"))
            .clicked()
        {
            // adb_ok garantiza Ok: el error solo existe para
            // deshabilitar el botón sin el equipo adecuado.
            let Ok(device) = adb_device else {
                return;
            };
            let device_id = device.id;
            let key_path = app.key_path.clone();
            app.spawn_job("Xiaomi EDL por ADB", JobOutput::XiaomiEdl, move |tx| {
                match connect_adb_by_id(device_id, key_path, &tx) {
                    Ok(mut connection) => match enter_edl_via_adb(&mut connection) {
                        Ok(()) => send_line(
                            &tx,
                            "Orden de reinicio a EDL enviada. Cuando el equipo aparezca como 9008, usa la sección Qualcomm (EDL).",
                        ),
                        Err(error) => send_line(
                            &tx,
                            &format!("No se pudo entrar a EDL por ADB: {error}"),
                        ),
                    },
                    Err(error) => send_line(
                        &tx,
                        &format!("No se pudo conectar por ADB: {error}"),
                    ),
                }
            });
        }
        // Vía Fastboot: el equipo tiene que estar en Fastboot;
        // con el bootloader bloqueado el comando puede estar
        // deshabilitado y devuelve FAIL.
        let fastboot_device = selected_device_in_mode(app, DeviceMode::Fastboot);
        let fastboot_ok = fastboot_device.is_ok();
        if ui
            .add_enabled(
                !busy && fastboot_ok,
                egui::Button::new("Entrar a EDL por Fastboot"),
            )
            .clicked()
        {
            let Ok(device) = fastboot_device else {
                return;
            };
            let device_id = device.id;
            app.spawn_job(
                "Xiaomi EDL por Fastboot",
                JobOutput::XiaomiEdl,
                move |tx| {
                    match crate::fastboot::FastbootConnection::open_by_id(device_id) {
                        Ok(mut connection) => match enter_edl_via_fastboot(&mut connection) {
                            Ok(()) => send_line(
                                &tx,
                                "Orden de entrada a EDL enviada. Cuando el equipo aparezca como 9008, usa la sección Qualcomm (EDL).",
                            ),
                            Err(error) => send_line(
                                &tx,
                                &format!("No se pudo entrar a EDL por Fastboot: {error}"),
                            ),
                        },
                        Err(error) => send_line(
                            &tx,
                            &format!("No se pudo conectar por Fastboot: {error}"),
                        ),
                    }
                },
            );
        }
    });
    if !matches!(
        selected_device_in_mode(app, DeviceMode::Adb),
        Ok(_)
    ) && !matches!(
        selected_device_in_mode(app, DeviceMode::Fastboot),
        Ok(_)
    ) {
        ui.label("Selecciona un equipo en modo ADB o Fastboot en el panel de dispositivos.");
    }
    if app.is_busy() {
        ui.label("Enviando…");
    }
    show_output(ui, &app.xiaomi_state.edl_output, app.is_busy());
}
