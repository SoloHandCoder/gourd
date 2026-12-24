//! The questions and the progress when the world is outdated.
use super::style::{self, Mark, dim, notice, palette, small, title, yes_no};
use crate::install::Folder;
use crate::plain;
use crate::release::megabytes;
use crate::server::Wake;
use crate::upgrade::{self, Plan, STEPS};
use eframe::egui::{self, Id, Key, Modal, ProgressBar, Ui};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

pub struct UpgradeView {
    folder: Folder,
    wake: Wake,
    stage: Stage,
}

enum Stage {
    /// The server works out what there is to do.
    Looking(Receiver<News>),
    Question(Plan),
    Working {
        news: Receiver<News>,
        cancel: Arc<AtomicBool>,
        step: usize,
        percent: u32,
        /// Somebody wants to close the window.
        leaving: bool,
    },
    Failed(String),
    Over(Outcome),
}

/// How it ended.
pub enum Outcome {
    /// Nothing is in the way of the server any more. With what there is to say about it.
    Ready(Vec<String>),
    Declined,
}

enum News {
    Plan(Result<Option<Plan>, String>),
    Progress(usize, u32),
    Done(Result<Vec<String>, String>),
}

impl UpgradeView {
    pub fn new(folder: Folder, wake: Wake) -> Self {
        let mut view = Self { folder, wake, stage: Stage::Over(Outcome::Declined) };
        view.look();
        view
    }

    fn background(&self, work: impl FnOnce(&Folder, &dyn Fn(News)) + Send + 'static) -> Receiver<News> {
        let (to, from): (Sender<News>, _) = channel();
        let (folder, wake) = (self.folder.clone(), self.wake.clone());
        std::thread::spawn(move || {
            work(&folder, &|news| {
                let _ = to.send(news);
                wake();
            });
        });
        from
    }
    fn look(&mut self) {
        let news = self.background(|folder, tell| tell(News::Plan(Plan::load(folder).map_err(|e| plain(&e)))));
        self.stage = Stage::Looking(news);
    }
    fn work(&mut self) {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let news = self.background(move |folder, tell| {
            let result = upgrade::run(folder, &stop, &|step, percent| tell(News::Progress(step, percent)));
            tell(News::Done(result.map_err(|e| plain(&e))));
        });
        self.stage = Stage::Working { news, cancel, step: 1, percent: 0, leaving: false };
    }

    /// True while the world is being worked on.
    pub fn is_working(&self) -> bool {
        matches!(self.stage, Stage::Working { .. })
    }
    pub fn ask_to_close(&mut self) {
        if let Stage::Working { leaving, .. } = &mut self.stage {
            *leaving = true;
        }
    }

    /// Takes in what the background work has to say. Returns the outcome once.
    pub fn poll(&mut self) -> Option<Outcome> {
        let next = match &mut self.stage {
            Stage::Looking(news) => match news.try_recv().ok()? {
                News::Plan(Ok(Some(plan))) => Stage::Question(plan),
                News::Plan(Ok(None)) => Stage::Over(Outcome::Ready(vec![])),
                News::Plan(Err(why)) => Stage::Failed(why),
                _ => return None,
            },
            Stage::Working { news, step, percent, cancel, .. } => loop {
                match news.try_recv().ok()? {
                    News::Progress(s, p) => (*step, *percent) = (s, p),
                    News::Done(Ok(said)) => break Stage::Over(Outcome::Ready(said)),
                    News::Done(Err(_)) if cancel.load(Ordering::Relaxed) => break Stage::Over(Outcome::Declined),
                    News::Done(Err(why)) => break Stage::Failed(why),
                    News::Plan(_) => {}
                }
            },
            Stage::Over(_) => Stage::Over(Outcome::Declined),
            _ => return None,
        };
        match std::mem::replace(&mut self.stage, next) {
            Stage::Over(outcome) => Some(outcome),
            _ => self.poll(),
        }
    }

