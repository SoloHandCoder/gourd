//! The launcher itself: start and stop, console, players, settings, plugins, stats.
use super::plugins_view::{Around, PluginsView};
use super::style::{card, choose, dim, filled, notice, palette, right_to_left, small, title};
use super::tab_view::TabView;
use super::upgrade_view::{Outcome, UpgradeView};
use crate::install::Folder;
use crate::plain;
use crate::release::Source;
use crate::server::{Kind, Server, State};
use crate::settings::{DEFAULT_PORT, DIFFICULTIES, FILE, GAMEMODES, Settings};
use crate::usage::Usage;
use eframe::egui::{self, Align, ComboBox, DragValue, Id, Key, Layout, Modal, RichText, ScrollArea, TextEdit, Ui, vec2};
use semver::Version;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq)]
enum Tab {
    Console,
    Settings,
    Plugins,
    Stats,
    /// Of a plugin: its name and the number of the tab.
    Own(String, u32),
}

enum Dialog {
    Ban(String),
    Kill,
    Close,
}

pub struct MainView {
    folder: Folder,
    source: Source,
    pub server: Server,
    plugins: PluginsView,
    own: Option<TabView>,
    version: Option<Version>,
    tab: Tab,
    dialog: Option<Dialog>,
    /// The world is outdated, and this deals with it.
    upgrade: Option<UpgradeView>,
    pub close_when_stopped: bool,
    restart: bool,
    command: String,
    history: Vec<String>,
    /// Where the arrow keys are in the history.
    recalled: usize,
    /// As in the file, and as shown. The text is why the file can't be read.
    settings: Result<Settings, String>,
    edited: Settings,
    saved: Option<Result<(), String>>,
    /// Saved while the server was running.
    needs_restart: bool,
    /// Where the running server can be reached.
    address: Settings,
    lan: Option<String>,
    copied: Option<(String, Instant)>,
    files: Files,
    usage: Usage,
}

/// What is looked up on disk every few seconds.
#[derive(Default)]
struct Files {
    read: Option<Instant>,
    operators: HashSet<String>,
    has_world: bool,
}

impl MainView {
    pub fn new(folder: Folder, server: Server, source: Source) -> Self {
        Self {
            folder,
            source,
            server,
            plugins: PluginsView::default(),
            own: None,
            version: None,
            tab: Tab::Console,
            dialog: None,
            upgrade: None,
            close_when_stopped: false,
            restart: false,
            command: String::new(),
            history: vec![],
            recalled: 0,
            settings: Ok(Settings::default()),
            edited: Settings::default(),
            saved: None,
            needs_restart: false,
            address: Settings::default(),
            lan: None,
            copied: None,
            files: Files::default(),
            usage: Usage::default(),
        }
    }

    pub fn open(&mut self, version: Version) {
        self.version = Some(version);
        self.lan = lan_address();
        self.load_settings();
        self.address = self.edited.clone();
    }

    fn load_settings(&mut self) {
        self.settings = Settings::load(&self.folder.path).map_err(|e| plain(&e));
        self.edited = self.settings.clone().unwrap_or_default();
        self.files.read = None;
    }

    pub fn start(&mut self) {
        self.address = Settings::load(&self.folder.path).unwrap_or_default();
        self.lan = lan_address();
        self.needs_restart = false;
        self.saved = None;
        self.server.start();
    }

    pub fn poll(&mut self) {
        let was_active = self.server.is_active();
        self.server.poll();
        self.usage.poll(self.server.process());
        let dir = self.plugin_dir();
        self.plugins.poll(&mut Around { server: &mut self.server, source: &self.source, folder: &self.folder.path, dir: &dir });
        if was_active && !self.server.is_active() {
            if matches!(self.dialog, Some(Dialog::Kill | Dialog::Close)) {
                self.dialog = None;
            }
            self.files.read = None;
            self.needs_restart = false;
            if self.server.state == State::Outdated && !self.close_when_stopped {
                self.upgrade = Some(UpgradeView::new(self.folder.clone(), self.server.wake.clone()));
            }
            if std::mem::take(&mut self.restart) && self.server.state == State::Stopped && !self.close_when_stopped {
                self.start();
            }
        }
        let Some(outcome) = self.upgrade.as_mut().and_then(UpgradeView::poll) else { return };
        self.upgrade = None;
        if let Outcome::Ready(said) = outcome
            && !self.close_when_stopped
        {
            self.start();
            said.into_iter().for_each(|l| self.server.note(if l.starts_with("Careful") { Kind::Warning } else { Kind::Info }, l));
        }
    }

