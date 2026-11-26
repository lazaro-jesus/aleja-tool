use eframe::egui;
use serde::{Deserialize, Serialize};

/// Tema de la interfaz. Se persiste en aleja-settings.json
/// junto al .exe (ver gui::settings); por defecto, oscuro
/// (el tema que ya tenía la herramienta).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

impl Theme {
    /// Etiqueta del botón que cambia al otro tema.
    pub fn toggle_label(self) -> &'static str {
        match self {
            Theme::Dark => "Tema claro",
            Theme::Light => "Tema oscuro",
        }
    }

    /// El tema opuesto.
    pub fn toggled(self) -> Theme {
        match self {
            Theme::Dark => Theme::Light,
            Theme::Light => Theme::Dark,
        }
    }
}

/// Aplica el tema dado al contexto: cambia la preferencia
/// de tema (claro/oscuro) y pone los Visuals de ese tema.
pub fn apply_theme(ctx: &egui::Context, theme: Theme) {
    ctx.set_theme(match theme {
        Theme::Dark => egui::ThemePreference::Dark,
        Theme::Light => egui::ThemePreference::Light,
    });
    match theme {
        Theme::Dark => apply_github_dark(ctx),
        Theme::Light => apply_fluent_light(ctx),
    }
}

/// Cromo Fluent compartido por los dos temas: esquinas
/// redondeadas y espaciado consistente. Los colores los pone
/// cada tema; esto solo toca radios y espaciado, así que el
/// oscuro y el claro se ven igual de "Windows". El espaciado
/// vive en Style (uno por tema), así que se fija en los dos.
fn apply_fluent_chrome(ctx: &egui::Context, visuals: &mut egui::Visuals) {
    let radius = egui::CornerRadius::same(6);
    visuals.window_corner_radius = egui::CornerRadius::same(8);
    visuals.menu_corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.noninteractive.corner_radius = radius;
    visuals.widgets.inactive.corner_radius = radius;
    visuals.widgets.hovered.corner_radius = radius;
    visuals.widgets.active.corner_radius = radius;
    visuals.widgets.open.corner_radius = radius;
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
            style.spacing.indent = 18.0;
        });
    }
}

pub(super) fn apply_github_dark(ctx: &egui::Context) {
    let background = egui::Color32::from_rgb(13, 17, 23);
    let surface = egui::Color32::from_rgb(22, 27, 34);
    let control = egui::Color32::from_rgb(33, 38, 45);
    let hover = egui::Color32::from_rgb(48, 54, 61);
    let border = egui::Color32::from_rgb(48, 54, 61);
    let text = egui::Color32::from_rgb(230, 237, 243);
    let blue = egui::Color32::from_rgb(47, 129, 247);

    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(text);
    visuals.panel_fill = background;
    visuals.window_fill = surface;
    visuals.faint_bg_color = surface;
    visuals.extreme_bg_color = egui::Color32::from_rgb(1, 4, 9);
    visuals.code_bg_color = surface;
    visuals.hyperlink_color = egui::Color32::from_rgb(88, 166, 255);
    visuals.warn_fg_color = egui::Color32::from_rgb(210, 153, 34);
    visuals.error_fg_color = egui::Color32::from_rgb(248, 81, 73);
    visuals.selection.bg_fill = egui::Color32::from_rgb(31, 111, 235);
    visuals.selection.stroke = egui::Stroke::new(1.0, blue);

    visuals.widgets.noninteractive.bg_fill = background;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, border);
    visuals.widgets.noninteractive.fg_stroke.color = text;
    visuals.widgets.inactive.bg_fill = control;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, border);
    visuals.widgets.inactive.fg_stroke.color = text;
    visuals.widgets.hovered.bg_fill = hover;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, blue);
    visuals.widgets.hovered.fg_stroke.color = text;
    visuals.widgets.active.bg_fill = blue;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, blue);
    visuals.widgets.active.fg_stroke.color = egui::Color32::WHITE;
    visuals.widgets.open.bg_fill = surface;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0, border);
    visuals.widgets.open.fg_stroke.color = text;

    apply_fluent_chrome(ctx, &mut visuals);
    ctx.set_visuals_of(egui::Theme::Dark, visuals);
}

