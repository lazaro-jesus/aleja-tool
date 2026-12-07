// stepper.rs — Stepper de pasos para los flujos guiados
// (tanda 5, lote 3).
//
// Un stepper REFLEJA el estado real del flujo, no lo dirige:
// la etapa actual se calcula con funciones puras a partir del
// estado del panel (ficheros elegidos, caché de inspección,
// petición pendiente, job en curso, salida del último job).
// Nada aquí toca spawn_job, los jobs ni la lógica de
// protocolos; solo presentación + gating de botones (que ya
// existía). Las etiquetas de los jobs se comparan por su
// texto (el mismo literal que usa el lanzamiento).

use eframe::egui;

use super::app::{job_outcome_color, JobOutcome};

/// Estado de una etapa del stepper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    /// Etapa ya superada.
    Done,
    /// Etapa en curso.
    Current,
    /// Etapa aún no alcanzada.
    Pending,
}

/// Dibuja el stepper horizontal: "1. Archivos ✓ → 2.
/// Particiones → 3. Plan → 4. Confirmar". `current` es el
/// índice (0-based) de la etapa en curso; las anteriores
/// salen hechas (✓ en verde) y las posteriores pendientes
/// (atenuadas). Con `finished` todas salen hechas. `current`
/// fuera de rango se recorta a la última etapa.
pub(crate) fn show_stepper(ui: &mut egui::Ui, labels: &[&str], current: usize, finished: bool) {
    if labels.is_empty() {
        return;
    }
    let current = current.min(labels.len() - 1);
    let dark_mode = ui.visuals().dark_mode;
    ui.horizontal_wrapped(|ui| {
        for (index, label) in labels.iter().enumerate() {
            let state = if finished || index < current {
                StepState::Done
            } else if index == current {
                StepState::Current
            } else {
                StepState::Pending
            };
            if index > 0 {
                ui.label("→");
            }
            match state {
                StepState::Done => {
                    let text = format!("{}. {} ✓", index + 1, label);
                    match job_outcome_color(JobOutcome::Ok, dark_mode) {
                        Some(color) => {
                            ui.colored_label(color, text);
                        }
                        None => {
                            ui.label(text);
                        }
                    }
                }
                StepState::Current => {
                    ui.label(egui::RichText::new(format!("{}. {}", index + 1, label)).strong());
                }
                StepState::Pending => {
                    ui.label(egui::RichText::new(format!("{}. {}", index + 1, label)).weak());
                }
            }
        }
    });
}

/// Etapa actual del flasheo Samsung por .tar: (índice
/// 0-based, terminado). Etapas: 0 Archivos, 1 Particiones,
/// 2 Plan, 3 Confirmar.
/// - `has_files`: al menos un slot activado con fichero.
/// - `partitions_resolved`: cada slot activado con fichero
///   tiene su inspección en caché con resultado OK.
/// - `plan_ready`: hay petición validada esperando
///   confirmación (tar_pending).
/// - `running`: el job de flasheo está en curso.
/// - `finished`: el último trabajo terminado fue el flasheo.
pub(crate) fn tar_flash_stage(
    has_files: bool,
    partitions_resolved: bool,
    plan_ready: bool,
    running: bool,
    finished: bool,
) -> (usize, bool) {
    if finished || running || plan_ready {
        // En curso la confirmación ya pasó, así que
        // "corriendo" también deja las etapas 2 y 3 superadas.
        return (3, finished);
    }
    if partitions_resolved {
        return (2, false);
    }
    if has_files {
        return (1, false);
    }
    (0, false)
}

