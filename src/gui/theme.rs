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

/// Tema oscuro GitHub Dark (ver apply_github_dark).
///
/// Paleta de referencia evaluada 2026-12-10 (mockup
/// "Aether" de la conversación de Gemini, solo imagen
/// generada por IA, sin código): fondo #0B0D13, tarjetas
/// #131722, bordes #1E2538, acento índigo #6366F1,
/// esmeralda #10B981, radios de 10 px. No se adoptó
/// ningún token: el fondo es casi el mismo (#0B0D13 vs
/// #0D1117), sus tarjetas escalonan menos que el relleno
/// de card_frame (#1C2128), su borde tiene menos contraste
/// y el índigo/esmeralda cambiarían la identidad GitHub
/// del tema (acento azul #2F81F7) sin ganar legibilidad;
/// los radios 10 chocarían con el cromo Fluent de 6/8.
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

/// Tamaño del título de sección (ver section_title): el
/// mismo que el encabezado de egui, con peso fuerte (el
/// heading de egui no es negrita por defecto).
pub const SECTION_TITLE_SIZE: f32 = 18.0;

/// Relleno de las tarjetas (ver card_frame): un paso por
/// encima del fondo del panel, en los dos temas, para que
/// la tarjeta se distinga del panel sin cambiar de color.
/// Oscuro: panel #0D1117, superficie #161B22, tarjeta
/// #1C2128. Claro: panel #E9E7E2, superficie #F1F0EC,
/// tarjeta #F7F6F3 (sin blanco puro).
pub fn card_fill_color(dark_mode: bool) -> egui::Color32 {
    if dark_mode {
        egui::Color32::from_rgb(28, 33, 40)
    } else {
        egui::Color32::from_rgb(247, 246, 243)
    }
}

