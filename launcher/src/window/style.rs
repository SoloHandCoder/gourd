//! Colours and the few widgets that every screen uses.
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Response, RichText, Sense, Spinner, Stroke, TextStyle, Theme, Ui, Vec2,
    vec2,
};

#[derive(Clone, Copy)]
pub struct Palette {
    pub back: Color32,
    pub card: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub gourd: Color32,
    pub green: Color32,
    pub red: Color32,
    pub yellow: Color32,
    /// Behind white text.
    pub go: Color32,
    pub halt: Color32,
}

const DARK: Palette = Palette {
    back: Color32::from_rgb(0x15, 0x18, 0x14),
    card: Color32::from_rgb(0x1f, 0x23, 0x1d),
    line: Color32::from_rgb(0x36, 0x3d, 0x33),
    text: Color32::from_rgb(0xe9, 0xec, 0xe4),
    dim: Color32::from_rgb(0xa2, 0xaa, 0x9b),
    gourd: Color32::from_rgb(0xec, 0x9a, 0x3f),
    green: Color32::from_rgb(0x8c, 0xc4, 0x68),
    red: Color32::from_rgb(0xf0, 0x80, 0x70),
    yellow: Color32::from_rgb(0xe6, 0xbd, 0x55),
    go: Color32::from_rgb(0x44, 0x7d, 0x30),
    halt: Color32::from_rgb(0xa8, 0x3d, 0x30),
};
const LIGHT: Palette = Palette {
    back: Color32::from_rgb(0xf3, 0xf4, 0xee),
    card: Color32::from_rgb(0xff, 0xff, 0xff),
    line: Color32::from_rgb(0xd5, 0xd9, 0xcc),
    text: Color32::from_rgb(0x20, 0x24, 0x1d),
    dim: Color32::from_rgb(0x5e, 0x66, 0x58),
    gourd: Color32::from_rgb(0xd0, 0x74, 0x1c),
    green: Color32::from_rgb(0x3a, 0x76, 0x27),
    red: Color32::from_rgb(0xb0, 0x35, 0x28),
    yellow: Color32::from_rgb(0x86, 0x5e, 0x00),
    go: Color32::from_rgb(0x3a, 0x76, 0x27),
    halt: Color32::from_rgb(0xb0, 0x35, 0x28),
};

pub fn palette(ui: &Ui) -> Palette {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

pub fn apply(ctx: &egui::Context) {
    for (theme, p) in [(Theme::Dark, DARK), (Theme::Light, LIGHT)] {
        ctx.style_mut_of(theme, |s| {
            for (style, size) in [(TextStyle::Body, 15.0), (TextStyle::Button, 15.0), (TextStyle::Small, 12.5), (TextStyle::Heading, 25.0)] {
                s.text_styles.insert(style, FontId::proportional(size));
            }
            s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
            s.spacing.item_spacing = vec2(8.0, 8.0);
            s.spacing.button_padding = vec2(12.0, 6.0);
            s.spacing.interact_size.y = 30.0;
            let v = &mut s.visuals;
            v.panel_fill = p.back;
            v.window_fill = p.card;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.extreme_bg_color = p.back;
            v.override_text_color = Some(p.text);
            v.hyperlink_color = p.gourd;
            v.selection.bg_fill = p.go.gamma_multiply(0.55);
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.line);
            v.widgets.inactive.weak_bg_fill = p.card;
            v.widgets.hovered.weak_bg_fill = p.line;
            for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
                w.corner_radius = CornerRadius::same(6);
            }
        });
    }
}

pub fn card<R>(ui: &mut Ui, padding: i8, content: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    let frame = Frame::new().fill(p.card).stroke(Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::same(padding));
    frame.show(ui, content).inner
}

pub fn dim(ui: &mut Ui, text: impl Into<String>) -> Response {
    let color = palette(ui).dim;
    ui.label(RichText::new(text).color(color))
}
pub fn small(ui: &mut Ui, text: impl Into<String>) -> Response {
    let color = palette(ui).dim;
    ui.label(RichText::new(text).color(color).small())
}
/// A headline in a card.
pub fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(16.0).strong());
}