/// Etapa actual de la limpieza con ceros de Odin: (índice
/// 0-based, terminado). Etapas: 0 PIT y backup, 1
/// Seleccionar, 2 Confirmar y escribir.
/// - `pit_listed`: la lista de particiones del PIT ya llegó.
/// - `has_selection`: al menos una partición elegida.
/// - `confirming`: la ventana de confirmación está abierta.
/// - `running`: el job de escritura con ceros está en curso.
/// - `finished`: el último trabajo terminado fue la escritura.
pub(crate) fn zero_overwrite_stage(
    pit_listed: bool,
    has_selection: bool,
    confirming: bool,
    running: bool,
    finished: bool,
) -> (usize, bool) {
    if finished || running || confirming || has_selection {
        return (2, finished);
    }
    if pit_listed {
        return (1, false);
    }
    (0, false)
}

/// Marcas de la cadena MTK leídas de la salida del job
/// (`da_output`, que se vacía al lanzar cada cadena), en un
/// solo recorrido: (chip info, DA, DA2, terminado). La línea
/// de chip info empieza por "hw code 0x", la de la DA por
/// "DA: " o "DA auto: ", "DA2 running" marca el arranque de
/// la DA2, y el fin es "DA finished": la cadena devuelve la
/// sesión viva (legacy o XFlash) y el llamador la termina
/// con finish(), que emite esa línea en los dos casos (la
/// vieja línea propia "XFlash DA finished" ya no se emite:
/// se quitó en el ítem 7b).
pub(crate) fn mtk_da_markers(output: &[String]) -> (bool, bool, bool, bool) {
    let mut saw_chip_info = false;
    let mut saw_da = false;
    let mut saw_da2 = false;
    let mut saw_finished = false;
    for line in output.iter() {
        if line.starts_with("hw code 0x") {
            saw_chip_info = true;
        } else if line.starts_with("DA: ") || line.starts_with("DA auto: ") {
            saw_da = true;
        } else if line == "DA2 running" {
            saw_da2 = true;
        } else if line == "DA finished" {
            saw_finished = true;
        }
    }
    (saw_chip_info, saw_da, saw_da2, saw_finished)
}

/// Etapa actual de la cadena MTK BROM→DA: (índice 0-based,
/// terminado). Etapas: 0 Puerto, 1 Chip info + DA, 2 DA2 +
/// flash info, 3 GPT/PMT. Los `saw_*` se leen de la salida
/// del job (da_output, que se vacía al lanzar cada cadena):
/// la línea de chip info empieza por "hw code 0x", la de la
/// DA por "DA: " o "DA auto: ", y "DA2 running" marca el
/// arranque de la DA2. La cadena termina en la lectura de
/// GPT/PMT (nombres en el estado) o en "DA finished".
/// - `device_ready`: hay equipo seleccionado en modo
///   Preloader/BROM.
/// - `running`: la cadena DA está en curso.
pub(crate) fn mtk_da_stage(
    device_ready: bool,
    running: bool,
    saw_chip_info: bool,
    saw_da: bool,
    saw_da2: bool,
    tables_ready: bool,
    saw_finished: bool,
) -> (usize, bool) {
    if tables_ready || saw_finished {
        return (3, true);
    }
    if saw_da2 {
        return (2, false);
    }
    if saw_da || saw_chip_info || running {
        return (1, false);
    }
    if !device_ready {
        return (0, false);
    }
    // Equipo en BROM/Preloader y DA por defecto: listo para
    // ejecutar la cadena (la etapa en curso es la cadena).
    (1, false)
}

#[cfg(test)]
mod tests {
    use super::{mtk_da_markers, mtk_da_stage, tar_flash_stage, zero_overwrite_stage};

    #[test]
    fn mtk_da_markers_recognizes_finish() {
        // Cadena completa por la ruta normal.
        let lines = [
            "hw code 0x0766 hw_code sub 0x8a00".to_string(),
            "DA: MTK_DA_V5.bin".to_string(),
            "DA2 running".to_string(),
            "DA finished".to_string(),
        ];
        assert_eq!(mtk_da_markers(&lines), (true, true, true, true));
        // La vieja línea "XFlash DA finished" ya no se emite
        // (la cadena devuelve la sesión viva y el llamador la
        // termina con finish(), que emite "DA finished" en los
        // dos casos): si apareciera, no cuenta como fin.
        let lines = ["XFlash DA finished".to_string()];
        assert_eq!(mtk_da_markers(&lines), (false, false, false, false));
        // Sin marcas: nada visto.
        let lines: [String; 0] = [];
        assert_eq!(mtk_da_markers(&lines), (false, false, false, false));
    }

