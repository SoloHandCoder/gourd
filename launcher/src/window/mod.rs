//! The launcher as a window.
mod main_view;
mod plugins_view;
mod stats;
mod style;
mod tab_view;
mod upgrade_view;

use crate::install::{Folder, Installed, Next, Step, install_server, update_launcher};
use crate::plain;
use crate::release::{EULA, Release, Source, megabytes, server_asset};
use crate::server::Server;
use eframe::egui::{self, Align, Layout, ProgressBar, RichText, ScrollArea, Spinner, Ui, ViewportCommand, vec2};
use main_view::MainView;
use semver::Version;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use style::{Mark, card, dim, notice, palette, small, yes_no};

/// Fails if no window can be opened.
pub fn run(folder: Folder, source: Source) -> eframe::Result {
    let viewport = egui::ViewportBuilder::default()
        .with_title("Gourd")
        .with_app_id("gourd-launcher")
        .with_icon(style::icon())
        .with_inner_size([1000.0, 680.0])
        .with_min_inner_size([760.0, 520.0]);
    let options = eframe::NativeOptions { viewport, centered: true, ..Default::default() };
    eframe::run_native("Gourd", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, folder, source)))))
}

struct App {
    folder: Folder,
    source: Source,
    screen: Screen,
    main: MainView,
    /// The window closes as soon as the running work is done.
    closing: bool,
}

enum Screen {
    Checking {
        news: Receiver<News>,
        installed: Option<Installed>,
    },
    Question(Next),
    Working(Job),
    Failed {
        why: String,
        job: Plan,
    },
    /// The new launcher is in place, but this one still runs. `why` says what went wrong when starting it.
    Restart {
        version: Version,
        new: Version,
        why: Option<String>,
    },
    Main,
}

/// What was agreed to.
#[derive(Clone)]
struct Plan {
    release: Release,
    from: Option<Version>,
    server: bool,
    launcher: bool,
}

struct Job {
    plan: Plan,
    news: Receiver<News>,
    cancel: Arc<AtomicBool>,
    step: Step,
    part: f32,
}

/// Messages of the background threads.
enum News {
    Installed(Installed),
    Next(Next),
    Progress(Step, f32),
    /// The server is done. If the launcher itself couldn't be updated, this says why.
    Done(Result<Option<String>, String>),
}

/// Runs work in the background and wakes the window with every message.
fn background(ctx: &egui::Context, work: impl FnOnce(&dyn Fn(News)) + Send + 'static) -> Receiver<News> {
    let (to, from): (Sender<News>, _) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        work(&|news| {
            let _ = to.send(news);
            ctx.request_repaint();
        });
    });
    from
}

impl App {
    fn new(ctx: &egui::Context, folder: Folder, source: Source) -> Self {
        style::apply(ctx);
        let wake = ctx.clone();
        let server = Server::new(folder.clone(), Arc::new(move || wake.request_repaint()));
        let main = MainView::new(folder.clone(), server, source.clone());
        let screen = Self::check(ctx, &folder, &source);
        Self { folder, source, screen, main, closing: false }
    }

    fn check(ctx: &egui::Context, folder: &Folder, source: &Source) -> Screen {
        let (folder, source) = (folder.clone(), source.clone());
        let news = background(ctx, move |tell| {
            folder.recover();
            let installed = folder.installed();
            tell(News::Installed(installed.clone()));
            tell(News::Next(folder.next(&installed, &source)));
        });
        Screen::Checking { news, installed: None }
    }

    fn work(&self, ctx: &egui::Context, plan: Plan) -> Screen {
        let cancel = Arc::new(AtomicBool::new(false));
        let (folder, source, p, stop) = (self.folder.clone(), self.source.clone(), plan.clone(), cancel.clone());
        let news = background(ctx, move |tell| {
            let report = |step, part| tell(News::Progress(step, part));
            if p.server
                && let Err(e) = install_server(&folder, &source, &p.release, &stop, &report)
            {
                return tell(News::Done(Err(plain(&e))));
            }
            let launcher = if p.launcher { update_launcher(&folder, &source, &p.release, &stop, &report) } else { Ok(()) };
            tell(News::Done(Ok(launcher.err().map(|e| plain(&e)))));
        });
        let step = if plan.server { Step::Download } else { Step::Launcher };
        Screen::Working(Job { plan, news, cancel, step, part: 0.0 })
    }

