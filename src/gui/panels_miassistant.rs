// panels_miassistant.rs — Panel Mi Assistant de la GUI (egui):
// Xiaomi en modo recovery "Connect with MiAssistant".
//
// Espejo de menu.rs (submenú "Xiaomi → Mi Assistant") y de
// panels_xiaomi.rs (estado propio, salidas por JobOutput):
// llama a las MISMAS APIs de xiaomi/miassistant/ (connect,
// read_info, check_roms, flash_rom, formats, reboots,
// minidump, format-frp, wipe-efs, list/pull file). Todo el
// trabajo USB que bloquea va por GuiApp::spawn_job, nunca
// en el hilo de UI; el progreso del flash llega por el
// canal de JobOutput existente y el botón Stop de la barra
// superior (core::cancel) lo para entre bloques.
//
// Confirmaciones: las acciones destructivas (Format Data /
// Storage / Data+Storage / Wipe Data Storage) exigen
// teclear YES en el campo del panel antes de que su botón
// se habilite, con el aviso de cada una a la vista junto
// al campo (el aviso también queda en el log del trabajo);
// Wipe EFS tiene su propio campo YES y su propia sección,
// bien visible y separada, con el aviso de daño
// permanente (destruye el IMEI y la red para siempre,
// sin backup posible). Los YES son de un solo uso: se
// limpian al terminar el trabajo (tenga éxito o falle) y
// al cambiar de panel y volver. El flash NO se
// pre-autoriza: el valor Erase solo se conoce tras
// validar con el servidor dentro del trabajo, así que
// cuando el servidor dice que borra (Erase 1) o no se
// sabe, el trabajo pide la confirmación con el aviso
// exacto en una ventana modal (con Erase 0 no hay ventana
// ni hace falta confirmar nada); sin confirmar ahí no se
// transfiere nada. El listado "ROMs That Can Be Flashed"
// marca el Erase como sin verificar: el Erase de la
// respuesta del servidor viene sin autenticar y el que
// vale es el del token descifrado al flashear. Format FRP
// no genera el token: el usuario pega el signedMiToken
// que viene del servidor de Xiaomi.
//
// El equipo tiene que estar en recovery → Connect with
// MiAssistant (el banner del CNXN es `sideload::`); el
// aviso "no es un Xiaomi (VID 0x2717)" se reutiliza de
// panels_xiaomi.rs. Antes de conectar, ALEJA mata el
// servidor adb solo (si no, el open falla con Access
// denied); ver docs/miassistant.md.

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use eframe::egui;

use super::logos::Brand;
use super::panels_adb::{send_block, send_line};
use super::panels_devices::selected_device_line;
use super::panels_xiaomi::xiaomi_warning;
use super::pickers::{open_file_field, save_file_field, LOG_FILTERS, ZIP_FILTERS};
use super::theme::error_text_color;
use crate::core::cancel::cancel_requested;
use crate::gui::app::{panel_button_enabled, GuiApp, JobEvent, JobOutput};
use crate::xiaomi::miassistant::actions::{
    FORMAT_DATA_STORAGE_WARNING, FORMAT_DATA_WARNING, FORMAT_STORAGE_WARNING,
    WIPE_DATA_STORAGE_WARNING,
};
use crate::xiaomi::miassistant::{
    self, check_roms, flash_rom, format_cache, format_data, format_data_storage, format_frp,
    format_storage, get_minidump, list_files, pull_file, reboot, reboot_bootloader,
    reboot_fastboot, reboot_recovery, shutdown, sync::is_dir_mode, wipe_data_storage, wipe_efs,
    AdbConnection, FlashProgress, FormatFrpOutcome, MiAssistantError, RomCandidate,
    WIPE_EFS_WARNING,
};

