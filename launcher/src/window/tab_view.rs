//! A tab that a plugin fills.
use super::style::{dim, notice, palette, title};
use crate::server::Server;
use crate::tabs::{Input, Order, View, Widget};
use eframe::egui::{self, Color32, ComboBox, Grid, ProgressBar, RichText, ScrollArea, TextEdit, TextFormat, Ui, text::LayoutJob, vec2};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(1);
/// After this long the answer isn't expected any more.
const PATIENCE: Duration = Duration::from_secs(10);

pub struct TabView {
    pub plugin: String,
    pub tab: u32,
    view: Option<View>,
    /// What was typed and not used yet.
    typed: HashMap<String, String>,
    /// What went wrong with the last thing that was used.
    error: Option<String>,
    asked: Option<Instant>,
    /// The order that waits for its answer was about this.
    used: Option<String>,
    waiting: bool,
    /// Used while another order was on its way.
    next: Option<(String, Option<String>)>,
}

impl TabView {
    pub fn new(plugin: String, tab: u32) -> Self {
        Self { plugin, tab, view: None, typed: HashMap::new(), error: None, asked: None, used: None, waiting: false, next: None }
    }

    fn ask(&mut self, server: &mut Server, used: Option<(String, Option<String>)>) {
        let mut values: Vec<_> = self.typed.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        self.used = used.map(|(id, value)| {
            values.extend(value.map(|v| (id.clone(), v)));
            id
        });
        let input = Input { used: self.used.clone(), values };
        server.order(&Order::Show { plugin: &self.plugin, tab: self.tab, input: &input });
        (self.asked, self.waiting) = (Some(Instant::now()), true);
    }

    pub fn show(&mut self, ui: &mut Ui, server: &mut Server) {
        for (plugin, tab, view) in std::mem::take(&mut server.views) {
            if plugin != self.plugin || tab != self.tab || !self.waiting {
                continue;
            }
            self.waiting = false;
            if let Some(used) = self.used.take() {
                self.error = view.error.clone();
                // a button that worked empties the fields
                if self.error.is_none()
                    && has_button(&view.widgets, &used).or(self.view.as_ref().and_then(|v| has_button(&v.widgets, &used))).is_some()
                {
                    self.typed.clear();
                }
            }
            self.view = Some(view);
        }
        let since = self.asked.map(|t| t.elapsed());
        if !self.waiting || since.is_none_or(|s| s > PATIENCE) {
            if let Some(next) = self.next.take() {
                self.ask(server, Some(next));
            } else if since.is_none_or(|s| s >= EVERY) {
                self.ask(server, None);
            }
        }
        ui.ctx().request_repaint_after(EVERY);

        let Some(view) = &self.view else {
            dim(ui, "Asking the plugin …");
            return;
        };
        if let Some(e) = self.error.as_ref().or(view.error.as_ref()) {
            notice(ui, palette(ui).red, e);
        }
        let mut used = None;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (i, w) in view.widgets.iter().enumerate() {
                ui.push_id(i, |ui| widget(ui, w, &mut self.typed, &mut used));
            }
        });
        if let Some(used) = used {
            if self.waiting {
                self.next = Some(used);
            } else {
                self.ask(server, Some(used));
            }
        }
    }
}

fn has_button(widgets: &[Widget], wanted: &str) -> Option<()> {
    widgets.iter().find_map(|w| match w {
        Widget::Button { id, .. } => (id == wanted).then_some(()),
        Widget::Row(inner) => has_button(inner, wanted),
        _ => None,
    })
}