    /// Takes in messages of background work.
    fn receive(&mut self) {
        let next = match &mut self.screen {
            Screen::Checking { news, installed } => {
                let mut next = None;
                while let Ok(n) = news.try_recv() {
                    match n {
                        News::Installed(i) => *installed = Some(i),
                        News::Next(n) => next = Some(Screen::Question(n)),
                        _ => {}
                    }
                }
                next
            }
            Screen::Working(job) => {
                let mut next = None;
                while let Ok(n) = job.news.try_recv() {
                    match n {
                        News::Progress(step, part) => (job.step, job.part) = (step, part),
                        News::Done(Err(why)) => next = Some(Screen::Failed { why, job: job.plan.clone() }),
                        News::Done(Ok(launcher)) => {
                            let release = &job.plan.release;
                            let version = if job.plan.server { Some(&release.version) } else { job.plan.from.as_ref() };
                            let restart = job.plan.launcher && launcher.is_none();
                            let note = launcher
                                .map(|e| format!("The launcher itself couldn't be updated: {e} You can download it again from {}", release.page));
                            next = version.cloned().map(|version| match restart {
                                true => Screen::Restart { version, new: release.version.clone(), why: None },
                                false => Screen::Question(Next::Run { version, note }),
                            });
                        }
                        _ => {}
                    }
                }
                next
            }
            _ => None,
        };
        if let Some(next) = next {
            self.screen = next;
        }
    }

