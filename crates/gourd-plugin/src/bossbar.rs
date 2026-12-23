use crate::Player;
use crate::rt::{act, new_id};
use gourd_plugin_types::{BarChange, Request};
use std::fmt::Display;

/// A bar at the top of the screen. All changes show at once.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f() {
/// let bar = boss_bar("&eRound 1").color("green").show_all();
/// countdown(60, move |left| {
///     bar.set_progress(left as f32 / 60.0);
///     bar.set_title(format!("&eRound 1 - {left}s"));
///     if left == 0 {
///         bar.remove();
///     }
/// });
/// # }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BossBar(u32);
/// Makes a full, white bar that nobody sees yet.
pub fn boss_bar(title: impl Display) -> BossBar {
    let b = BossBar(new_id());
    b.change(BarChange::Create { title: title.to_string() });
    b
}
impl BossBar {
    #[track_caller]
    fn change(self, c: BarChange) {
        act(Request::Bar(self.0, c));
    }
    /// pink, blue, red, green, yellow, purple or white
    #[track_caller]
    pub fn color(self, color: &str) -> Self {
        self.set_color(color);
        self
    }
    /// 0.0 to 1.0
    pub fn progress(self, p: f32) -> Self {
        self.set_progress(p);
        self
    }
    /// Splits the bar into 6, 10, 12 or 20 parts; 0 is smooth.
    #[track_caller]
    pub fn segments(self, n: u8) -> Self {
        self.change(BarChange::Segments(n));
        self
    }
    /// Shows it to one more player.
    pub fn show(self, player: impl Into<Player>) -> Self {
        self.change(BarChange::Show(player.into().0.0));
        self
    }
    /// Shows it to everyone, also to those who join later.
    pub fn show_all(self) -> Self {
        self.change(BarChange::ShowAll);
        self
    }
    pub fn hide(self, player: impl Into<Player>) {
        self.change(BarChange::Hide(player.into().0.0));
    }
    pub fn hide_all(self) {
        self.change(BarChange::HideAll);
    }
    pub fn set_title(self, title: impl Display) {
        self.change(BarChange::Title(title.to_string()));
    }
    pub fn set_progress(self, p: f32) {
        self.change(BarChange::Progress(p));
    }
    #[track_caller]
    pub fn set_color(self, color: &str) {
        self.change(BarChange::Color(color.into()));
    }
    /// Gets rid of it. It can't be shown again.
    pub fn remove(self) {
        self.change(BarChange::Remove);
    }
}