/// Estado propio del panel Mi Assistant. Vive en
/// GuiApp::miassistant_state.
pub struct MiAssistantState {
    /// Salida propia del último job de Mi Assistant.
    pub output: Vec<String>,
    /// ZIP del ROM para el flash (selector con rfd).
    pub zip_path: String,
    /// signedMiToken pegado por el usuario (Format FRP).
    pub signed_mi_token: String,
    /// Ruta remota para List Files (por defecto /cache/).
    pub list_path: String,
    /// Ruta remota para Pull File.
    pub pull_remote: String,
    /// Destino local para Pull File.
    pub pull_dest: String,
    /// YES tecleado para los formats destructivos.
    pub format_yes: String,
    /// YES tecleado para Wipe EFS (campo propio).
    pub efs_yes: String,
    /// Nº de pasada egui en la que se mostró el panel por
    /// última vez (`cumulative_pass_nr`): si al volver el
    /// número saltó más de 1, hubo pasadas sin este panel
    /// (el usuario estuvo en otro panel) y los YES se
    /// limpian: no sobreviven al cambio de panel. El
    /// contador solo avanza con las pasadas, así que estar
    /// parado en el panel sin hacer nada no limpia nada.
    pub last_pass_nr: Option<u64>,
    /// Un trabajo destructivo lanzado con YES está en curso
    /// o terminó: los YES se limpian cuando el trabajo
    /// termina (ocupado → libre), tenga éxito o falle, no
    /// al pulsar el botón.
    pub clear_yes_when_done: bool,
    /// Canal por el que el trabajo de flash pide a la UI
    /// la confirmación del borrado (el aviso exacto del
    /// servidor). Lo crea cada clic en "Flash ROM".
    pub flash_confirm_rx: Option<Receiver<FlashEraseRequest>>,
    /// Petición de confirmación de borrado del flash que
    /// se está mostrando en el modal (None = ninguna).
    pub flash_confirm_open: Option<FlashEraseRequest>,
}

impl Default for MiAssistantState {
    fn default() -> Self {
        Self {
            output: Vec::new(),
            zip_path: String::new(),
            signed_mi_token: String::new(),
            list_path: "/cache/".to_string(),
            pull_remote: "/cache/recovery/log".to_string(),
            pull_dest: String::new(),
            format_yes: String::new(),
            efs_yes: String::new(),
            last_pass_nr: None,
            clear_yes_when_done: false,
            flash_confirm_rx: None,
            flash_confirm_open: None,
        }
    }
}

/// Petición de confirmación de borrado del flash: el
/// trabajo (hilo) ya validó el ROM con el servidor y trae
/// el aviso exacto; la UI lo muestra en un modal y
/// devuelve la respuesta por `answer_tx`.
pub struct FlashEraseRequest {
    /// Aviso exacto del servidor (`erase_warning`).
    pub warning: String,
    /// Por donde la UI devuelve true (confirmado) o false
    /// (cancelado / ventana cerrada).
    pub answer_tx: Sender<bool>,
}

/// True si el campo de confirmación dice exactamente YES
/// (con espacios alrededor permitidos). Función pura para
/// poder probarla sin hardware ni GUI.
pub(crate) fn yes_confirmed(input: &str) -> bool {
    input.trim() == "YES"
}

/// Limpia los YES al (re-)entrar en el panel: si entre la
/// última pasada en la que se mostró este panel y esta
/// hubo pasadas sin él, el usuario estuvo en otro panel y
/// el YES tecleado no sobrevive. `cumulative_pass_nr`
/// solo avanza con las pasadas, así que estar parado en el
/// panel no limpia nada (a diferencia de un temporizador).
/// Limitación: esto solo corre cuando el panel se vuelve
/// a mostrar; mientras el usuario está fuera, el YES
/// sigue en el estado (no hay código que corra al salir
/// del panel sin tocar app.rs), pero ya no está cuando
/// vuelve.
fn clear_yes_on_reentry(app: &mut GuiApp, ui: &egui::Ui) {
    let pass = ui.ctx().cumulative_pass_nr();
    let state = &mut app.miassistant_state;
    let reentered = match state.last_pass_nr {
        None => false,
        Some(last) => pass > last + 1,
    };
    state.last_pass_nr = Some(pass);
    if reentered {
        state.format_yes.clear();
        state.efs_yes.clear();
    }
}

