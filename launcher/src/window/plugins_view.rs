//! The page about plugins: what is installed, their settings, and what else there is.
use super::style::{dim, filled, notice, palette, right_to_left, small, title};
use crate::config::{self, Content, Setting};
use crate::plugins::{Found, OFFERS, Offer, Plugin, config_file, list};
use crate::release::{Source, megabytes};
use crate::server::{Kind, Server, State};
use crate::{plain, settings};
use eframe::egui::{self, Align, DragValue, Layout, ProgressBar, RichText, ScrollArea, Spinner, TextEdit, Ui, vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

#[derive(Default)]
enum Page {
    #[default]
    Installed,
    Discover,
    Config(Box<Config>),
}

struct Config {
    name: String,
    file: PathBuf,
    /// As in the file, and as shown.
    before: Result<Vec<Setting>, String>,
    edited: Vec<Setting>,
    saved: Option<Result<(), String>>,
    /// The running plugin doesn't know of the change.
    reload: bool,
}

/// How far an [`Offer`] is, by its place in the list.
enum Looked {
    Searching,
    Found(Found),
    Failed(String),
}
enum News {
    Looked(usize, Result<Found, String>),
    Progress(usize, f32),
    Installed(usize, Result<(), String>),
}

#[derive(Default)]
pub struct PluginsView {
    page: Page,
    pub installed: Vec<Plugin>,
    /// Names in lower case of those whose tabs are shown.
    pub shown: HashSet<String>,
    looked: HashMap<usize, Looked>,
    working: HashMap<usize, f32>,
    results: HashMap<usize, Result<(), String>>,
    news: Vec<Receiver<News>>,
    error: Option<String>,
}

/// What the page works with.
pub struct Around<'a> {
    pub server: &'a mut Server,
    pub source: &'a Source,
    /// Of the server, and of the plugins.
    pub folder: &'a Path,
    pub dir: &'a Path,
}

impl PluginsView {
    /// Looks at the disk. Call it every few seconds.
    pub fn read(&mut self, folder: &Path, dir: &Path) {
        self.installed = list(dir, &self.installed);
        self.shown = settings::shown_tabs(folder);
    }
    /// Back to the list.
    pub fn open(&mut self) {
        self.page = Page::Installed;
        self.error = None;
    }

    pub fn poll(&mut self, around: &mut Around) {
        let mut all = vec![];
        self.news.retain(|from| {
            loop {
                match from.try_recv() {
                    Ok(n) => all.push(n),
                    Err(e) => return e == std::sync::mpsc::TryRecvError::Empty,
                }
            }
        });
        for n in all {
            match n {
                News::Looked(i, found) => drop(self.looked.insert(i, found.map_or_else(Looked::Failed, Looked::Found))),
                News::Progress(i, part) => drop(self.working.insert(i, part)),
                News::Installed(i, result) => {
                    self.working.remove(&i);
                    if result.is_ok() {
                        self.read(around.folder, around.dir);
                        if online(around.server) {
                            around.server.send(&format!("plugin load {}", OFFERS[i].file));
                        }
                    }
                    self.results.insert(i, result);
                }
            }
        }
    }

    fn background(&mut self, ui: &Ui, work: impl FnOnce(&dyn Fn(News)) + Send + 'static) {
        let (to, from) = channel();
        self.news.push(from);
        let ctx = ui.ctx().clone();
        std::thread::spawn(move || {
            work(&|n| {
                let _ = to.send(n);
                ctx.request_repaint();
            });
        });
    }

