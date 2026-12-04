use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, RichText, Stroke,
    TextStyle, Ui,
};
use my_memory::Provider;

pub const PAPER: Color32 = Color32::WHITE;
pub const SIDE: Color32 = Color32::from_rgb(239, 237, 234);
pub const CANVAS: Color32 = Color32::from_rgb(246, 245, 243);
pub const INK: Color32 = Color32::from_rgb(31, 28, 26);
pub const MUTED: Color32 = Color32::from_rgb(102, 96, 90);
pub const SECONDARY: Color32 = Color32::from_rgb(82, 76, 71);
pub const BORDER: Color32 = Color32::from_rgb(227, 224, 220);
pub const BUTTON_BORDER: Color32 = Color32::from_rgb(216, 212, 207);
pub const NEUTRAL_SELECTED: Color32 = Color32::from_rgb(226, 222, 217);
pub const ORANGE: Color32 = Color32::from_rgb(200, 71, 11);
pub const PEACH: Color32 = Color32::from_rgb(253, 235, 221);
pub const MATCH: Color32 = Color32::from_rgb(251, 211, 180);
pub const BLUE: Color32 = Color32::from_rgb(47, 95, 158);
pub const RED: Color32 = Color32::from_rgb(179, 38, 30);
pub const ERROR_BG: Color32 = Color32::from_rgb(251, 233, 231);
pub const GREEN: Color32 = Color32::from_rgb(31, 122, 77);

const MEDIUM: &str = "IBM Plex Sans KR Medium";
const SEMIBOLD: &str = "IBM Plex Sans KR SemiBold";
const MONO_MEDIUM: &str = "IBM Plex Mono Medium";

fn named(size: f32, name: &'static str) -> FontId {
    FontId::new(size, FontFamily::Name(name.into()))
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let faces: [(&str, &[u8]); 5] = [
        (
            "IBM Plex Sans KR",
            include_bytes!("../../resources/fonts/IBMPlexSansKR-Regular.ttf"),
        ),
        (
            MEDIUM,
            include_bytes!("../../resources/fonts/IBMPlexSansKR-Medium.ttf"),
        ),
        (
            SEMIBOLD,
            include_bytes!("../../resources/fonts/IBMPlexSansKR-SemiBold.ttf"),
        ),
        (
            "IBM Plex Mono",
            include_bytes!("../../resources/fonts/IBMPlexMono-Regular.ttf"),
        ),
        (
            MONO_MEDIUM,
            include_bytes!("../../resources/fonts/IBMPlexMono-Medium.ttf"),
        ),
    ];
    for (name, data) in faces {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(data).into());
    }
    let proportional = fonts.families.get_mut(&FontFamily::Proportional).unwrap();
    proportional.insert(0, "IBM Plex Sans KR".into());
    let fallback = proportional.clone();
    for name in [MEDIUM, SEMIBOLD] {
        let mut family = fallback.clone();
        family.insert(0, name.into());
        fonts.families.insert(FontFamily::Name(name.into()), family);
    }
    let mono = fonts.families.get_mut(&FontFamily::Monospace).unwrap();
    mono.splice(0..0, ["IBM Plex Mono".into(), "IBM Plex Sans KR".into()]);
    let mut medium = mono.clone();
    medium.splice(0..0, [MONO_MEDIUM.into(), MEDIUM.into()]);
    fonts
        .families
        .insert(FontFamily::Name(MONO_MEDIUM.into()), medium);
    ctx.set_fonts(fonts);
}

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(egui::Theme::Light);
    ctx.global_style_mut(|s| {
        s.visuals.override_text_color = Some(INK);
        s.visuals.weak_text_color = Some(MUTED);
        s.visuals.panel_fill = CANVAS;
        s.visuals.window_fill = PAPER;
        s.visuals.extreme_bg_color = PAPER;
        s.visuals.hyperlink_color = BLUE;
        s.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., BORDER);
        s.visuals.widgets.inactive.weak_bg_fill = PAPER;
        s.visuals.widgets.inactive.bg_stroke = Stroke::new(1., BUTTON_BORDER);
        s.visuals.widgets.hovered.weak_bg_fill = SIDE;
        s.visuals.widgets.hovered.bg_stroke = Stroke::new(1., MUTED);
        s.visuals.widgets.active.weak_bg_fill = PEACH;
        s.visuals.selection.bg_fill = PEACH;
        s.visuals.selection.stroke.color = ORANGE;
        for (style, font) in [
            (TextStyle::Body, FontId::proportional(13.)),
            (TextStyle::Button, FontId::proportional(13.)),
            (TextStyle::Small, FontId::proportional(12.)),
            (TextStyle::Heading, named(20., SEMIBOLD)),
            (TextStyle::Monospace, FontId::monospace(12.)),
        ] {
            s.text_styles.insert(style, font);
        }
        s.spacing.item_spacing = egui::vec2(8., 6.);
        s.spacing.interact_size.y = 28.;
        s.spacing.button_padding = egui::vec2(10., 3.);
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
    RichText::new(text).size(12.).color(MUTED)
}
pub fn semibold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(named(size, SEMIBOLD))
}
pub fn medium(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(named(size, MEDIUM))
}
pub fn mono(text: impl Into<String>) -> RichText {
    RichText::new(text).font(FontId::monospace(12.))
}
pub fn mono_medium(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(named(size, MONO_MEDIUM))
}
pub fn title(text: impl Into<String>) -> RichText {
    semibold(text, 16.)
}
pub fn caption(text: impl Into<String>) -> RichText {
    semibold(text, 11.).color(MUTED)
}
pub fn card(fill: Color32, x: i8, y: i8) -> Frame {
    frame(fill, x, y)
        .stroke(Stroke::new(1., BORDER))
        .corner_radius(8.)
}
pub fn primary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(semibold(label, 13.).color(PAPER))
        .min_size(egui::vec2(0., 32.))
        .fill(ORANGE)
        .stroke(Stroke::NONE)
        .corner_radius(8.)
}
pub fn primary(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(primary_button(label))
}
pub fn chip(ui: &mut Ui, selected: bool, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .size(12.)
                .color(if selected { PAPER } else { INK }),
        )
        .selected(selected)
        .fill(if selected { INK } else { PAPER })
        .stroke(Stroke::new(1., if selected { INK } else { BUTTON_BORDER }))
        .corner_radius(14.),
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