    fn enter_main(&mut self, version: Version, start: bool) {
        self.main.open(version);
        if start {
            self.main.start();
        }
        self.screen = Screen::Main;
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.receive();
        self.main.poll();
        let working = matches!(self.screen, Screen::Working(_));
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
            if let Screen::Working(job) = &self.screen {
                job.cancel.store(true, Ordering::Relaxed);
                self.closing = true;
            } else if self.main.is_busy() {
                self.main.ask_to_close();
            }
        }
        let busy = working || self.main.is_busy();
        if ctx.input(|i| i.viewport().close_requested()) && busy {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        if !busy && (self.closing || self.main.close_when_stopped) {
            self.closing = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut next = None;
        match &mut self.screen {
            Screen::Main => {
                if self.main.show(ui) {
                    next = Some(Self::check(&ctx, &self.folder, &self.source));
                }
            }
            Screen::Checking { installed, .. } => {
                let mut skip = None;
                centered(ui, |ui| {
                    heading(ui, "Looking for the newest version");
                    ui.horizontal(|ui| {
                        ui.add(Spinner::new().size(20.0));
                        dim(ui, "This takes a few seconds at most.");
                    });
                    if let Some(Installed::Yes(v)) = installed {
                        ui.add_space(8.0);
                        if ui.button("Skip this").clicked() {
                            skip = Some(v.clone());
                        }
                    }
                });
                next = skip.map(|version| Screen::Question(Next::Run { version, note: None }));
            }
            Screen::Question(question) => {
                let question = question.clone();
                let mut answer = None;
                centered(ui, |ui| answer = ask(ui, &self.folder, &question));
                match (question, answer) {
                    (_, None) => {}
                    (Next::Install { release, .. }, Some(true)) => {
                        next = Some(self.work(&ctx, Plan { release, from: None, server: true, launcher: false }));
                    }
                    (Next::Update { release, from, server, launcher }, Some(true)) => {
                        next = Some(self.work(&ctx, Plan { release, from, server, launcher }));
                    }
                    (Next::Update { from: Some(version), .. }, Some(false)) => next = Some(Screen::Question(Next::Run { version, note: None })),
                    (Next::Run { version, .. }, Some(start)) => self.enter_main(version, start),
                    (Next::Stuck(_), Some(true)) => next = Some(Self::check(&ctx, &self.folder, &self.source)),
                    (_, Some(false)) => ctx.send_viewport_cmd(ViewportCommand::Close),
                }
            }
            Screen::Working(job) => centered(ui, |ui| progress(ui, job)),
            Screen::Restart { version, new, why } => {
                let mut answer = None;
                centered(ui, |ui| {
                    heading(ui, "Restart the launcher?");
                    if let Some(why) = why {
                        notice(ui, palette(ui).red, why);
                        ui.add_space(6.0);
                    }
                    ui.label(format!("The launcher was updated to {new}, too. You see what is new in it after a restart."));
                    small(ui, "No goes on with the old one. The new one opens the next time.");
                    ui.add_space(14.0);
                    answer = yes_no(ui, "Yes", "No");
                });
                match answer {
                    None => {}
                    Some(true) => match self.folder.restart_launcher() {
                        Ok(()) => ctx.send_viewport_cmd(ViewportCommand::Close),
                        Err(e) => *why = Some(format!("The new launcher doesn't start: {}", plain(&e))),
                    },
                    Some(false) => next = Some(Screen::Question(Next::Run { version: version.clone(), note: None })),
                }
            }
            Screen::Failed { why, job } => {
                let (job, mut answer) = (job.clone(), None);
                centered(ui, |ui| {
                    heading(ui, if job.from.is_some() { "The update didn't work" } else { "The installation didn't work" });
                    notice(ui, palette(ui).red, why);
                    match &job.from {
                        Some(v) => dim(ui, format!("Nothing was changed: Gourd {v} is still installed.")),
                        None => dim(ui, "Nothing was left behind in the folder."),
                    };
                    ui.add_space(14.0);
                    answer = yes_no(ui, "Try again", if job.from.is_some() { "Go on" } else { "Quit" });
                });
                match (answer, job.from.clone()) {
                    (None, _) => {}
                    (Some(true), _) => next = Some(self.work(&ctx, job)),
                    (Some(false), Some(version)) => next = Some(Screen::Question(Next::Run { version, note: None })),
                    (Some(false), None) => ctx.send_viewport_cmd(ViewportCommand::Close),
                }
            }
        }
        if let Some(next) = next {
            self.screen = next;
            ctx.request_repaint();
        }
    }
}

/// One card in the middle of the window.
fn centered(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    egui::CentralPanel::default().show(ui, |ui| {
        ui.horizontal(|ui| style::right_to_left(ui, theme_button));
        ScrollArea::vertical().show(ui, |ui| {
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                ui.add_space(12.0);
                style::logo(ui, 72.0);
                ui.add_space(8.0);
                ui.allocate_ui_with_layout(vec2(600.0, 0.0), Layout::top_down(Align::Min), |ui| {
                    card(ui, 28, |ui| {
                        ui.set_width(544.0);
                        content(ui);
                    });
                });
                ui.add_space(12.0);
            });
        });
    });
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).heading().strong()).wrap());
    ui.add_space(6.0);
}

fn theme_button(ui: &mut Ui) {
    let dark = ui.visuals().dark_mode;
    if ui.button(if dark { "Light" } else { "Dark" }).on_hover_text("Switch between light and dark").clicked() {
        ui.ctx().set_theme(if dark { egui::Theme::Light } else { egui::Theme::Dark });
    }
}