    #[test]
    fn tar_flash_stage_advances_with_real_state() {
        // Sin ficheros: etapa Archivos.
        assert_eq!(
            tar_flash_stage(false, false, false, false, false),
            (0, false)
        );
        // Ficheros sin inspeccionar: etapa Particiones.
        assert_eq!(
            tar_flash_stage(true, false, false, false, false),
            (1, false)
        );
        // Inspeccionados: etapa Plan (listo para FLASH).
        assert_eq!(tar_flash_stage(true, true, false, false, false), (2, false));
        // Petición validada: etapa Confirmar.
        assert_eq!(tar_flash_stage(true, true, true, false, false), (3, false));
        // En curso (la confirmación ya pasó): también etapa
        // Confirmar, sin terminar.
        assert_eq!(tar_flash_stage(true, true, false, true, false), (3, false));
        // Terminado: todo hecho.
        assert_eq!(tar_flash_stage(true, true, false, false, true), (3, true));
        // Terminado manda sobre en curso.
        assert_eq!(tar_flash_stage(true, true, false, true, true), (3, true));
    }

    #[test]
    fn zero_overwrite_stage_advances_with_real_state() {
        // Sin PIT: etapa PIT y backup.
        assert_eq!(
            zero_overwrite_stage(false, false, false, false, false),
            (0, false)
        );
        // PIT listado: etapa Seleccionar.
        assert_eq!(
            zero_overwrite_stage(true, false, false, false, false),
            (1, false)
        );
        // Selección hecha: etapa Confirmar y escribir.
        assert_eq!(
            zero_overwrite_stage(true, true, false, false, false),
            (2, false)
        );
        // Ventana abierta o job en curso: misma etapa.
        assert_eq!(
            zero_overwrite_stage(true, true, true, false, false),
            (2, false)
        );
        assert_eq!(
            zero_overwrite_stage(true, true, false, true, false),
            (2, false)
        );
        // Terminado: todo hecho.
        assert_eq!(
            zero_overwrite_stage(true, true, false, false, true),
            (2, true)
        );
    }

    #[test]
    fn mtk_da_stage_advances_with_output_markers() {
        // Sin equipo en BROM/Preloader: etapa Puerto.
        assert_eq!(
            mtk_da_stage(false, false, false, false, false, false, false),
            (0, false)
        );
        // Equipo listo, sin correr: la etapa en curso es la
        // cadena (Chip info + DA).
        assert_eq!(
            mtk_da_stage(true, false, false, false, false, false, false),
            (1, false)
        );
        // Cadena en curso sin marcas aún: misma etapa (espera
        // del puerto / handshake BROM).
        assert_eq!(
            mtk_da_stage(true, true, false, false, false, false, false),
            (1, false)
        );
        // Chip info leída, luego DA elegida: sigue en la
        // etapa 1 (subida de la DA).
        assert_eq!(
            mtk_da_stage(true, true, true, false, false, false, false),
            (1, false)
        );
        assert_eq!(
            mtk_da_stage(true, true, true, true, false, false, false),
            (1, false)
        );
        // DA2 en marcha: etapa DA2 + flash info.
        assert_eq!(
            mtk_da_stage(true, true, true, true, true, false, false),
            (2, false)
        );
        // GPT/PMT leídas: todo hecho.
        assert_eq!(
            mtk_da_stage(true, false, true, true, true, true, false),
            (3, true)
        );
        // "DA finished" sin nombres de tabla (GPT vacía):
        // también terminado.
        assert_eq!(
            mtk_da_stage(true, false, true, true, true, false, true),
            (3, true)
        );
    }
}
