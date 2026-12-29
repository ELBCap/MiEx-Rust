//! Colours, fonts and small widgets.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Response, RichText, Shadow, Stroke,
    TextStyle, Theme, Ui, Visuals,
};
use std::sync::Arc;

/// Marks the selection and the export, nothing else.
pub const ACCENT: Color32 = Color32::from_rgb(232, 100, 60);
const ACCENT_BUTTON: Color32 = Color32::from_rgb(194, 71, 34);
/// The full detail area on the map.
pub const DETAIL: Color32 = Color32::from_rgb(120, 190, 235);

const STRONG: &str = "strong";

struct Palette {
    panel: Color32,
    raised: Color32,
    field: Color32,
    widget: Color32,
    hovered: Color32,
    pressed: Color32,
    line: Color32,
    text: Color32,
    weak: Color32,
    strong: Color32,
    selected: Color32,
    warning: Color32,
    error: Color32,
}

const DARK: Palette = Palette {
    panel: Color32::from_rgb(35, 34, 32),
    raised: Color32::from_rgb(43, 41, 38),
    field: Color32::from_rgb(25, 24, 22),
    widget: Color32::from_rgb(56, 53, 49),
    hovered: Color32::from_rgb(70, 67, 62),
    pressed: Color32::from_rgb(82, 78, 72),
    line: Color32::from_rgb(62, 59, 54),
    text: Color32::from_rgb(222, 217, 209),
    weak: Color32::from_rgb(162, 155, 145),
    strong: Color32::from_rgb(247, 244, 239),
    selected: Color32::from_rgb(84, 80, 73),
    warning: Color32::from_rgb(232, 184, 96),
    error: Color32::from_rgb(240, 128, 112),
};

const LIGHT: Palette = Palette {
    panel: Color32::from_rgb(245, 243, 239),
    raised: Color32::from_rgb(252, 251, 249),
    field: Color32::from_rgb(255, 255, 255),
    widget: Color32::from_rgb(227, 223, 216),
    hovered: Color32::from_rgb(215, 210, 201),
    pressed: Color32::from_rgb(201, 195, 185),
    line: Color32::from_rgb(208, 203, 194),
    text: Color32::from_rgb(52, 48, 43),
    weak: Color32::from_rgb(103, 96, 87),
    strong: Color32::from_rgb(24, 21, 18),
    selected: Color32::from_rgb(205, 199, 188),
    warning: Color32::from_rgb(138, 90, 0),
    error: Color32::from_rgb(176, 42, 28),
};

/// What lies behind the map where nothing is generated.
pub fn map_background(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(22, 21, 19)
    } else {
        Color32::from_rgb(222, 218, 210)
    }
}

fn visuals(palette: &Palette, mut base: Visuals) -> Visuals {
    let line = Stroke::new(1.0, palette.line);
    let radius = CornerRadius::same(3);
    let widgets = &mut base.widgets;
    let states = [
        (&mut widgets.noninteractive, palette.panel, palette.text, line),
        (&mut widgets.inactive, palette.widget, palette.text, Stroke::NONE),
        (&mut widgets.hovered, palette.hovered, palette.strong, Stroke::NONE),
        (&mut widgets.active, palette.pressed, palette.strong, Stroke::new(1.0, palette.weak)),
        (&mut widgets.open, palette.hovered, palette.strong, Stroke::NONE),
    ];
    for (state, fill, text, stroke) in states {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.fg_stroke = Stroke::new(1.3, text);
        state.bg_stroke = stroke;
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
    // Only checkboxes and the like use this one, and they need an outline to be seen.
    widgets.inactive.bg_stroke = Stroke::new(1.0, palette.pressed);
    base.selection.bg_fill = palette.selected;
    base.selection.stroke = Stroke::new(1.0, palette.strong);
    base.weak_text_color = Some(palette.weak);
    base.panel_fill = palette.panel;
    base.window_fill = palette.raised;
    base.window_stroke = line;
    base.window_corner_radius = CornerRadius::same(5);
    base.menu_corner_radius = CornerRadius::same(4);
    base.window_shadow = Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(70) };
    base.popup_shadow = Shadow { offset: [0, 2], blur: 8, spread: 0, color: Color32::from_black_alpha(60) };
    base.extreme_bg_color = palette.field;
    base.faint_bg_color = palette.raised;
    base.warn_fg_color = palette.warning;
    base.error_fg_color = palette.error;
    base.hyperlink_color = palette.strong;
    base.text_cursor.stroke = Stroke::new(1.5, palette.strong);
    base.indent_has_left_vline = false;
    base
}

fn system_font(name: &str) -> Option<FontData> {
    let folder = std::env::var_os("SystemRoot")?;
    let path = std::path::Path::new(&folder).join("Fonts").join(name);
    Some(FontData::from_owned(std::fs::read(path).ok()?))
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let strong = FontFamily::Name(STRONG.into());
    for (family, file) in [(FontFamily::Proportional, "segoeui.ttf"), (strong, "seguisb.ttf")] {
        let mut names = fallback.clone();
        if let Some(data) = system_font(file) {
            fonts.font_data.insert(file.to_owned(), Arc::new(data));
            names.insert(0, file.to_owned());
        }
        fonts.families.insert(family, names);
    }
    fonts
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.style_mut_of(Theme::Dark, |style| style.visuals = visuals(&DARK, Visuals::dark()));
    ctx.style_mut_of(Theme::Light, |style| style.visuals = visuals(&LIGHT, Visuals::light()));
    ctx.all_styles_mut(|style| {
        let strong = FontFamily::Name(STRONG.into());
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Heading, FontId::new(16.0, strong)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(9.0, 4.0);
        style.spacing.interact_size = egui::vec2(36.0, 26.0);
        style.spacing.window_margin = egui::Margin::same(14);
        style.spacing.icon_width = 16.0;
        style.spacing.icon_width_inner = 10.0;
        style.spacing.combo_width = 60.0;
        style.spacing.scroll.floating = false;
        style.spacing.scroll.bar_width = 8.0;
        style.interaction.selectable_labels = false;
        style.interaction.tooltip_delay = 0.4;
        style.animation_time = 0.08;
    });
}

pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).family(FontFamily::Name(STRONG.into()))
}

/// The one button of a view that does what the view is for.
pub fn primary_button(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        let states = [(&mut widgets.inactive, 1.0), (&mut widgets.hovered, 1.12), (&mut widgets.active, 0.88)];
        for (state, light) in states {
            let [r, g, b, _] = ACCENT_BUTTON.to_array().map(|c| (f32::from(c) * light).min(255.0) as u8);
            state.weak_bg_fill = Color32::from_rgb(r, g, b);
            state.fg_stroke.color = Color32::WHITE;
        }
        ui.add_enabled(enabled, egui::Button::new(strong(text)))
    })
    .inner
}

/// A label on the left and its control on the right, aligned across rows.
pub fn row<R>(ui: &mut Ui, label: &str, help: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let width = 104.0;
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, ui.spacing().interact_size.y), egui::Sense::hover());
        let color = ui.visuals().text_color();
        let font = TextStyle::Body.resolve(ui.style());
        ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, label, font, color);
        if !help.is_empty() {
            response.on_hover_text(help);
        }
        control(ui)
    })
    .inner
}