/// Limpia los YES cuando termina el trabajo destructivo
/// que los consumió (ocupado → libre), tenga éxito o
/// falle. El botón que lanzó el trabajo pone
/// `clear_yes_when_done`; aquí solo se limpia cuando ya
/// no hay trabajo en curso, así que un trabajo que falla
/// al instante (entre dos frames) también limpia.
fn clear_yes_when_job_done(app: &mut GuiApp) {
    if !app.miassistant_state.clear_yes_when_done || app.is_busy() {
        return;
    }
    let state = &mut app.miassistant_state;
    state.format_yes.clear();
    state.efs_yes.clear();
    state.clear_yes_when_done = false;
}

/// Línea "Erase: ..." de un candidato de "ROMs That Can
/// Be Flashed". El candidato NO trae el valor Erase (el
/// `check_roms` descarta el de la respuesta del servidor
/// porque viene sin autenticar): solo dice si está
/// verificado contra el token RSA descifrado. Con
/// `erase_verified` en false el Erase se muestra como
/// "sin verificar": el listado no dice si ese ROM borra
/// datos; el que vale es el del token al flashear, y su
/// aviso exacto se confirma en el modal del flash.
/// Función pura para poder probarla sin hardware ni GUI.
pub(crate) fn rom_erase_line(rom: &RomCandidate) -> String {
    if rom.erase_verified {
        "Erase: verificado".to_string()
    } else {
        "Erase: sin verificar (este listado no dice si el ROM borra datos; al flashear, el aviso exacto sale del token del servidor y hay que confirmarlo ahí)".to_string()
    }
}