/// A coloured message with a bar at its left.
pub fn notice(ui: &mut Ui, color: Color32, text: &str) -> Response {
    let r = Frame::new().inner_margin(Margin { left: 14, right: 4, top: 4, bottom: 4 }).show(ui, |ui| ui.add(egui::Label::new(text).wrap()));
    let rect = r.response.rect;
    ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, vec2(4.0, rect.height())), 2.0, color);
    r.response
}

pub fn filled(ui: &mut Ui, text: &str, fill: Color32, size: Vec2) -> Response {
    let button = egui::Button::new(RichText::new(text).color(Color32::WHITE).size(17.0)).fill(fill).stroke(Stroke::NONE);
    ui.add_sized(size, button)
}

/// The two answers to a question, also given by the keys Y and N.
pub fn yes_no(ui: &mut Ui, yes: &str, no: &str) -> Option<bool> {
    let fill = palette(ui).go;
    choose(ui, fill, yes, no)
}
pub fn choose(ui: &mut Ui, fill: Color32, yes: &str, no: &str) -> Option<bool> {
    let size = vec2(150.0, 44.0);
    let clicked = ui
        .horizontal(|ui| {
            let y = filled(ui, &format!("{yes}  (Y)"), fill, size).clicked();
            let n = ui.add(egui::Button::new(RichText::new(format!("{no}  (N)")).size(17.0)).min_size(size)).clicked();
            if y { Some(true) } else { n.then_some(false) }
        })
        .inner;
    clicked.or_else(|| if pressed(ui, Key::Y) { Some(true) } else { pressed(ui, Key::N).then_some(false) })
}

/// A key held down counts once, so it can't answer the next question as well.
fn pressed(ui: &Ui, wanted: Key) -> bool {
    ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key, pressed: true, repeat: false, .. } if *key == wanted)))
}

/// The logo: two round bodies and a stem.
pub fn logo(ui: &mut Ui, size: f32) {
    let p = palette(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * size;
    let paint = ui.painter();
    paint.line_segment([at(0.5, 0.2), at(0.6, 0.04)], Stroke::new(size * 0.09, p.green));
    paint.circle_filled(at(0.5, 0.34), size * 0.18, p.gourd);
    paint.circle_filled(at(0.5, 0.69), size * 0.29, p.gourd);
    paint.circle_filled(at(0.4, 0.6), size * 0.06, Color32::from_white_alpha(110));
}

/// The same logo as a picture for the task bar.
pub fn icon() -> egui::IconData {
    const N: usize = 64;
    let inside = |x: f32, y: f32, cx: f32, cy: f32, r: f32| (x - cx).powi(2) + (y - cy).powi(2) < r * r;
    let mut rgba = Vec::with_capacity(N * N * 4);
    for i in 0..N * N {
        let (x, y) = ((i % N) as f32 / N as f32, (i / N) as f32 / N as f32);
        let stem = y < 0.22 && (x - 0.6 + (y - 0.04) * 0.6).abs() < 0.05;
        let body = inside(x, y, 0.5, 0.34, 0.18) || inside(x, y, 0.5, 0.69, 0.29);
        let color = if body { DARK.gourd } else { DARK.green };
        rgba.extend([color.r(), color.g(), color.b(), if body || stem { 255 } else { 0 }]);
    }
    egui::IconData { rgba, width: N as u32, height: N as u32 }
}

pub fn right_to_left<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(Layout::right_to_left(Align::Center), content).inner
}

pub enum Mark {
    Done,
    Busy,
    Later,
}
/// One line in a list of steps.
pub fn step(ui: &mut Ui, name: &str, mark: Mark) {
    let p = palette(ui);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
        let (c, paint) = (rect.center(), ui.painter());
        match mark {
            Mark::Done => {
                let stroke = Stroke::new(2.5, p.green);
                paint.line_segment([c + vec2(-6.0, 0.0), c + vec2(-2.0, 5.0)], stroke);
                paint.line_segment([c + vec2(-2.0, 5.0), c + vec2(7.0, -6.0)], stroke);
            }
            Mark::Busy => drop(ui.put(rect, Spinner::new().size(18.0))),
            Mark::Later => drop(paint.circle_stroke(c, 5.0, Stroke::new(1.5, p.line))),
        }
        if matches!(mark, Mark::Later) {
            dim(ui, name)
        } else {
            ui.label(name)
        };
    });
}