/// Tema claro estilo Fluent (Windows 11): fondos claros,
/// texto oscuro y acento azul Windows. Espejo de
/// apply_github_dark con los mismos radios y espaciados
/// (los pone apply_fluent_chrome en ambos).
pub fn apply_fluent_light(ctx: &egui::Context) {
    let background = egui::Color32::from_rgb(243, 243, 243);
    let surface = egui::Color32::from_rgb(251, 251, 251);
    let control = egui::Color32::from_rgb(255, 255, 255);
    let hover = egui::Color32::from_rgb(234, 234, 234);
    let border = egui::Color32::from_rgb(224, 224, 224);
    let text = egui::Color32::from_rgb(27, 27, 27);
    let blue = egui::Color32::from_rgb(0, 120, 212);

    let mut visuals = egui::Visuals::light();
    visuals.override_text_color = Some(text);
    visuals.panel_fill = background;
    visuals.window_fill = surface;
    visuals.faint_bg_color = surface;
    visuals.extreme_bg_color = egui::Color32::from_rgb(255, 255, 255);
    visuals.code_bg_color = surface;
    visuals.hyperlink_color = egui::Color32::from_rgb(0, 103, 184);
    visuals.warn_fg_color = egui::Color32::from_rgb(157, 93, 0);
    visuals.error_fg_color = egui::Color32::from_rgb(196, 43, 28);
    visuals.selection.bg_fill = egui::Color32::from_rgb(0, 120, 212);
    visuals.selection.stroke = egui::Stroke::new(1.0, blue);

    visuals.widgets.noninteractive.bg_fill = background;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, border);
    visuals.widgets.noninteractive.fg_stroke.color = text;
    visuals.widgets.inactive.bg_fill = control;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, border);
    visuals.widgets.inactive.fg_stroke.color = text;
    visuals.widgets.hovered.bg_fill = hover;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, blue);
    visuals.widgets.hovered.fg_stroke.color = text;
    visuals.widgets.active.bg_fill = blue;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, blue);
    visuals.widgets.active.fg_stroke.color = egui::Color32::WHITE;
    visuals.widgets.open.bg_fill = surface;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0, border);
    visuals.widgets.open.fg_stroke.color = text;

    apply_fluent_chrome(ctx, &mut visuals);
    ctx.set_visuals_of(egui::Theme::Light, visuals);
}

/// Color de texto de error según el tema. En modo claro los
/// colores claros (LIGHT_RED, YELLOW, LIGHT_GREEN) apenas se
/// leen sobre fondo #F3F3F3/#FBFBFB, así que se usan las
/// variantes oscuras; en modo oscuro se mantienen los
/// colores originales. Son los mismos pares que usan el
/// clasificador de líneas del registro y el resultado de
/// los jobs (ver panels_devices y app::job_outcome_color).
pub fn error_text_color(dark_mode: bool) -> egui::Color32 {
    if dark_mode {
        egui::Color32::LIGHT_RED
    } else {
        egui::Color32::DARK_RED
    }
}

/// Color de texto de aviso según el tema (ver
/// error_text_color).
pub fn warning_text_color(dark_mode: bool) -> egui::Color32 {
    if dark_mode {
        egui::Color32::YELLOW
    } else {
        // Amarillo oscuro (no hay DARK_YELLOW en ecolor):
        // legible sobre blanco, distinto del rojo y el verde.
        egui::Color32::from_rgb(128, 96, 0)
    }
}

/// Color de texto de éxito según el tema (ver
/// error_text_color).
pub fn ok_text_color(dark_mode: bool) -> egui::Color32 {
    if dark_mode {
        egui::Color32::LIGHT_GREEN
    } else {
        egui::Color32::DARK_GREEN
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_toggle_label_and_round_trip() {
        assert_eq!(Theme::Dark.toggle_label(), "Tema claro");
        assert_eq!(Theme::Light.toggle_label(), "Tema oscuro");
        assert_eq!(Theme::Dark.toggled(), Theme::Light);
        assert_eq!(Theme::Light.toggled(), Theme::Dark);
        assert_eq!(Theme::default(), Theme::Dark);
    }

    #[test]
    fn theme_serializes_as_short_string() {
        assert_eq!(
            serde_json::to_string(&Theme::Dark).unwrap_or_default(),
            "\"Dark\""
        );
        assert_eq!(
            serde_json::from_str::<Theme>("\"Light\"").unwrap_or_default(),
            Theme::Light
        );
        // Un valor desconocido no tumba la carga: cae al
        // tema por defecto (oscuro).
        assert_eq!(
            serde_json::from_str::<Theme>("\"Sepia\"").unwrap_or_default(),
            Theme::Dark
        );
    }

    #[test]
    fn status_text_colors_differ_by_theme() {
        assert_eq!(error_text_color(true), egui::Color32::LIGHT_RED);
        assert_eq!(error_text_color(false), egui::Color32::DARK_RED);
        assert_eq!(warning_text_color(true), egui::Color32::YELLOW);
        assert_eq!(
            warning_text_color(false),
            egui::Color32::from_rgb(128, 96, 0)
        );
        assert_eq!(ok_text_color(true), egui::Color32::LIGHT_GREEN);
        assert_eq!(ok_text_color(false), egui::Color32::DARK_GREEN);
    }

    #[test]
    fn apply_theme_switches_visuals_without_residue() {
        // Cada tema construye sus Visuals desde el
        // predeterminado de egui (Visuals::dark/light) y se
        // guarda por tema: al alternar no queda nada del
        // otro tema. Se comprueba sin backend, con un
        // Context por defecto.
        let ctx = egui::Context::default();
        apply_theme(&ctx, Theme::Dark);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(
            ctx.global_style().visuals.panel_fill,
            egui::Color32::from_rgb(13, 17, 23)
        );
        apply_theme(&ctx, Theme::Light);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        assert_eq!(
            ctx.global_style().visuals.panel_fill,
            egui::Color32::from_rgb(243, 243, 243)
        );
        // Volver a oscuro restaura el fondo oscuro exacto,
        // no un híbrido con restos del claro.
        apply_theme(&ctx, Theme::Dark);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(
            ctx.global_style().visuals.panel_fill,
            egui::Color32::from_rgb(13, 17, 23)
        );
    }
}