    /// True if the window should close when the work has stopped.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        if matches!(self.stage, Stage::Looking(_) | Stage::Over(_)) {
            return false;
        }
        let window = Modal::new(Id::unique("upgrade")).frame(egui::Frame::popup(ui.style()).inner_margin(22));
        let answer = window.show(ui.ctx(), |ui| {
            ui.set_width(500.0);
            ui.add_space(6.0);
            match &self.stage {
                Stage::Question(plan) => question(ui, plan),
                Stage::Working { leaving: true, .. } => {
                    title(ui, "The world is still being upgraded");
                    ui.label("Closing the launcher stops this. Your world stays as it was.");
                    ui.add_space(12.0);
                    let halt = palette(ui).halt;
                    style::choose(ui, halt, "Stop and close", "Go on")
                }
                Stage::Working { step, percent, cancel, .. } => {
                    progress(ui, *step, *percent, cancel);
                    None
                }
                Stage::Failed(why) => {
                    title(ui, "The upgrade didn't work");
                    notice(ui, palette(ui).red, why);
                    ui.add_space(12.0);
                    yes_no(ui, "Try again", "Close")
                }
                Stage::Looking(_) | Stage::Over(_) => None,
            }
        });
        let escape = !self.is_working() && ui.input(|i| i.key_pressed(Key::Escape));
        let Some(yes) = answer.inner.or(escape.then_some(false)) else { return false };
        match &mut self.stage {
            Stage::Working { leaving, cancel, .. } => {
                *leaving = false;
                if yes {
                    cancel.store(true, Ordering::Relaxed);
                }
                return yes;
            }
            Stage::Question(Plan { problem: None, .. }) if yes => self.work(),
            _ if yes => self.look(),
            _ => self.stage = Stage::Over(Outcome::Declined),
        }
        ui.ctx().request_repaint();
        false
    }
}

fn question(ui: &mut Ui, plan: &Plan) -> Option<bool> {
    let p = palette(ui);
    title(ui, "This world is outdated. Upgrade it?");
    ui.label(match plan.parts {
        0 => format!("The world \"{}\" was last saved by Minecraft {}. Gourd needs {}.", plan.world, plan.from, plan.to),
        n => format!(
            "In the world \"{}\", {n} chunks or players were last saved by an older version of Minecraft. Gourd needs {}.",
            plan.world, plan.to
        ),
    });
    if let Some(problem) = &plan.problem {
        notice(ui, p.red, problem);
        ui.add_space(12.0);
        return yes_no(ui, "Try again", "Close");
    }
    let what = if plan.java { "and Java are" } else { "is" };
    for line in [
        format!("Your old world is kept in the folder \"{}\".", plan.backup),
        format!(
            "The official Minecraft server {what} downloaded from Mojang ({}) to upgrade a copy, and deleted afterwards.",
            megabytes(plan.download)
        ),
        format!("The world has {}. This can take minutes, or longer for large worlds.", megabytes(plan.bytes)),
    ] {
        ui.horizontal_top(|ui| {
            ui.label("  •");
            ui.add(egui::Label::new(line).wrap());
        });
    }
    notice(ui, p.yellow, "Things from mods and data packs may get lost. Older versions of Minecraft can't open the upgraded world.");
    if !plan.apart.is_empty() {
        let text = format!("The Nether and the End are in folders of their own ({}). They are not taken over.", plan.apart.join(", "));
        notice(ui, p.yellow, &text);
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        dim(ui, "With Yes you accept Mojang's EULA:");
        ui.hyperlink(&plan.eula);
    });
    ui.add_space(12.0);
    yes_no(ui, "Yes", "No")
}

fn progress(ui: &mut Ui, step: usize, percent: u32, cancel: &AtomicBool) {
    title(ui, "Upgrading the world");
    for (n, name) in (1..).zip(STEPS) {
        style::step(
            ui,
            name,
            if n < step {
                Mark::Done
            } else if n == step {
                Mark::Busy
            } else {
                Mark::Later
            },
        );
    }
    ui.add_space(8.0);
    ui.add(ProgressBar::new(percent as f32 / 100.0).fill(palette(ui).go).show_percentage());
    ui.add_space(8.0);
    let stopping = cancel.load(Ordering::Relaxed);
    // the last step takes a moment and is better not interrupted
    ui.add_enabled_ui(!stopping && step < STEPS.len(), |ui| {
        if ui.button(if stopping { "Cancelling …" } else { "Cancel" }).clicked() {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    small(ui, "Your world stays as it is until the new one is ready.");
}