    fn look(&mut self, ui: &Ui, source: &Source) {
        for (i, offer) in OFFERS.iter().enumerate() {
            if matches!(self.looked.get(&i), Some(Looked::Searching | Looked::Found(_))) {
                continue;
            }
            self.looked.insert(i, Looked::Searching);
            let source = source.clone();
            self.background(ui, move |tell| tell(News::Looked(i, offer.latest(&source).map_err(|e| plain(&e)))));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, around: &mut Around) {
        match &mut self.page {
            Page::Installed => self.installed(ui, around),
            Page::Discover => self.discover(ui, around),
            Page::Config(c) => {
                if c.show(ui, around) {
                    self.page = Page::Installed;
                }
            }
        }
    }

    fn installed(&mut self, ui: &mut Ui, around: &mut Around) {
        ui.horizontal(|ui| {
            title(ui, "Plugins");
            right_to_left(ui, |ui| {
                if ui.button("Open plugins folder").clicked() {
                    let _ = std::fs::create_dir_all(around.dir);
                    super::main_view::open_folder(around.dir);
                }
            });
        });
        dim(ui, "Get plugins with the button below, or put .wasm files into the plugins folder.");
        if let Some(e) = &self.error {
            notice(ui, palette(ui).red, e);
        }
        ui.add_space(6.0);
        if self.installed.is_empty() {
            ui.label("There are no plugins yet.");
        }
        let mut next = None;
        let height = ui.available_height() - 50.0;
        ScrollArea::vertical().auto_shrink([false, false]).max_height(height).show(ui, |ui| {
            for p in &self.installed {
                let running = around.server.running.iter().find(|r| r.file == p.file);
                let name = running.map(|r| r.name.as_str()).or(p.name());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.set_max_width(ui.available_width() - 230.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(name.unwrap_or(&p.file)).strong());
                            if let Some(v) = running.map(|r| r.version.as_str()).or(p.about.as_ref().map(|a| a.version.as_str())) {
                                small(ui, v);
                            }
                        });
                        let failed = |l: &crate::server::Line| l.kind == Kind::Error && l.text.contains(p.file.as_str());
                        if running.is_none() && around.server.lines.iter().any(failed) {
                            ui.label(RichText::new("Has a problem, see the console").small().color(palette(ui).red));
                        } else {
                            let about = p.about.as_ref().map(|a| a.description.as_str()).filter(|d| !d.is_empty()).or(p.offer().map(|o| o.about));
                            small(ui, about.unwrap_or(&p.file));
                        }
                    });
                    right_to_left(ui, |ui| {
                        let config = ui.add_enabled(name.is_some(), egui::Button::new("Config"));
                        if config.on_disabled_hover_text("Start the server once, so that this plugin can tell its name").clicked()
                            && let Some(name) = name
                        {
                            next = Some(Page::Config(Box::new(Config::open(around.dir, name))));
                        }
                        let Some(name) = name else { return };
                        let mut on = self.shown.contains(&name.to_lowercase());
                        if (on || running.is_some_and(|r| !r.tabs.is_empty()))
                            && ui.checkbox(&mut on, "Show tab").on_hover_text("This plugin has a tab of its own for this window").changed()
                        {
                            self.error = settings::set_tab(around.folder, name, on).err().map(|e| plain(&e));
                            self.shown = settings::shown_tabs(around.folder);
                        }
                    });
                });
                ui.separator();
            }
        });
        ui.add_space(4.0);
        if filled(ui, "Discover plugins", palette(ui).go, vec2(200.0, 38.0)).clicked() {
            self.look(ui, around.source);
            self.results.clear();
            next = Some(Page::Discover);
        }
        if let Some(next) = next {
            self.page = next;
        }
    }

    fn discover(&mut self, ui: &mut Ui, around: &mut Around) {
        let mut back = false;
        ui.horizontal(|ui| {
            back = ui.button("Back").clicked();
            title(ui, "Discover plugins");
            let failed = self.looked.values().any(|l| matches!(l, Looked::Failed(_)));
            right_to_left(ui, |ui| {
                if failed && ui.button("Try again").clicked() {
                    self.look(ui, around.source);
                }
            });
        });
        ui.add_space(6.0);
        let mut install = None;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (i, offer) in OFFERS.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.set_max_width(ui.available_width() - 170.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(offer.name).size(17.0).strong());
                            if let Some(Looked::Found(f)) = self.looked.get(&i) {
                                small(ui, format!("{}, {}", f.version, megabytes(f.asset.size)));
                            }
                        });
                        ui.add(egui::Label::new(offer.about).wrap());
                        let rights = offer.grant().explain();
                        if !rights.is_empty() {
                            small(ui, format!("With the installation you allow that it {}.", rights.join(" and ")));
                        }
                        if !offer.hint.is_empty() {
                            small(ui, offer.hint);
                        }
                        self.outcome(ui, i, around.server);
                    });
                    right_to_left(ui, |ui| {
                        if self.button(ui, i, offer) {
                            install = Some(i);
                        }
                    });
                });
                ui.separator();
            }
        });
        if let Some(i) = install
            && let Some(Looked::Found(found)) = self.looked.get(&i)
        {
            let (found, source, folder, dir) = (found.clone(), around.source.clone(), around.folder.to_owned(), around.dir.to_owned());
            self.working.insert(i, 0.0);
            self.results.remove(&i);
            self.background(ui, move |tell| {
                let done = OFFERS[i].install(&found, &folder, &dir, &source, &|part| tell(News::Progress(i, part)));
                tell(News::Installed(i, done.map_err(|e| plain(&e))));
            });
        }
        if back {
            self.open();
        }
    }

    fn outcome(&self, ui: &mut Ui, i: usize, server: &Server) {
        let p = palette(ui);
        match (self.results.get(&i), self.looked.get(&i)) {
            (Some(Err(why)), _) | (None, Some(Looked::Failed(why))) => drop(notice(ui, p.red, why)),
            (Some(Ok(())), _) => {
                let text = if server.running.iter().any(|r| r.file == OFFERS[i].file) {
                    "Installed, and it runs."
                } else if online(server) {
                    "Installed. The console says whether it runs."
                } else {
                    "Installed. It runs from the next start on."
                };
                ui.label(RichText::new(text).color(p.green));
            }
            _ => {}
        }
    }

    /// True if it was clicked.
    fn button(&self, ui: &mut Ui, i: usize, offer: &Offer) -> bool {
        let size = vec2(130.0, 36.0);
        if let Some(part) = self.working.get(&i) {
            ui.add(ProgressBar::new(*part).desired_width(size.x).show_percentage());
            return false;
        }
        let own = self.installed.iter().find(|p| p.file == offer.file);
        match self.looked.get(&i) {
            Some(Looked::Searching) => drop(ui.add(Spinner::new().size(18.0))),
            Some(Looked::Found(found)) => match own {
                None => return filled(ui, "Install", palette(ui).go, size).clicked(),
                Some(p) if p.is_older(found) => return filled(ui, "Update", palette(ui).go, size).clicked(),
                Some(_) => drop(dim(ui, "Installed")),
            },
            _ if own.is_some() => drop(dim(ui, "Installed")),
            _ => {}
        }
        false
    }
}

