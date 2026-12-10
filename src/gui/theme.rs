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

/// Botón del conmutador de tema con icono dibujado (sol o
/// luna) en vez de texto: la fuente de egui no trae esos
/// glifos, así que se pintan con el painter. El icono es el
/// del tema AL QUE SE CAMBIA (sol en oscuro, luna en claro),
/// igual que la etiqueta de antes ("Tema claro" en oscuro).
/// Devuelve la respuesta del botón; el llamador decide el
/// clic (cambiar el tema y persistirlo).
pub fn theme_toggle_button(ui: &mut egui::Ui, theme: Theme) -> egui::Response {
    let response = ui
        .add_sized(egui::Vec2::splat(28.0), egui::Button::new(""))
        .on_hover_text(theme.toggle_label());
    let style = if response.is_pointer_button_down_on() {
        ui.visuals().widgets.active
    } else if response.hovered() {
        ui.visuals().widgets.hovered
    } else {
        ui.visuals().widgets.inactive
    };
    let fg = style.fg_stroke.color;
    let bg = style.bg_fill;
    let painter = ui.painter();
    let center = response.rect.center();
    match theme {
        Theme::Dark => {
            // Sol: disco + 8 rayos.
            painter.circle_filled(center, 5.5, fg);
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::FRAC_PI_4;
                let dir = egui::Vec2::new(angle.cos(), angle.sin());
                painter.line_segment(
                    [center + dir * 8.0, center + dir * 11.0],
                    egui::Stroke::new(1.5, fg),
                );
            }
        }
        Theme::Light => {
            // Luna creciente: disco y un hueco descentrado
            // con el color de fondo del botón.
            painter.circle_filled(center, 7.0, fg);
            painter.circle_filled(center + egui::vec2(3.0, -2.0), 6.0, bg);
        }
    }
    response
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
///
/// Sin blanco puro: el claro anterior (#F3F3F3 de fondo,
/// controles #FFFFFF) cegaba. La paleta es un gris cálido
/// suave (fondo #E9E7E2, controles #F6F5F2), claramente
/// clara sin ser ultra blanca.
pub fn apply_fluent_light(ctx: &egui::Context) {
    let background = egui::Color32::from_rgb(233, 231, 226);
    let surface = egui::Color32::from_rgb(241, 240, 236);
    let control = egui::Color32::from_rgb(246, 245, 242);
    let hover = egui::Color32::from_rgb(227, 225, 219);
    let border = egui::Color32::from_rgb(210, 208, 201);
    let text = egui::Color32::from_rgb(27, 27, 27);
    let blue = egui::Color32::from_rgb(0, 120, 212);

    let mut visuals = egui::Visuals::light();
    visuals.override_text_color = Some(text);
    visuals.panel_fill = background;
    visuals.window_fill = surface;
    visuals.faint_bg_color = surface;
    visuals.extreme_bg_color = background;
    visuals.code_bg_color = surface;
    visuals.hyperlink_color = egui::Color32::from_rgb(0, 103, 184);
    visuals.warn_fg_color = egui::Color32::from_rgb(157, 93, 0);
    visuals.error_fg_color = egui::Color32::from_rgb(196, 43, 28);
    visuals.selection.bg_fill = egui::Color32::from_rgb(0, 120, 212);
    visuals.selection.stroke = egui::Stroke::new(1.0, blue);

    visuals.widgets.noninteractive.bg_fill = background;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, border);
    // El separador (ui.separator()) usa el trazo de
    // noninteractive: con #D2D0C9 sobre #E9E7E2 no se veía
    // la línea. Gris 190, el valor por defecto del tema
    // claro de egui; los bordes de controles siguen en
    // #D2D0C9, que ahí sí se leen.
    visuals.widgets.noninteractive.bg_stroke =
        egui::Stroke::new(1.0, egui::Color32::from_rgb(190, 190, 190));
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
/// leen sobre fondo #E9E7E2/#F1F0EC, así que se usan las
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
            egui::Color32::from_rgb(233, 231, 226)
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

    #[test]
    fn light_separator_is_visible_on_light_panel() {
        // El separador usa noninteractive.bg_stroke: con
        // #E0E0E0 sobre #F3F3F3 no se veía. El trazo tiene
        // que ser claramente más oscuro que el fondo del
        // panel (al menos 30 niveles por canal).
        let ctx = egui::Context::default();
        apply_theme(&ctx, Theme::Light);
        let visuals = &ctx.global_style().visuals;
        let stroke = visuals.widgets.noninteractive.bg_stroke.color;
        let panel = visuals.panel_fill;
        assert!(stroke.r() as u16 + 30 <= panel.r() as u16);
        assert!(stroke.g() as u16 + 30 <= panel.g() as u16);
        assert!(stroke.b() as u16 + 30 <= panel.b() as u16);
        // Y el oscuro sigue con su borde tenue (no se tocó).
        apply_theme(&ctx, Theme::Dark);
        let visuals = &ctx.global_style().visuals;
        assert_eq!(
            visuals.widgets.noninteractive.bg_stroke.color,
            egui::Color32::from_rgb(48, 54, 61)
        );
    }
}
