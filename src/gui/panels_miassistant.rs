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
// se habilite; Wipe EFS tiene su propio campo YES y su
// propia sección, bien visible y separada, con el aviso de
// daño permanente (destruye el IMEI y la red para siempre,
// sin backup posible). El flash con Erase del servidor se
// pre-autoriza con la casilla "permitir borrado": el valor
// Erase solo se conoce tras validar con el servidor, así
// que sin la casilla el flash se niega antes de transferir
// nada. Format FRP no genera el token: el usuario pega el
// signedMiToken que viene del servidor de Xiaomi.
//
// El equipo tiene que estar en recovery → Connect with
// MiAssistant (el banner del CNXN es `sideload::`); el
// aviso "no es un Xiaomi (VID 0x2717)" se reutiliza de
// panels_xiaomi.rs. Antes de conectar, ALEJA mata el
// servidor adb solo (si no, el open falla con Access
// denied); ver docs/miassistant.md.

use std::path::Path;
use std::sync::mpsc::Sender;

use eframe::egui;

use super::logos::Brand;
use super::panels_adb::{send_block, send_line};
use super::panels_devices::{selected_device_line, show_output};
use super::panels_xiaomi::xiaomi_warning;
use super::pickers::{open_file_field, save_file_field, LOG_FILTERS, ZIP_FILTERS};
use crate::gui::app::{panel_button_enabled, GuiApp, JobEvent, JobOutput};
use crate::xiaomi::miassistant::{
    self, check_roms, flash_rom, format_cache, format_data, format_data_storage, format_frp,
    format_storage, get_minidump, list_files, pull_file, reboot, reboot_bootloader,
    reboot_fastboot, reboot_recovery, shutdown, sync::is_dir_mode, wipe_data_storage, wipe_efs,
    AdbConnection, FlashProgress, FormatFrpOutcome, MiAssistantError, WIPE_EFS_WARNING,
};

/// Estado propio del panel Mi Assistant. Vive en
/// GuiApp::miassistant_state.
pub struct MiAssistantState {
    /// Salida propia del último job de Mi Assistant.
    pub output: Vec<String>,
    /// ZIP del ROM para el flash (selector con rfd).
    pub zip_path: String,
    /// Pre-autorización del borrado que pida el servidor
    /// (campo `Erase` de la validación): sin ella, el flash
    /// se niega antes de transferir nada.
    pub allow_erase: bool,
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
}

impl Default for MiAssistantState {
    fn default() -> Self {
        Self {
            output: Vec::new(),
            zip_path: String::new(),
            allow_erase: false,
            signed_mi_token: String::new(),
            list_path: "/cache/".to_string(),
            pull_remote: "/cache/recovery/log".to_string(),
            pull_dest: String::new(),
            format_yes: String::new(),
            efs_yes: String::new(),
        }
    }
}

/// True si el campo de confirmación dice exactamente YES
/// (con espacios alrededor permitidos). Función pura para
/// poder probarla sin hardware ni GUI.
pub(crate) fn yes_confirmed(input: &str) -> bool {
    input.trim() == "YES"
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
                    "\n{} ({})\n  md5: {}\n  {}",
                    rom.version, rom.filename, rom.md5, rom.download_url
                ));
            }
            Ok(out)
        });
    }

    // --- Flash Official Recovery ROM.
    ui.separator();
    ui.label(egui::RichText::new("Flash Official Recovery ROM").strong());
    ui.label("Solo ROMs Recovery oficiales firmadas por Xiaomi y aprobadas por su servidor para este equipo. El flash dura minutos; el progreso llega en dos pasadas (1/2 Transferring, 2/2 Installing). Stop (arriba) lo para entre bloques: en la pasada 2 puede dejar el teléfono a medias.");
    open_file_field(ui, &mut app.miassistant_state.zip_path, ZIP_FILTERS, None);
    ui.checkbox(
        &mut app.miassistant_state.allow_erase,
        "Permitir el borrado si el servidor dice que este ROM borra datos (Erase)",
    );
    let zip_ready = !app.miassistant_state.zip_path.trim().is_empty();
    if panel_button_enabled(ui, !busy && zip_ready, "Flash ROM").clicked() {
        let zip_path = app.miassistant_state.zip_path.clone();
        let allow_erase = app.miassistant_state.allow_erase;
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
            // El YES del borrado ya se dio en el panel con
            // la casilla: el trabajo solo lee esa decisión.
            let mut confirm = |_warning: &str| allow_erase;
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
    // Storage). Los destructivos exigen teclear YES.
    ui.separator();
    ui.label(egui::RichText::new("Formats").strong());
    ui.label("Format Data / Storage / Data+Storage / Wipe Data Storage borran datos del teléfono. Format Cache no es destructivo.");
    yes_field(ui, &mut app.miassistant_state.format_yes);
    let format_ok = yes_confirmed(&app.miassistant_state.format_yes);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!busy && format_ok, egui::Button::new("Format Data"))
            .clicked()
        {
            app.miassistant_state.format_yes.clear();
            spawn_mi_assistant_job(app, "Mi Assistant Format Data", |_tx, conn| {
                let mut yes = |_warning: &str| true;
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
            app.miassistant_state.format_yes.clear();
            spawn_mi_assistant_job(app, "Mi Assistant Format Storage", |_tx, conn| {
                let mut yes = |_warning: &str| true;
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
            app.miassistant_state.format_yes.clear();
            spawn_mi_assistant_job(app, "Mi Assistant Format Data + Storage", |_tx, conn| {
                let mut yes = |_warning: &str| true;
                format_data_storage(conn, &mut yes)
            });
        }
        if ui
            .add_enabled(!busy && format_ok, egui::Button::new("Wipe Data Storage"))
            .clicked()
        {
            app.miassistant_state.format_yes.clear();
            spawn_mi_assistant_job(app, "Mi Assistant Wipe Data Storage", |_tx, conn| {
                let mut yes = |_warning: &str| true;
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
        app.miassistant_state.efs_yes.clear();
        spawn_mi_assistant_job(app, "Mi Assistant Wipe EFS", |_tx, conn| {
            let mut yes = |_warning: &str| true;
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
    show_output(ui, &app.miassistant_state.output, app.is_busy());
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
        assert!(!state.allow_erase);
        assert!(state.format_yes.is_empty());
        assert!(state.efs_yes.is_empty());
        assert!(state.output.is_empty());
    }
}
