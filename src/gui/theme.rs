use eframe::egui;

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

    ctx.set_visuals(visuals);
}