/// Marco de tarjeta compartido: relleno escalonado (ver
/// card_fill_color), borde fino de 1.0 px, esquinas de 8 y
/// padding interno de 12. El borde es el trazo de
/// noninteractive del tema (visible en los dos temas). Es
/// el marco que usan las tarjetas de la Portada, el panel
/// de dispositivos y los bloques agrupados de los paneles;
/// Frame::group de egui usa faint_bg_color (la superficie),
/// un paso menos que este.
pub fn card_frame_for(visuals: &egui::Visuals) -> egui::Frame {
    egui::Frame::new()
        .fill(card_fill_color(visuals.dark_mode))
        .stroke(egui::Stroke::new(
            1.0,
            visuals.widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
}

/// Como card_frame_for, con los Visuals del Ui que lo pinta.
pub fn card_frame(ui: &egui::Ui) -> egui::Frame {
    card_frame_for(ui.visuals())
}

/// Título de sección: mismo tamaño que el encabezado de
/// egui, con peso fuerte y sin el peso extra del heading.
/// Lo usan los encabezados de los paneles principales.
pub fn section_title(ui: &mut egui::Ui, title: &str) -> egui::Response {
    ui.label(egui::RichText::new(title).strong().size(SECTION_TITLE_SIZE))
}

/// Etiqueta secundaria: texto atenuado (weak_text_color
/// del tema) para notas, aclaraciones y subtítulos. No es
/// un color fijo: cambia con el tema.
pub fn secondary_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.label(egui::RichText::new(text).color(ui.visuals().weak_text_color()))
}

#[cfg(windows)]
fn system_font_path() -> Option<std::path::PathBuf> {
    // Segoe UI Variable (Windows 11) primero, Segoe UI
    // clásica después. Solo se lee del sistema: no se
    // empaqueta ningún archivo de fuente en el zip.
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    for name in ["SegUIVar.ttf", "segoeui.ttf"] {
        let path = std::path::Path::new(&windir).join("Fonts").join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// Instala la fuente del sistema como primera fuente
/// proporcional (Windows: Segoe UI Variable o Segoe UI),
/// si está disponible. Fail-soft: si no hay fuente del
/// sistema (Linux, o Windows sin el fichero), no hace
/// nada y queda la fuente por defecto de egui. Se llama
/// una sola vez al arrancar la GUI, no al cambiar de tema
/// (la fuente no depende del tema).
pub fn install_system_font(ctx: &egui::Context) {
    #[cfg(windows)]
    {
        let Some(path) = system_font_path() else {
            return;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "Segoe UI Variable".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            family.insert(0, "Segoe UI Variable".to_owned());
        }
        ctx.set_fonts(fonts);
    }
    #[cfg(not(windows))]
    {
        let _ = ctx;
    }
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
    fn card_fill_is_one_step_above_panel_fill() {
        // La tarjeta se distingue del panel en los dos
        // temas: un paso más clara, sin blanco puro en claro
        // ni negro plano en oscuro.
        let ctx = egui::Context::default();
        for theme in [Theme::Dark, Theme::Light] {
            apply_theme(&ctx, theme);
            let visuals = &ctx.global_style().visuals;
            let card = card_fill_color(visuals.dark_mode);
            let panel = visuals.panel_fill;
            assert_ne!(card, panel);
            assert!(card.r() >= panel.r());
            assert!(card.g() >= panel.g());
            assert!(card.b() >= panel.b());
            if visuals.dark_mode {
                assert!(card.r() > 0 || card.g() > 0 || card.b() > 0);
            } else {
                assert_ne!(card, egui::Color32::WHITE);
            }
        }
    }

    #[test]
    fn card_frame_has_thin_border_padding_and_radius() {
        // Borde fino de 1.0 px, esquinas de 8 y padding de
        // 12, con el relleno escalonado del tema.
        let ctx = egui::Context::default();
        for theme in [Theme::Dark, Theme::Light] {
            apply_theme(&ctx, theme);
            let visuals = &ctx.global_style().visuals;
            let frame = card_frame_for(visuals);
            assert_eq!(frame.fill, card_fill_color(visuals.dark_mode));
            assert_eq!(frame.stroke.width, 1.0);
            assert_eq!(
                frame.stroke.color,
                visuals.widgets.noninteractive.bg_stroke.color
            );
            assert_eq!(frame.corner_radius.nw, 8);
            assert_eq!(frame.corner_radius.ne, 8);
            assert_eq!(frame.corner_radius.sw, 8);
            assert_eq!(frame.corner_radius.se, 8);
            assert_eq!(frame.inner_margin.left, 12);
            assert_eq!(frame.inner_margin.right, 12);
            assert_eq!(frame.inner_margin.top, 12);
            assert_eq!(frame.inner_margin.bottom, 12);
        }
    }

    #[test]
    fn theme_switch_keeps_card_stepping() {
        // Al alternar temas no queda la tarjeta del otro
        // tema: el relleno es el del tema activo.
        let ctx = egui::Context::default();
        apply_theme(&ctx, Theme::Dark);
        let dark_card = card_fill_color(ctx.global_style().visuals.dark_mode);
        apply_theme(&ctx, Theme::Light);
        let light_card = card_fill_color(ctx.global_style().visuals.dark_mode);
        assert_ne!(dark_card, light_card);
        apply_theme(&ctx, Theme::Dark);
        assert_eq!(
            card_fill_color(ctx.global_style().visuals.dark_mode),
            dark_card
        );
    }

    #[test]
    fn section_title_and_secondary_label_render() {
        // Los helpers pintan sin pánico y devuelven su
        // respuesta; el título de sección es fuerte y más
        // grande que el cuerpo (14.0 por defecto).
        egui::__run_test_ui(|ui| {
            let title = section_title(ui, "Sección");
            assert!(title.rect.width() > 0.0);
            let secondary = secondary_label(ui, "Nota secundaria");
            assert!(secondary.rect.width() > 0.0);
            assert!(SECTION_TITLE_SIZE > 14.0);
        });
    }

    #[test]
    fn install_system_font_is_fail_soft() {
        // Sin fuente del sistema (Linux) no hace nada y no
        // entra en pánico; la familia proporcional sigue
        // teniendo las fuentes por defecto de egui. Las
        // fuentes solo existen dentro de un pass: el test
        // corre en __run_test_ui, no sobre un Context
        // virgen (ahí ctx.fonts entra en pánico).
        egui::__run_test_ui(|ui| {
            install_system_font(ui.ctx());
            ui.ctx().fonts(|fonts| {
                assert!(fonts.families().contains(&egui::FontFamily::Proportional));
            });
        });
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