/// Pide al usuario la confirmación del borrado del flash:
/// manda el aviso a la UI (modal) y espera la respuesta.
/// Devuelve false si la UI ya no está (canal roto), si el
/// usuario cancela con Stop, o si no hay respuesta: sin
/// confirmación explícita no se transfiere nada. Corre en
/// el hilo del trabajo, nunca en el de UI.
fn ask_flash_erase_confirmation(request_tx: &Sender<FlashEraseRequest>, warning: &str) -> bool {
    let (answer_tx, answer_rx) = std::sync::mpsc::channel::<bool>();
    let request = FlashEraseRequest {
        warning: warning.to_string(),
        answer_tx,
    };
    if request_tx.send(request).is_err() {
        return false;
    }
    loop {
        match answer_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(answer) => return answer,
            Err(RecvTimeoutError::Timeout) => {
                if cancel_requested() {
                    return false;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

/// Ventana de confirmación del borrado del flash. Mismo
/// patrón que las de Fastboot en panels_adb.rs: la
/// petición llega por el canal del estado, fondo bloqueado
/// mientras está abierta, Esc o clic fuera la cierran sin
/// ejecutar nada (respuesta false). Si el trabajo que
/// pedía la confirmación ya terminó (Stop o error), la
/// petición se descarta sin mostrar nada: no queda nada
/// que confirmar.
fn show_flash_erase_confirm_window(app: &mut GuiApp, ui: &mut egui::Ui) {
    if !app.is_busy() {
        // El trabajo ya terminó: descarta cualquier
        // petición pendiente (no se muestra una ventana
        // vieja en el próximo flash: el canal se recrea
        // en cada clic en "Flash ROM").
        app.miassistant_state.flash_confirm_open = None;
        if let Some(rx) = app.miassistant_state.flash_confirm_rx.as_ref() {
            while rx.try_recv().is_ok() {}
        }
        return;
    }
    if app.miassistant_state.flash_confirm_open.is_none() {
        let next = app
            .miassistant_state
            .flash_confirm_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(request) = next {
            app.miassistant_state.flash_confirm_open = Some(request);
        }
    }
    let Some(request) = app.miassistant_state.flash_confirm_open.take() else {
        return;
    };
    let mut confirmed = false;
    let mut cancelled = false;
    let response =
        egui::Modal::new(egui::Id::unique("confirm-miassistant-flash-erase")).show(
            ui.ctx(),
            |ui| {
                ui.heading("Confirm Flash erase");
                ui.colored_label(error_text_color(ui.visuals().dark_mode), request.warning.as_str());
                ui.label("El servidor de Xiaomi dice que este ROM borra datos (o no se sabe si borra). Sin confirmar aquí, no se transfiere nada.");
                ui.horizontal(|ui| {
                    if ui.button("Flash for real (erase data)").clicked() {
                        confirmed = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                });
            },
        );
    let closing = confirmed || cancelled || response.should_close();
    if closing {
        // Si el trabajo ya no escucha (Stop mientras el
        // modal estaba abierto), el envío falla y se
        // ignora: no queda nada que confirmar.
        let _ = request.answer_tx.send(confirmed);
    } else {
        app.miassistant_state.flash_confirm_open = Some(request);
    }
}

/// Lanza un job de Mi Assistant: conecta (kill-server
/// previo + apertura USB + handshake CNXN con banner
/// `sideload::`) y ejecuta `run` con la conexión. `run`
/// manda sus líneas por `tx` y devuelve el texto final;
/// el error se manda como línea de error. El texto final
/// puede ser multilínea (se manda con send_block).
fn spawn_mi_assistant_job(
    app: &mut GuiApp,
    label: &str,
    run: impl FnOnce(&Sender<JobEvent>, &mut AdbConnection) -> Result<String, MiAssistantError>
        + Send
        + 'static,
) {
    app.spawn_job(
        label,
        JobOutput::MiAssistant,
        move |tx| match miassistant::connect() {
            Ok(mut conn) => match run(&tx, &mut conn) {
                Ok(text) => send_block(&tx, &text),
                Err(error) => send_line(&tx, &format!("Error: {error}")),
            },
            Err(error) => send_line(
                &tx,
                &format!("No se pudo conectar en modo Mi Assistant: {error}"),
            ),
        },
    );
}

/// Campo para teclear YES: el botón destructivo solo se
/// habilita cuando el campo dice exactamente "YES".
fn yes_field(ui: &mut egui::Ui, value: &mut String) {
    ui.horizontal(|ui| {
        ui.label("Teclea YES para confirmar:");
        ui.add(egui::TextEdit::singleline(value).desired_width(60.0));
    });
}

/// Panel Mi Assistant: Read Info, ROMs That Can Be Flashed,
/// Flash (ZIP + progreso 1/2 y 2/2 + Stop de la barra
/// superior), formats, Format FRP, Wipe EFS, reboots,
/// shutdown, Get Minidump, List Files y Pull File.
pub fn show_mi_assistant(app: &mut GuiApp, ui: &mut egui::Ui) {
    app.brand_header(ui, Brand::Xiaomi, "Xiaomi: Mi Assistant");
    ui.label(selected_device_line(app));
    xiaomi_warning(app, ui);
    ui.label(
        "El equipo tiene que estar en recovery → Connect with MiAssistant. ALEJA mata el servidor adb antes de conectar (si no, el open falla con Access denied).",
    );
    let busy = app.is_busy();
    // Los YES son de un solo uso: se limpian al volver
    // de otro panel y al terminar el trabajo destructivo
    // que los consumió (éxito o fallo).
    clear_yes_on_reentry(app, ui);
    clear_yes_when_job_done(app);

    // --- Solo lectura: Read Info y ROMs That Can Be Flashed.
    ui.separator();
    ui.label(egui::RichText::new("Información y ROMs").strong());
    if panel_button_enabled(ui, !busy, "Read Info").clicked() {
        spawn_mi_assistant_job(app, "Mi Assistant Read Info", |_tx, conn| {
            let info = miassistant::read_info(conn)?;
            Ok(info.summary_lines().join("\n"))
        });
    }
    if panel_button_enabled(ui, !busy, "ROMs That Can Be Flashed").clicked() {
        spawn_mi_assistant_job(app, "Mi Assistant ROMs That Can Be Flashed", |_tx, conn| {
            let info = miassistant::read_info(conn)?;
            let roms = check_roms(&info)?;
            if roms.is_empty() {
                return Ok(
                    "The server approved no ROM for this device (nothing can be flashed)."
                        .to_string(),
                );
            }
            let mut out =
                String::from("ROMs that can be flashed on this device (download by hand; ALEJA does not download ROMs):");
            for rom in &roms {
                out.push_str(&format!(
                    "\n{} ({})\n  md5: {}\n  {}\n  {}",
                    rom.version,
                    rom.filename,
                    rom.md5,
                    rom.download_url,
                    rom_erase_line(rom)
                ));
            }
            Ok(out)
        });
    }

    // --- Flash Official Recovery ROM.
    ui.separator();
    ui.label(egui::RichText::new("Flash Official Recovery ROM").strong());
    ui.label("Solo ROMs Recovery oficiales firmadas por Xiaomi y aprobadas por su servidor para este equipo. El flash dura minutos; el progreso llega en dos pasadas (1/2 Transferring, 2/2 Installing). Stop (arriba) lo para entre bloques: en la pasada 2 puede dejar el teléfono a medias.");
    ui.label("El borrado NO se pre-autoriza: el valor Erase solo se conoce tras validar el ROM con el servidor. Si el servidor dice que este ROM borra datos (Erase 1) o no se sabe si borra, antes de transferir nada aparece una ventana con el aviso exacto del servidor: sin confirmar ahí, no se flashea. Si dice que no borra (Erase 0), no hace falta confirmar nada. Si cambias de panel mientras valida, vuelve aquí para confirmar (o pulsa Stop arriba para cancelar).");
    open_file_field(ui, &mut app.miassistant_state.zip_path, ZIP_FILTERS, None);
    let zip_ready = !app.miassistant_state.zip_path.trim().is_empty();
    if panel_button_enabled(ui, !busy && zip_ready, "Flash ROM").clicked() {
        let zip_path = app.miassistant_state.zip_path.clone();
        // Canal nuevo por flash: si quedaba una petición
        // de un flash anterior, se descarta (su trabajo ya
        // no está en curso: los botones se deshabilitan
        // con busy).
        let (request_tx, request_rx) = std::sync::mpsc::channel::<FlashEraseRequest>();
        app.miassistant_state.flash_confirm_rx = Some(request_rx);
        app.miassistant_state.flash_confirm_open = None;
        spawn_mi_assistant_job(app, "Mi Assistant Flash ROM", move |tx, conn| {
            let info = miassistant::read_info(conn)?;
            let progress_tx = tx.clone();
            let mut last_message = String::new();
            let mut progress = |p: FlashProgress| {
                if p.message != last_message {
                    last_message = p.message.clone();
                    send_line(&progress_tx, &p.message);
                }
            };
            // La confirmación del borrado NO se pre-autoriza
            // con una casilla: `flash_rom` solo llama a
            // `confirm` cuando el servidor dice que borra
            // (Erase 1) o no se sabe si borra; con Erase 0
            // no se llama nunca y no hay ventana. El aviso
            // exacto se registra en el log y la respuesta la
            // da el usuario en el modal de la UI.
            let mut confirm = |warning: &str| {
                send_line(&progress_tx, warning);
                ask_flash_erase_confirmation(&request_tx, warning)
            };
            let final_message = flash_rom(
                conn,
                &info,
                Path::new(&zip_path),
                &mut confirm,
                &mut progress,
            )?;
            Ok(format!("Flash OK: {final_message}"))
        });
    }
    if app.is_busy() {
        ui.label("Flasheando… (Stop lo para entre bloques).");
    }

    // --- Formats (Data/Cache/Storage/Data+Storage/Wipe Data
    // Storage). Los destructivos exigen teclear YES, con el
    // aviso de cada uno a la vista junto al campo (el aviso
    // también queda en el log del trabajo, que es lo que se
    // confirma con el YES).
    ui.separator();
    ui.label(egui::RichText::new("Formats").strong());
    ui.label("Format Data / Storage / Data+Storage / Wipe Data Storage borran datos del teléfono. Format Cache no es destructivo.");
    ui.label(format!("Format Data: {FORMAT_DATA_WARNING}"));
    ui.label(format!("Format Storage: {FORMAT_STORAGE_WARNING}"));
    ui.label(format!(
        "Format Data + Storage: {FORMAT_DATA_STORAGE_WARNING}"
    ));
    ui.label(format!("Wipe Data Storage: {WIPE_DATA_STORAGE_WARNING}"));
    yes_field(ui, &mut app.miassistant_state.format_yes);
    let format_ok = yes_confirmed(&app.miassistant_state.format_yes);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy && format_ok, egui::Button::new("Format Data"))
            .clicked()
        {
            app.miassistant_state.clear_yes_when_done = true;
            spawn_mi_assistant_job(app, "Mi Assistant Format Data", |tx, conn| {
                let log_tx = tx.clone();
                let mut yes = |warning: &str| {
                    send_line(&log_tx, warning);
                    true
                };
                format_data(conn, &mut yes)
            });
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Format Cache"))
            .clicked()
        {
            spawn_mi_assistant_job(app, "Mi Assistant Format Cache", |_tx, conn| {
                format_cache(conn)
            });
        }
        if ui
            .add_enabled(!busy && format_ok, egui::Button::new("Format Storage"))
            .clicked()
        {
            app.miassistant_state.clear_yes_when_done = true;
            spawn_mi_assistant_job(app, "Mi Assistant Format Storage", |tx, conn| {
                let log_tx = tx.clone();
                let mut yes = |warning: &str| {
                    send_line(&log_tx, warning);
                    true
                };
                format_storage(conn, &mut yes)
            });
        }
    });
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                !busy && format_ok,
                egui::Button::new("Format Data + Storage"),
            )
            .clicked()
        {
            app.miassistant_state.clear_yes_when_done = true;
            spawn_mi_assistant_job(app, "Mi Assistant Format Data + Storage", |tx, conn| {
                let log_tx = tx.clone();
                let mut yes = |warning: &str| {
                    send_line(&log_tx, warning);
                    true
                };
                format_data_storage(conn, &mut yes)
            });
        }
        if ui
            .add_enabled(!busy && format_ok, egui::Button::new("Wipe Data Storage"))
            .clicked()
        {
            app.miassistant_state.clear_yes_when_done = true;
            spawn_mi_assistant_job(app, "Mi Assistant Wipe Data Storage", |tx, conn| {
                let log_tx = tx.clone();
                let mut yes = |warning: &str| {
                    send_line(&log_tx, warning);
                    true
                };
                wipe_data_storage(conn, &mut yes)
            });
        }
    });

    // --- Format FRP: el token firmado lo pega el usuario.
    ui.separator();
    ui.label(egui::RichText::new("Format FRP").strong());
    ui.label("Pega el signedMiToken: viene del servidor de Xiaomi y ALEJA no lo genera. Sin token no funciona.");
    ui.horizontal(|ui| {
        ui.label("signedMiToken:");
        ui.add(
            egui::TextEdit::singleline(&mut app.miassistant_state.signed_mi_token)
                .desired_width(ui.available_width()),
        );
    });
    let token_ready = !app.miassistant_state.signed_mi_token.trim().is_empty();
    if panel_button_enabled(ui, !busy && token_ready, "Format FRP").clicked() {
        let token = app.miassistant_state.signed_mi_token.clone();
        spawn_mi_assistant_job(app, "Mi Assistant Format FRP", move |_tx, conn| {
            let outcome: FormatFrpOutcome = format_frp(conn, &token)?;
            Ok(format!(
                "Mi Token: {}\nFRP format response: {}",
                outcome.mitoken, outcome.response
            ))
        });
    }

    // --- Wipe EFS: sección propia, separada y bien visible.
    ui.separator();
    ui.label(egui::RichText::new("Wipe EFS — DAÑO PERMANENTE").strong());
    ui.label(WIPE_EFS_WARNING);
    ui.label("No hay backup posible desde este modo. No lo uses salvo que sepas exactamente lo que haces.");
    yes_field(ui, &mut app.miassistant_state.efs_yes);
    let efs_ok = yes_confirmed(&app.miassistant_state.efs_yes);
    if panel_button_enabled(ui, !busy && efs_ok, "Wipe EFS").clicked() {
        app.miassistant_state.clear_yes_when_done = true;
        spawn_mi_assistant_job(app, "Mi Assistant Wipe EFS", |tx, conn| {
            let log_tx = tx.clone();
            let mut yes = |warning: &str| {
                send_line(&log_tx, warning);
                true
            };
            wipe_efs(conn, &mut yes)
        });
    }

    // --- Reboots, shutdown y Get Minidump.
    ui.separator();
    ui.label(egui::RichText::new("Reboots y minidump").strong());
    ui.horizontal(|ui| {
        if ui.add_enabled(!busy, egui::Button::new("Reboot")).clicked() {
            spawn_mi_assistant_job(app, "Mi Assistant Reboot", |_tx, conn| reboot(conn));
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Reboot to recovery"))
            .clicked()
        {
            spawn_mi_assistant_job(app, "Mi Assistant Reboot to recovery", |_tx, conn| {
                reboot_recovery(conn)
            });
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Reboot to fastboot"))
            .clicked()
        {
            spawn_mi_assistant_job(app, "Mi Assistant Reboot to fastboot", |_tx, conn| {
                reboot_fastboot(conn)
            });
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Reboot to bootloader"))
            .clicked()
        {
            spawn_mi_assistant_job(app, "Mi Assistant Reboot to bootloader", |_tx, conn| {
                reboot_bootloader(conn)
            });
        }
    });
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Shutdown"))
            .clicked()
        {
            spawn_mi_assistant_job(app, "Mi Assistant Shutdown", |_tx, conn| shutdown(conn));
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Get Minidump"))
            .clicked()
        {
            spawn_mi_assistant_job(app, "Mi Assistant Get Minidump", |_tx, conn| {
                get_minidump(conn)
            });
        }
    });

    // --- List Files y Pull File (sync v2).
    ui.separator();
    ui.label(egui::RichText::new("List Files / Pull File").strong());
    ui.label("Para diagnosticar un flash abortado: List Files de /cache/ y Pull File de /cache/recovery/log (nunca last_log, que es solo el arranque).");
    ui.horizontal(|ui| {
        ui.label("Ruta remota:");
        ui.add(
            egui::TextEdit::singleline(&mut app.miassistant_state.list_path)
                .desired_width(ui.available_width()),
        );
    });
    if panel_button_enabled(ui, !busy, "List Files").clicked() {
        let path = app.miassistant_state.list_path.clone();
        spawn_mi_assistant_job(app, "Mi Assistant List Files", move |_tx, conn| {
            let entries = list_files(conn, &path)?;
            if entries.is_empty() {
                return Ok(format!("No entries in {path}."));
            }
            let mut out = format!("{} entries in {path}:", entries.len());
            for entry in &entries {
                out.push_str(&format!(
                    "\n{}{}  {} bytes",
                    if is_dir_mode(entry.mode) {
                        "<dir> "
                    } else {
                        ""
                    },
                    entry.name,
                    entry.size
                ));
            }
            Ok(out)
        });
    }
    ui.horizontal(|ui| {
        ui.label("Fichero remoto:");
        ui.add(
            egui::TextEdit::singleline(&mut app.miassistant_state.pull_remote)
                .desired_width(ui.available_width()),
        );
    });
    ui.label("Destino local:");
    save_file_field(ui, &mut app.miassistant_state.pull_dest, LOG_FILTERS, None);
    let pull_ready = !app.miassistant_state.pull_remote.trim().is_empty()
        && !app.miassistant_state.pull_dest.trim().is_empty();
    if panel_button_enabled(ui, !busy && pull_ready, "Pull File").clicked() {
        let remote = app.miassistant_state.pull_remote.clone();
        let dest = app.miassistant_state.pull_dest.clone();
        spawn_mi_assistant_job(app, "Mi Assistant Pull File", move |tx, conn| {
            let progress_tx = tx.clone();
            let mut next_report = 10 * 1024 * 1024u64;
            let total = pull_file(
                conn,
                &remote,
                Path::new(&dest),
                Some(&mut move |received| {
                    if received >= next_report {
                        send_line(
                            &progress_tx,
                            &format!("Pull File: {received} bytes received..."),
                        );
                        next_report += 10 * 1024 * 1024;
                    }
                }),
            )?;
            Ok(format!("Pull File OK: {total} bytes saved to {dest}"))
        });
    }

    if app.is_busy() {
        ui.label("En ejecución…");
    }

    // Ventana de confirmación del borrado del flash (si el
    // trabajo la pidió con el aviso exacto del servidor).
    show_flash_erase_confirm_window(app, ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_confirmed_needs_exact_yes() {
        assert!(yes_confirmed("YES"));
        assert!(yes_confirmed("  YES  "));
        assert!(!yes_confirmed("yes"));
        assert!(!yes_confirmed("Yes"));
        assert!(!yes_confirmed(""));
        assert!(!yes_confirmed("NO"));
    }

    #[test]
    fn default_state_points_at_cache_and_recovery_log() {
        let state = MiAssistantState::default();
        assert_eq!(state.list_path, "/cache/");
        assert_eq!(state.pull_remote, "/cache/recovery/log");
        assert!(state.zip_path.is_empty());
        assert!(state.signed_mi_token.is_empty());
        assert!(state.pull_dest.is_empty());
        assert!(state.format_yes.is_empty());
        assert!(state.efs_yes.is_empty());
        assert!(state.output.is_empty());
        assert!(state.last_pass_nr.is_none());
        assert!(!state.clear_yes_when_done);
        assert!(state.flash_confirm_rx.is_none());
        assert!(state.flash_confirm_open.is_none());
    }

    fn test_candidate(erase_verified: bool) -> RomCandidate {
        RomCandidate {
            md5: "93ea2232ed0000000000000000000000".to_string(),
            version: "OS2.0.210.0.VOGMIXM".to_string(),
            filename: "miui_TANZANITEGlobal_OS2.0.210.0.VOGMIXM_abc.zip".to_string(),
            download_url: "https://bigota.d.miui.com/OS2.0.210.0.VOGMIXM/miui_TANZANITEGlobal_OS2.0.210.0.VOGMIXM_abc.zip".to_string(),
            erase_verified,
        }
    }

    #[test]
    fn rom_erase_line_marks_unverified_erase() {
        // El Erase del listado viene sin autenticar
        // (erase_verified false): se muestra como "sin
        // verificar", sin inventar un valor.
        let line = rom_erase_line(&test_candidate(false));
        assert!(line.starts_with("Erase:"), "{line}");
        assert!(line.contains("sin verificar"), "{line}");
        let line = rom_erase_line(&test_candidate(true));
        assert!(line.contains("verificado"), "{line}");
        assert!(!line.contains("sin verificar"), "{line}");
    }
}