fn ask(ui: &mut Ui, folder: &Folder, question: &Next) -> Option<bool> {
    let p = palette(ui);
    let gap = |ui: &mut Ui| ui.add_space(14.0);
    match question {
        Next::Install { release, other_files } => {
            heading(ui, "Install the Gourd server here?");
            ui.label(format!("This will install whatever is needed to run Gourd {}:", release.version));
            let size = release.asset(&server_asset()).map_or(0, |a| a.size);
            for line in [format!("the server ({} to download)", megabytes(size)), "a folder for plugins".into(), "a settings file, gourd.toml".into()]
            {
                ui.label(format!("   •  {line}"));
            }
            ui.label("   •  Minecraft's own files, straight from Mojang (64 MB to download)");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                dim(ui, "Mojang's EULA applies to them:");
                ui.hyperlink(EULA);
            });
            ui.add_space(6.0);
            dim(ui, "Everything goes into this folder:");
            ui.add(egui::Label::new(RichText::new(folder.path.display().to_string()).monospace()).wrap());
            if !other_files.is_empty() {
                let names = other_files.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                let more = if other_files.len() > 3 { format!(" and {} more", other_files.len() - 3) } else { String::new() };
                ui.add_space(6.0);
                let text =
                    format!("This folder already has other files in it: {names}{more}. It's tidier to move the launcher to a new folder first.");
                notice(ui, p.yellow, &text);
            }
            gap(ui);
            yes_no(ui, "Yes", "No")
        }
        Next::Update { release, from, server, .. } => {
            heading(ui, if from.is_some() { "Update Gourd?" } else { "Repair Gourd?" });
            match from {
                Some(v) if *server => ui.label(format!("Version {} is available. You have {v}.", release.version)),
                Some(_) => ui.label(format!("A new launcher is available: {}. You have {}.", release.version, env!("CARGO_PKG_VERSION"))),
                None => ui.label(format!("The server in this folder doesn't work. Version {} can replace it.", release.version)),
            };
            dim(ui, "Your worlds, settings and plugins stay as they are.");
            if let Some(notes) = release.short_notes() {
                ui.add_space(6.0);
                style::title(ui, "What is new");
                ScrollArea::vertical().max_height(170.0).auto_shrink([false, true]).show(ui, |ui| ui.add(egui::Label::new(notes).wrap()));
            }
            if release.page.starts_with("https://") {
                ui.hyperlink_to("Open the release page", &release.page);
            }
            gap(ui);
            yes_no(ui, "Yes", "No")
        }
        Next::Run { version, note } => {
            heading(ui, &format!("Gourd {version} is installed"));
            if let Some(note) = note {
                notice(ui, p.yellow, note);
                ui.add_space(6.0);
            }
            ui.label("Do you want to run the server?");
            small(ui, "No opens the launcher without starting it, for example to change the settings first.");
            gap(ui);
            yes_no(ui, "Yes", "No")
        }
        Next::Stuck(why) => {
            heading(ui, "Gourd can't be installed right now");
            notice(ui, p.red, why);
            gap(ui);
            yes_no(ui, "Try again", "Quit")
        }
    }
}

fn progress(ui: &mut Ui, job: &Job) {
    let version = &job.plan.release.version;
    heading(ui, &if job.plan.from.is_some() { format!("Updating to Gourd {version}") } else { format!("Installing Gourd {version}") });
    let steps = [
        (Step::Download, "Download the server"),
        (Step::Verify, "Check the download"),
        (Step::Files, "Download Minecraft's own files from Mojang"),
        (Step::Place, "Put the server in place"),
        (Step::Settings, "Get the plugins folder and the settings ready"),
        (Step::Launcher, "Update the launcher"),
    ];
    let p = palette(ui);
    for (step, name) in steps {
        if if step == Step::Launcher { !job.plan.launcher } else { !job.plan.server } {
            continue;
        }
        let done = step < job.step || step == job.step && job.part >= 1.0;
        let mark = if done {
            Mark::Done
        } else if step == job.step {
            Mark::Busy
        } else {
            Mark::Later
        };
        style::step(ui, name, mark);
    }
    ui.add_space(10.0);
    if matches!(job.step, Step::Download | Step::Files | Step::Launcher) {
        ui.add(ProgressBar::new(job.part).fill(p.go).show_percentage());
        ui.add_space(10.0);
        if job.step != Step::Launcher && ui.button("Cancel").clicked() {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}