    fn plugin_dir(&self) -> PathBuf {
        self.folder.path.join(&self.settings.as_ref().unwrap_or(&self.address).plugin_dir)
    }

    /// The window has to stay open for now.
    pub fn is_busy(&self) -> bool {
        self.server.is_active() || self.upgrade.as_ref().is_some_and(UpgradeView::is_working)
    }

    pub fn ask_to_close(&mut self) {
        if self.close_when_stopped {
            return;
        }
        if let Some(upgrade) = self.upgrade.as_mut().filter(|u| u.is_working()) {
            upgrade.ask_to_close();
        } else {
            self.dialog = Some(Dialog::Close);
        }
    }

    /// True if the user wants to look for updates.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        if self.files.read.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.read_files();
        }
        ui.ctx().request_repaint_after(Duration::from_secs(if self.server.is_active() { 1 } else { 2 }));
        let mut update = false;
        egui::Panel::left("side").exact_size(312.0).resizable(false).show_separator_line(false).show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                super::style::logo(ui, 34.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(RichText::new("Gourd").size(20.0).strong());
                    let version = self.version.as_ref().map(Version::to_string).unwrap_or_default();
                    small(ui, format!("Version {version}"));
                });
                right_to_left(ui, |ui| {
                    super::theme_button(ui);
                    if !self.server.is_active() {
                        update = ui.button("Update").on_hover_text("Look for a newer version").clicked();
                    }
                });
            });
            ui.add_space(4.0);
            card(ui, 16, |ui| self.status(ui));
            card(ui, 16, |ui| self.addresses(ui));
            card(ui, 16, |ui| self.players(ui));
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(6.0);
            let fixed = [(Tab::Console, "Console"), (Tab::Settings, "Settings"), (Tab::Plugins, "Plugins"), (Tab::Stats, "Stats")];
            let mut tabs: Vec<(Tab, String)> = fixed.map(|(t, n)| (t, n.into())).into();
            for r in self.server.running.iter().filter(|r| self.plugins.shown.contains(&r.name.to_lowercase())) {
                tabs.extend(r.tabs.iter().map(|(id, title)| (Tab::Own(r.name.clone(), *id), title.clone())));
            }
            if !tabs.iter().any(|t| t.0 == self.tab) {
                // the plugin is gone
                self.tab = if self.server.is_active() { Tab::Plugins } else { Tab::Console };
            }
            ui.horizontal_wrapped(|ui| {
                for (tab, name) in tabs {
                    let selected = self.tab == tab;
                    let text = RichText::new(name).size(16.0);
                    if ui.add(egui::Button::selectable(selected, text).min_size(vec2(92.0, 34.0))).clicked() && !selected {
                        self.tab = tab;
                        match &self.tab {
                            Tab::Settings => {
                                self.saved = None;
                                self.load_settings();
                            }
                            Tab::Plugins => self.plugins.open(),
                            Tab::Own(plugin, id) => self.own = Some(TabView::new(plugin.clone(), *id)),
                            _ => {}
                        }
                    }
                }
            });
            ui.add_space(4.0);
            card(ui, 16, |ui| {
                ui.set_min_size(ui.available_size());
                match self.tab {
                    Tab::Console => self.console(ui),
                    Tab::Settings => self.settings(ui),
                    Tab::Plugins => {
                        let dir = self.plugin_dir();
                        let mut around = Around { server: &mut self.server, source: &self.source, folder: &self.folder.path, dir: &dir };
                        self.plugins.show(ui, &mut around);
                    }
                    Tab::Own(..) => {
                        if let Some(own) = &mut self.own {
                            own.show(ui, &mut self.server);
                        }
                    }
                    Tab::Stats => super::stats::show(ui, &self.server, &self.usage),
                }
            });
        });
        self.dialogs(ui);
        if let Some(upgrade) = &mut self.upgrade
            && upgrade.show(ui)
        {
            self.close_when_stopped = true;
        }
        update
    }

    fn read_files(&mut self) {
        let settings = self.settings.clone().unwrap_or_default();
        let dir = self.plugin_dir();
        self.plugins.read(&self.folder.path, &dir);
        self.files = Files {
            read: Some(Instant::now()),
            operators: self.server.operators(),
            has_world: self.folder.path.join(&settings.world_dir).join("level.dat").exists(),
        };
    }

    fn status(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        ui.set_width(ui.available_width());
        let seconds = self.server.since.elapsed().as_secs_f32();
        let state = self.server.state.clone();
        let (color, name) = match &state {
            State::Stopped => (p.dim, "Stopped"),
            State::Starting => (p.yellow, "Starting"),
            State::Online { .. } => (p.green, "Online"),
            State::Stopping => (p.yellow, "Stopping"),
            State::Crashed(_) | State::Outdated => (p.red, "Not running"),
        };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 24.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 6.0, color);
            ui.label(RichText::new(name).size(20.0).strong());
        });
        match &state {
            State::Stopped => dim(ui, "The server is off."),
            State::Starting => {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                dim(ui, format!("Getting the world ready … {seconds:.1} s"))
            }
            State::Online { ms } => ui.label(RichText::new(format!("Done! Online in {ms} ms")).color(p.green)),
            State::Stopping => {
                ui.ctx().request_repaint_after(Duration::from_millis(500));
                dim(ui, "Saving the world …")
            }
            State::Outdated => notice(ui, p.yellow, "The world is of an older version of Minecraft and has to be upgraded first."),
            State::Crashed(why) => ScrollArea::vertical().id_salt("why").max_height(130.0).show(ui, |ui| notice(ui, p.red, why)).inner,
        };
        let size = vec2(ui.available_width(), 46.0);
        match state {
            State::Stopped | State::Crashed(_) | State::Outdated => {
                if filled(ui, "Start", p.go, size).clicked() {
                    self.start();
                }
            }
            State::Starting | State::Online { .. } => {
                if filled(ui, "Stop", p.halt, size).clicked() {
                    self.server.stop();
                }
            }
            State::Stopping => {
                ui.add_enabled_ui(false, |ui| ui.add_sized(size, egui::Button::new(RichText::new("Stopping …").size(17.0))));
                if seconds > 15.0 {
                    small(ui, "This takes unusually long.");
                    if ui.button("End it now").clicked() {
                        self.dialog = Some(Dialog::Kill);
                    }
                }
            }
        }
    }

    fn addresses(&mut self, ui: &mut Ui) {
        ui.set_width(ui.available_width());
        title(ui, "Address to join");
        let s = if self.server.is_active() { &self.address } else { self.settings.as_ref().unwrap_or(&self.address) };
        let with_port = |host: &str| if s.port == DEFAULT_PORT { host.to_owned() } else { format!("{host}:{}", s.port) };
        let everywhere = ["0.0.0.0", "[::]"].contains(&s.host.as_str());
        let only_here = s.host == "localhost" || s.host == "[::1]" || s.host.starts_with("127.");
        let mut rows = vec![];
        if everywhere || only_here {
            rows.push(("On this computer", with_port("localhost")));
        } else {
            rows.push(("Only at", with_port(&s.host)));
        }
        if let Some(lan) = self.lan.as_ref().filter(|_| everywhere) {
            rows.push(("In the same network", with_port(lan)));
        }
        for (label, address) in rows {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    small(ui, label);
                    ui.label(RichText::new(&address).monospace().size(14.0));
                });
                right_to_left(ui, |ui| {
                    let copied = self.copied.as_ref().is_some_and(|(a, t)| *a == address && t.elapsed() < Duration::from_secs(2));
                    if ui.button(if copied { "Copied" } else { "Copy" }).clicked() {
                        ui.ctx().copy_text(address.clone());
                        self.copied = Some((address, Instant::now()));
                    }
                });
            });
        }
    }

    fn players(&mut self, ui: &mut Ui) {
        ui.set_width(ui.available_width());
        let max = self.address.max_players;
        title(ui, &if self.server.is_active() { format!("Players {} / {max}", self.server.players.len()) } else { "Players".into() });
        if self.server.players.is_empty() {
            dim(ui, "Nobody is online.");
        }
        let mut commands = vec![];
        ScrollArea::vertical().id_salt("players").auto_shrink([false, true]).show(ui, |ui| {
            for name in &self.server.players {
                ui.horizontal(|ui| {
                    ui.spacing_mut().button_padding = vec2(7.0, 4.0);
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let op = self.files.operators.contains(&name.to_lowercase());
                    right_to_left(ui, |ui| {
                        if ui.button("Ban").clicked() {
                            self.dialog = Some(Dialog::Ban(name.clone()));
                        }
                        if ui.button("Kick").clicked() {
                            commands.push(format!("kick {name}"));
                        }
                        let (label, hint) =
                            if op { ("Un-op", "Take the rights to use all commands away") } else { ("Op", "Allow this player to use all commands") };
                        if ui.button(label).on_hover_text(hint).clicked() {
                            commands.push(format!("{} {name}", if op { "deop" } else { "op" }));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let color = if op { palette(ui).gourd } else { palette(ui).text };
                            ui.add(egui::Label::new(RichText::new(name).color(color)).truncate());
                        });
                    });
                });
            }
        });
        if !commands.is_empty() {
            commands.iter().for_each(|c| self.server.send(c));
            self.files.read = None;
        }
    }

    fn console(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let active = matches!(self.server.state, State::Online { .. });
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::right_to_left(Align::Center), |ui| {
                let send = ui.add_enabled(active, egui::Button::new("Send").min_size(vec2(70.0, 32.0))).clicked();
                let hint = if active { "Type a command, for example: say hello" } else { "Commands work while the server is online" };
                let field = TextEdit::singleline(&mut self.command).hint_text(hint).desired_width(f32::INFINITY).margin(vec2(10.0, 7.0));
                let field = ui.add_enabled(active, field.font(egui::TextStyle::Monospace));
                if send || field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let command = std::mem::take(&mut self.command);
                    self.server.send(&command);
                    if !command.trim().is_empty() && self.history.last() != Some(&command) {
                        self.history.push(command);
                    }
                    self.recalled = self.history.len();
                    field.request_focus();
                } else if field.has_focus() {
                    let (up, down) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
                    if up || down {
                        self.recalled = if up { self.recalled.saturating_sub(1) } else { (self.recalled + 1).min(self.history.len()) };
                        self.command = self.history.get(self.recalled).cloned().unwrap_or_default();
                    }
                }
            });
            ui.add_space(4.0);
            ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    if self.server.lines.is_empty() {
                        dim(ui, "What the server says shows up here.");
                    }
                    for line in &self.server.lines {
                        let color = match line.kind {
                            Kind::Info => p.text,
                            Kind::Warning => p.yellow,
                            Kind::Error => p.red,
                            Kind::Plain => p.dim,
                            Kind::Input => p.gourd,
                        };
                        let font = egui::TextStyle::Monospace.resolve(ui.style());
                        let mut job = egui::text::LayoutJob::default();
                        let style = |color| egui::TextFormat { font_id: font.clone(), color, ..Default::default() };
                        job.append(&line.time, 0.0, style(p.dim));
                        job.append(&line.text, 10.0, style(color));
                        ui.add(egui::Label::new(job).wrap());
                    }
                });
            });
        });
    }

    fn settings(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let current = match &self.settings {
            Ok(s) => s.clone(),
            Err(why) => {
                notice(ui, p.red, why);
                dim(ui, format!("Correct {FILE} with a text editor, then open this page again."));
                if ui.button("Open the folder").clicked() {
                    open_folder(&self.folder.path);
                }
                return;
            }
        };
        let has_world = self.files.has_world;
        let s = &mut self.edited;
        let height = ui.available_height() - 92.0;
        ScrollArea::vertical().auto_shrink([false, false]).max_height(height).show(ui, |ui| {
            row(ui, "Game mode", "For players who join for the first time.", |ui| choice(ui, "gamemode", &mut s.gamemode, &GAMEMODES));
            row(ui, "Difficulty", "", |ui| choice(ui, "difficulty", &mut s.difficulty, &DIFFICULTIES));
            row(ui, "Most players at once", "", |ui| {
                ui.add(DragValue::new(&mut s.max_players).range(1..=1000));
            });
            row(ui, "View distance", "In chunks of 16 blocks. More looks better and needs a faster computer.", |ui| {
                ui.add(egui::Slider::new(&mut s.view_distance, 2..=32));
            });
            let hint = if has_world {
                "The world exists already. A seed only counts for a new world."
            } else {
                "The same seed gives the same world. Empty means random."
            };
            row(ui, "Seed", hint, |ui| {
                ui.add_enabled(!has_world, TextEdit::singleline(&mut s.seed).desired_width(200.0).margin(vec2(8.0, 6.0)).hint_text("random"));
            });
            let hint = if s.online_mode {
                "Only people with a real Minecraft account can join."
            } else {
                "Careful: anybody can join under any name, even yours. Use this only for testing."
            };
            row(ui, "Check accounts", hint, |ui| {
                let state = if s.online_mode { "On" } else { "Off" };
                ui.checkbox(&mut s.online_mode, state);
            });
            row(ui, "Port", "Leave it at 25565 unless something else uses it.", |ui| {
                ui.add(DragValue::new(&mut s.port).range(1..=65535).custom_formatter(|n, _| format!("{n:.0}")));
            });
        });
        ui.add_space(6.0);
        match &self.saved {
            Some(Err(why)) => {
                notice(ui, p.red, why);
            }
            _ if self.needs_restart => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Saved. The server uses it after a restart.").color(p.yellow));
                    if ui.add_enabled(matches!(self.server.state, State::Online { .. }), egui::Button::new("Restart now")).clicked() {
                        self.restart = true;
                        self.server.stop();
                    }
                });
            }
            Some(Ok(())) => {
                ui.label(RichText::new("Saved.").color(p.green));
            }
            None => {
                dim(ui, format!("There are more settings in {FILE}."));
            }
        }
        let changed = self.edited != current;
        ui.horizontal(|ui| {
            let fill = if changed { p.go } else { p.line };
            if ui.add_enabled_ui(changed, |ui| filled(ui, "Save", fill, vec2(120.0, 36.0))).inner.clicked() {
                let result = self.edited.save(&self.folder.path, &current).map_err(|e| format!("The settings can't be saved. {}", plain(&e)));
                if result.is_ok() {
                    self.needs_restart = self.server.is_active();
                    self.load_settings();
                }
                self.saved = Some(result);
            }
            if changed && ui.add(egui::Button::new("Undo").min_size(vec2(90.0, 36.0))).clicked() {
                self.edited = current;
            }
        });
    }

    fn dialogs(&mut self, ui: &mut Ui) {
        let Some(dialog) = &self.dialog else { return };
        let (heading, text, yes) = match dialog {
            Dialog::Ban(name) => (format!("Ban {name}?"), format!("{name} can't join any more, until you type: pardon {name}"), "Ban"),
            Dialog::Kill => ("End the server now?".into(), "Everything since the last save is lost. Wait a bit longer if you can.".into(), "End it"),
            Dialog::Close => {
                ("The server is still running".into(), "Closing the launcher stops the server. The world is saved first.".into(), "Stop and close")
            }
        };
        let answer = Modal::new(Id::unique("dialog")).frame(egui::Frame::popup(ui.style()).inner_margin(22)).show(ui.ctx(), |ui| {
            ui.set_width(400.0);
            ui.add_space(6.0);
            title(ui, &heading);
            ui.add(egui::Label::new(text).wrap());
            ui.add_space(12.0);
            let halt = palette(ui).halt;
            choose(ui, halt, yes, "Cancel")
        });
        let answer = answer.inner.or(answer.should_close().then_some(false));
        match (answer, self.dialog.take()) {
            (None, dialog) => self.dialog = dialog,
            (Some(true), Some(Dialog::Ban(name))) => self.server.send(&format!("ban {name}")),
            (Some(true), Some(Dialog::Kill)) => self.server.kill(),
            (Some(true), Some(Dialog::Close)) => {
                self.close_when_stopped = true;
                self.server.stop();
            }
            _ => {}
        }
    }
}

/// One setting: name and explanation at the left, the control at the right.
fn row(ui: &mut Ui, name: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let left = ui.available_width() - 250.0;
        if hint.is_empty() {
            ui.allocate_ui_with_layout(vec2(left, 30.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(left);
                ui.label(name);
            });
        } else {
            ui.allocate_ui_with_layout(vec2(left, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.set_width(left);
                ui.label(name);
                small(ui, hint);
            });
        }
        control(ui);
    });
    ui.separator();
}

fn choice(ui: &mut Ui, id: &str, value: &mut String, options: &[&str]) {
    let title = |s: &str| s.chars().take(1).flat_map(char::to_uppercase).chain(s.chars().skip(1)).collect::<String>();
    ComboBox::from_id_salt(id).width(160.0).selected_text(title(value)).show_ui(ui, |ui| {
        for o in options {
            ui.selectable_value(value, o.to_string(), title(o));
        }
    });
}

pub fn open_folder(path: &Path) {
    let program = PathBuf::from(if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    if let Ok(mut child) = std::process::Command::new(program).arg(path).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// The address of this computer in its network. Nothing is sent: connecting a UDP socket only picks the way out.
fn lan_address() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then(|| ip.to_string())
}