fn online(server: &Server) -> bool {
    matches!(server.state, State::Online { .. })
}

impl Config {
    fn open(dir: &Path, name: &str) -> Self {
        let mut c = Self { name: name.into(), file: config_file(dir, name), before: Ok(vec![]), edited: vec![], saved: None, reload: false };
        c.load();
        c
    }
    fn load(&mut self) {
        self.before = if self.file.exists() { config::load(&self.file).map_err(|e| plain(&e)) } else { Ok(vec![]) };
        self.edited = self.before.clone().unwrap_or_default();
    }

    /// True if the user wants to go back.
    fn show(&mut self, ui: &mut Ui, around: &mut Around) -> bool {
        let p = palette(ui);
        let mut back = false;
        ui.horizontal(|ui| {
            back = ui.button("Back").clicked();
            title(ui, &format!("Settings of {}", self.name));
            right_to_left(ui, |ui| {
                if let Some(folder) = self.file.parent().filter(|f| f.is_dir())
                    && ui.button("Open its folder").clicked()
                {
                    super::main_view::open_folder(folder);
                }
            });
        });
        ui.add_space(6.0);
        let before = match &self.before {
            Err(why) => {
                notice(ui, p.red, why);
                dim(ui, "Correct the file with a text editor, then open this page again.");
                return back;
            }
            Ok(b) if b.is_empty() => {
                ui.label("There is nothing to set here.");
                dim(ui, "A plugin that has settings writes them down when it runs for the first time. If it never ran, start the server once.");
                return back;
            }
            Ok(b) => b.clone(),
        };
        let height = ui.available_height() - 88.0;
        ScrollArea::vertical().auto_shrink([false, false]).max_height(height).show(ui, |ui| {
            for (i, s) in self.edited.iter_mut().enumerate() {
                ui.push_id(i, |ui| field(ui, s));
            }
        });
        ui.add_space(4.0);
        let running = online(around.server) && around.server.running.iter().any(|r| r.name == self.name);
        match &self.saved {
            Some(Err(why)) => drop(notice(ui, p.red, why)),
            _ if self.reload && running => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Saved. The plugin uses it after a reload.").color(p.yellow));
                    if ui.button("Reload it now").clicked() {
                        around.server.send(&format!("plugin reload {}", self.name));
                        self.reload = false;
                    }
                });
            }
            Some(Ok(())) => drop(ui.label(RichText::new("Saved.").color(p.green))),
            None => drop(dim(ui, "The plugin reads its settings when it starts.")),
        }
        let changed = self.edited != before;
        ui.horizontal(|ui| {
            let fill = if changed { p.go } else { p.line };
            if ui.add_enabled_ui(changed, |ui| filled(ui, "Save", fill, vec2(120.0, 36.0))).inner.clicked() {
                let result = config::save(&self.file, &before, &self.edited).map_err(|e| format!("The settings can't be saved. {}", plain(&e)));
                if result.is_ok() {
                    self.reload = true;
                    self.load();
                }
                self.saved = Some(result);
            }
            if changed && ui.add(egui::Button::new("Undo").min_size(vec2(90.0, 36.0))).clicked() {
                self.edited = before;
                self.saved = None;
            }
        });
        back
    }
}

