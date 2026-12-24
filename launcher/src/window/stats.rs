//! The page with what the server uses.
use super::style::{dim, palette, small};
use crate::server::{Server, State};
use crate::usage::{SPAN, Sample, Usage, duration, size};
use eframe::egui::{self, Align2, FontId, Mesh, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, pos2, vec2};
use std::time::Duration;

pub fn show(ui: &mut Ui, server: &Server, usage: &Usage) {
    let now = usage.samples.back().filter(|_| server.is_active());
    if server.is_active() {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
    if usage.samples.is_empty() {
        dim(ui, if server.is_active() { "One moment …" } else { "Start the server to see how much of your computer it uses." });
        return;
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.horizontal(|ui| {
            let online = matches!(server.state, State::Online { .. });
            let or_none = |s: Option<String>| s.unwrap_or_else(|| "–".into());
            let width = (ui.available_width() - 2.0 * ui.spacing().item_spacing.x) / 3.0;
            for (name, value) in [
                ("Online for", or_none(online.then(|| duration(server.since.elapsed())))),
                ("Players", or_none(online.then(|| server.players.len().to_string()))),
                ("Most memory so far", size(usage.most_memory)),
            ] {
                ui.allocate_ui(vec2(width, 48.0), |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        small(ui, name);
                        ui.label(RichText::new(value).size(20.0).strong());
                    });
                });
            }
        });
        ui.add_space(8.0);
        let height = ((ui.available_height() - 130.0) / 2.0).clamp(90.0, 260.0);

        let value = |s: &Sample| format!("{:.1} %", s.cpu);
        head(ui, "Processor (CPU)", now.map(value), &format!("100 % would be all {} cores of this computer.", usage.cores()));
        let most = usage.samples.iter().map(|s| s.cpu).fold(0.0, f32::max);
        // a quiet server isn't drawn as if it was busy, but its line can still be seen
        let top = [10.0, 25.0, 50.0, 100.0].into_iter().find(|t| most <= *t).unwrap_or(100.0);
        graph(ui, usage, height, top, &format!("{top:.0} %"), |s| s.cpu, value);
        ui.add_space(8.0);

        let value = |s: &Sample| size(s.memory);
        head(ui, "Memory (RAM)", now.map(value), &format!("This computer has {}.", size(usage.installed_memory())));
        let gb = (1u64 << 30) as f64;
        let most = usage.most_memory as f64 / gb;
        let top = (0..).map(|i| 0.25 * f64::from(1 << i)).take(16).find(|t| most <= t * 0.95).unwrap_or(most);
        graph(ui, usage, height, top as f32, &size((top * gb) as u64), |s| (s.memory as f64 / gb) as f32, value);
    });
}

fn head(ui: &mut Ui, name: &str, value: Option<String>, hint: &str) {
    ui.horizontal(|ui| {
        super::style::title(ui, name);
        ui.label(RichText::new(value.unwrap_or_else(|| "off".into())).size(20.0).strong());
        super::style::right_to_left(ui, |ui| small(ui, hint));
    });
}

/// The last minutes as a line, with the newest at the right.
fn graph(ui: &mut Ui, usage: &Usage, height: f32, top: f32, top_label: &str, of: impl Fn(&Sample) -> f32, text: impl Fn(&Sample) -> String) {
    let p = palette(ui);
    let (all, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let plot = Rect::from_min_max(all.min + vec2(58.0, 6.0), all.max - vec2(8.0, 20.0));
    let (paint, font) = (ui.painter(), FontId::proportional(12.5));
    for (part, label) in [(0.0, "0"), (0.5, ""), (1.0, top_label)] {
        let y = plot.bottom() - plot.height() * part;
        paint.hline(plot.x_range(), y, Stroke::new(1.0, p.line));
        paint.text(pos2(plot.left() - 8.0, y), Align2::RIGHT_CENTER, label, font.clone(), p.dim);
    }
    let bottom = all.bottom();
    paint.text(pos2(plot.left(), bottom), Align2::LEFT_BOTTOM, format!("{} minutes ago", SPAN.as_secs() / 60), font.clone(), p.dim);
    let Some(last) = usage.samples.back() else { return };
    let ended = last.at.elapsed() > Duration::from_secs(5);
    paint.text(pos2(plot.right(), bottom), Align2::RIGHT_BOTTOM, if ended { "end" } else { "now" }, font.clone(), p.dim);

    let at = |s: &Sample| -> Pos2 {
        let age = last.at.duration_since(s.at).as_secs_f32() / SPAN.as_secs_f32();
        pos2(plot.right() - plot.width() * age.min(1.0), plot.bottom() - plot.height() * (of(s) / top).clamp(0.0, 1.0))
    };
    let points: Vec<Pos2> = usage.samples.iter().map(at).collect();
    let mut area = Mesh::default();
    for (i, point) in points.iter().enumerate() {
        area.colored_vertex(*point, p.gourd.gamma_multiply(0.18));
        area.colored_vertex(pos2(point.x, plot.bottom()), p.gourd.gamma_multiply(0.18));
        if i > 0 {
            let n = i as u32 * 2;
            area.add_triangle(n - 2, n - 1, n);
            area.add_triangle(n - 1, n, n + 1);
        }
    }
    paint.add(Shape::mesh(area));
    paint.line(points.clone(), Stroke::new(2.0, p.gourd));

    // the exact value under the mouse
    let Some(mouse) = response.hover_pos() else { return };
    let distance = |i: &usize| (points[*i].x - mouse.x).abs();
    let Some(i) = (0..points.len()).min_by(|a, b| distance(a).total_cmp(&distance(b))) else { return };
    let (point, sample) = (points[i], &usage.samples[i]);
    paint.vline(point.x, plot.y_range(), Stroke::new(1.0, p.dim));
    paint.circle(point, 4.5, p.gourd, Stroke::new(2.0, p.card));
    let ago = sample.at.elapsed();
    let ago = if ago < Duration::from_secs(2) { "now".into() } else { format!("{} ago", duration(ago)) };
    let words = paint.layout_no_wrap(format!("{}   {ago}", text(sample)), font, p.text);
    let room = words.size() + vec2(16.0, 10.0);
    let x = if point.x + 12.0 + room.x > plot.right() { point.x - 12.0 - room.x } else { point.x + 12.0 };
    let bubble = Rect::from_min_size(pos2(x, plot.top() + 4.0), room);
    paint.rect(bubble, 5.0, p.back, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    paint.galley(bubble.min + vec2(8.0, 5.0), words, p.text);
}
