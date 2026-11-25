use eframe::egui::{self, Color32, FontId, Frame, Margin, RichText, Stroke, TextStyle, Ui};
use my_memory::Provider;

pub const PAPER: Color32 = Color32::WHITE;
pub const SIDE: Color32 = Color32::from_rgb(239, 237, 234);
pub const CANVAS: Color32 = Color32::from_rgb(248, 247, 245);
pub const INK: Color32 = Color32::from_rgb(37, 33, 30);
pub const MUTED: Color32 = Color32::from_rgb(99, 92, 85);
pub const BORDER: Color32 = Color32::from_rgb(224, 219, 214);
pub const ORANGE: Color32 = Color32::from_rgb(184, 66, 13);
pub const PEACH: Color32 = Color32::from_rgb(253, 235, 219);
pub const BLUE: Color32 = Color32::from_rgb(49, 86, 143);
pub const RED: Color32 = Color32::from_rgb(170, 49, 42);
pub const GREEN: Color32 = Color32::from_rgb(35, 110, 73);

pub fn install(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.global_style_mut(|s| {
        s.visuals.override_text_color = Some(INK);
        s.visuals.weak_text_color = Some(MUTED);
        s.visuals.panel_fill = CANVAS;
        s.visuals.window_fill = PAPER;
        s.visuals.extreme_bg_color = PAPER;
        s.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., BORDER);
        s.visuals.widgets.inactive.weak_bg_fill = PAPER;
        s.visuals.widgets.inactive.bg_stroke = Stroke::new(1., BORDER);
        s.visuals.widgets.hovered.weak_bg_fill = SIDE;
        s.visuals.widgets.active.weak_bg_fill = PEACH;
        s.visuals.selection.bg_fill = PEACH;
        s.visuals.selection.stroke.color = ORANGE;
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(15.));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
        s.text_styles
            .insert(TextStyle::Small, FontId::proportional(13.));
        s.text_styles
            .insert(TextStyle::Heading, FontId::proportional(20.));
        s.spacing.item_spacing = egui::vec2(8., 8.);
        s.spacing.button_padding = egui::vec2(9., 5.);
        s.animation_time = 0.;
    });
}
pub fn frame(fill: Color32, x: i8, y: i8) -> Frame {
    Frame::new()
        .fill(fill)
        .inner_margin(Margin::symmetric(x, y))
}
pub fn provider(p: Provider) -> &'static str {
    match p {
        Provider::Claude => "Claude Code",
        Provider::Codex => "Codex",
    }
}
pub fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).size(13.).color(MUTED)
}
pub fn title(text: impl Into<String>) -> RichText {
    RichText::new(text).strong().size(17.)
}
pub fn primary(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(PAPER))
            .fill(ORANGE)
            .corner_radius(5.),
    )
}
pub fn date(value: Option<&str>) -> String {
    value.map_or_else(|| "날짜 미기록".into(), |v| v.chars().take(10).collect())
}
pub fn role(s: &str, p: Provider) -> &str {
    if s == "user" {
        "나"
    } else if s == "assistant" {
        provider(p)
    } else {
        s
    }
}
pub fn shortened(s: &str, n: usize) -> String {
    let mut chars = s.chars();
    let mut out: String = chars
        .by_ref()
        .take(n)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}