/// `max_homes` becomes "Max homes".
fn readable(path: &[String]) -> String {
    let words = |s: &String| {
        let s = s.replace(['_', '-'], " ");
        let mut c = s.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
    };
    path.iter().map(words).collect::<Vec<_>>().join(" / ")
}

fn field(ui: &mut Ui, s: &mut Setting) {
    let name = readable(&s.path);
    let text = |t| TextEdit::singleline(t).margin(vec2(8.0, 6.0));
    // long things need the whole width
    let wide = match &s.content {
        Content::Text(t) => t.chars().count() > 28 || t.contains('\n'),
        Content::Lines(_) | Content::Other(_) => true,
        _ => false,
    };
    let about = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.label(&name).on_hover_text(s.path.join("."));
        if !s.about.is_empty() {
            small(ui, &s.about);
        }
    };
    if wide {
        ui.vertical(about);
        match &mut s.content {
            Content::Lines(lines) => {
                let mut all = lines.join("\n");
                let rows = lines.len().clamp(2, 8);
                if ui.add(TextEdit::multiline(&mut all).desired_width(f32::INFINITY).desired_rows(rows).margin(vec2(8.0, 6.0))).changed() {
                    *lines = all.split('\n').map(str::to_owned).collect();
                }
                small(ui, "One on each line.");
            }
            Content::Text(t) if t.contains('\n') => {
                ui.add(TextEdit::multiline(t).desired_width(f32::INFINITY).desired_rows(3).margin(vec2(8.0, 6.0)));
            }
            Content::Text(t) => drop(ui.add(text(t).desired_width(f32::INFINITY))),
            Content::Other(t) => drop(ui.add(text(t).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace))),
            _ => {}
        }
    } else {
        ui.horizontal(|ui| {
            let left = ui.available_width() - 250.0;
            ui.allocate_ui_with_layout(vec2(left, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(left);
                about(ui);
            });
            match &mut s.content {
                Content::Switch(on) => {
                    let state = if *on { "On" } else { "Off" };
                    ui.checkbox(on, state);
                }
                Content::Whole(n) => drop(ui.add(DragValue::new(n).custom_formatter(|n, _| format!("{n:.0}")))),
                Content::Number(n) => drop(ui.add(DragValue::new(n).speed(0.1).max_decimals(6))),
                Content::Text(t) => drop(ui.add(text(t).desired_width(220.0))),
                _ => {}
            }
        });
    }
    ui.separator();
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_are_readable() {
        assert_eq!(super::readable(&["max_homes".into()]), "Max homes");
        assert_eq!(super::readable(&["shop".into(), "is-open".into()]), "Shop / Is open");
    }
}