fn widget(ui: &mut Ui, w: &Widget, typed: &mut HashMap<String, String>, used: &mut Option<(String, Option<String>)>) {
    match w {
        Widget::Title(t) => title(ui, &without_colors(t)),
        Widget::Text(t) => drop(ui.add(egui::Label::new(colored(ui, t)).wrap())),
        Widget::Line => drop(ui.separator()),
        Widget::Button { id, label } => {
            if ui.button(without_colors(label)).clicked() {
                *used = Some((id.clone(), None));
            }
        }
        Widget::Field { id, label, value } => {
            ui.horizontal(|ui| {
                ui.label(without_colors(label));
                let mut text = typed.get(id).unwrap_or(value).clone();
                let width = ui.available_width().min(360.0);
                if ui.add(TextEdit::singleline(&mut text).desired_width(width).margin(vec2(8.0, 6.0))).changed() {
                    typed.insert(id.clone(), text);
                }
            });
        }
        Widget::Switch { id, label, on } => {
            let mut on = *on;
            if ui.checkbox(&mut on, without_colors(label)).changed() {
                *used = Some((id.clone(), Some(on.to_string())));
            }
        }
        Widget::Choice { id, label, options, value } => {
            ui.horizontal(|ui| {
                ui.label(without_colors(label));
                ComboBox::from_id_salt("choice").width(160.0).selected_text(value).show_ui(ui, |ui| {
                    for o in options {
                        if ui.selectable_label(o == value, o).clicked() {
                            *used = Some((id.clone(), Some(o.clone())));
                        }
                    }
                });
            });
        }
        Widget::Bar { label, part } => {
            ui.horizontal(|ui| {
                ui.label(without_colors(label));
                ui.add(ProgressBar::new(*part).desired_width(ui.available_width().min(300.0)).show_percentage());
            });
        }
        Widget::Table { head, rows } => {
            ScrollArea::horizontal().show(ui, |ui| {
                Grid::new("table").striped(true).spacing(vec2(24.0, 6.0)).show(ui, |ui| {
                    for h in head {
                        ui.label(RichText::new(without_colors(h)).strong());
                    }
                    ui.end_row();
                    for row in rows {
                        for cell in row {
                            ui.label(colored(ui, cell));
                        }
                        ui.end_row();
                    }
                });
            });
        }
        Widget::Row(inner) => {
            ui.horizontal_wrapped(|ui| {
                for (i, w) in inner.iter().enumerate() {
                    ui.push_id(i, |ui| widget(ui, w, typed, used));
                }
            });
        }
    }
}

/// Splits at `&a` and the like: the code before every part, and the part.
fn parts(text: &str) -> Vec<(Option<char>, String)> {
    let mut all = vec![(None, String::new())];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let code = chars.peek().map(char::to_ascii_lowercase).filter(|n| (c == '&' || c == '§') && "0123456789abcdefklmnor".contains(*n));
        if let Some(code) = code {
            chars.next();
            all.push((Some(code), String::new()));
        } else if let Some(last) = all.last_mut() {
            last.1.push(c);
        }
    }
    all
}
fn without_colors(text: &str) -> String {
    parts(text).into_iter().map(|p| p.1).collect()
}
fn colored(ui: &Ui, text: &str) -> LayoutJob {
    const COLORS: [u32; 16] = [
        0x000000, 0x0000aa, 0x00aa00, 0x00aaaa, 0xaa0000, 0xaa00aa, 0xffaa00, 0xaaaaaa, 0x555555, 0x5555ff, 0x55ff55, 0x55ffff, 0xff5555, 0xff55ff,
        0xffff55, 0xffffff,
    ];
    let (p, dark) = (palette(ui), ui.visuals().dark_mode);
    let mut format = TextFormat { font_id: egui::TextStyle::Body.resolve(ui.style()), color: p.text, ..Default::default() };
    let mut job = LayoutJob::default();
    for (code, part) in parts(text) {
        match code {
            Some('r') => format = TextFormat { font_id: format.font_id, color: p.text, ..Default::default() },
            Some('o') => format.italics = true,
            Some('n') => format.underline = egui::Stroke::new(1.0, format.color),
            Some('m') => format.strikethrough = egui::Stroke::new(1.0, format.color),
            Some(c) => {
                if let Some(rgb) = c.to_digit(16).map(|d| COLORS[d as usize]) {
                    // the game has a dark background; make it readable on both of ours
                    let part = |shift: u32| (rgb >> shift & 0xff) as f32;
                    let mix = |v: f32| if dark { v * 0.75 + 64.0 } else { v * 0.6 };
                    format.color = Color32::from_rgb(mix(part(16)) as u8, mix(part(8)) as u8, mix(part(0)) as u8);
                }
            }
            None => {}
        }
        job.append(&part, 0.0, format.clone());
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_codes() {
        assert_eq!(without_colors("&6Gold &x & §lbold&"), "Gold &x & bold&");
        assert_eq!(parts("a&Cb"), [(None, "a".into()), (Some('c'), "b".into())]);
    }
}
