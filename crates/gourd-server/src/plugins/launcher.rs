//! Tabs of plugins in the launcher.
//!
//! The launcher sets [`VARIABLE`] to a random word. From then on, lines on the console that begin with the byte 1 and this word
//! are JSON messages between the two, [`Order`] in and [`News`] out. Nobody else knows the word: neither what players write in
//! the chat nor what plugins log can look like such a line.
use super::{Call, CallError, PluginId, Plugins, call_and_drain, encode};
use crate::server::Server;
use gourd_plugin_types::{TabInput, TabView, decode};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::sync::LazyLock;

pub const VARIABLE: &str = "GOURD_LAUNCHER";
const TABS_LIMIT: usize = 8;
const TITLE_LIMIT: usize = 24;
/// Bytes a plugin may show at once.
const VIEW_LIMIT: usize = 1 << 20;

/// What a line begins with. `None` without a launcher, or with one from before there were tabs.
static MARK: LazyLock<Option<String>> = LazyLock::new(|| {
    let word = std::env::var(VARIABLE).ok()?;
    (word.len() >= 16 && word.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| format!("\x01{word} "))
});

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Order {
    /// Send what is in a tab.
    Show { plugin: String, tab: u32, input: TabInput },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum News<'a> {
    /// All plugins that run.
    Plugins(Vec<Running<'a>>),
    Tab {
        plugin: &'a str,
        tab: u32,
        view: TabView,
    },
}
#[derive(Serialize)]
struct Running<'a> {
    name: &'a str,
    version: &'a str,
    file: String,
    tabs: &'a [(u32, String)],
}

fn tell(news: &News) {
    if let (Some(mark), Ok(json)) = (&*MARK, serde_json::to_string(news)) {
        // in one piece, so that nothing from another thread gets in between
        let _ = std::io::stdout().lock().write_all(format!("{mark}{json}\n").as_bytes());
    }
}

/// True if the line was a message of the launcher.
pub fn read(s: &mut Server, line: &str) -> bool {
    let Some(json) = MARK.as_ref().and_then(|m| line.strip_prefix(m.as_str())) else { return false };
    match serde_json::from_str(json) {
        Ok(Order::Show { plugin, tab, input }) => {
            if let Some(view) = show(s, &plugin, tab, input) {
                tell(&News::Tab { plugin: &plugin, tab, view });
            }
        }
        Err(e) => tracing::debug!("the launcher wants something unknown: {e}"),
    }
    true
}

/// `None` if there is no such tab.
pub fn show(s: &mut Server, plugin: &str, tab: u32, input: TabInput) -> Option<TabView> {
    let id = s.plugins.by_name(plugin).filter(|p| p.tabs.iter().any(|t| t.0 == tab))?.id;
    let error = |e: &str| TabView { error: Some(e.into()), ..Default::default() };
    Some(match call_and_drain(s, id, &encode(&Call::LauncherTab(tab, input))) {
        Ok(out) if out.len() > VIEW_LIMIT => error("This tab has too much in it to be shown."),
        Ok(out) => decode(&out).unwrap_or_else(|_| error("The plugin answered something that makes no sense.")),
        Err(CallError::Busy) => error("The plugin is busy."),
        Err(CallError::Off) => error("The plugin crashed, see the console."),
    })
}

pub fn add(s: &mut Server, plugin: PluginId, id: u32, title: String) -> Result<(), String> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > TITLE_LIMIT || title.contains(char::is_control) {
        return Err(format!("{title:?} can't be the title of a tab, it needs 1 to {TITLE_LIMIT} letters"));
    }
    let Some(p) = s.plugins.slot(plugin) else { return Ok(()) };
    if p.tabs.len() >= TABS_LIMIT {
        return Err(format!("a plugin can't have more than {TABS_LIMIT} tabs"));
    }
    p.tabs.push((id, title.into()));
    Ok(())
}

impl Plugins {
    /// Tells the launcher which plugins run, if that is different from last time.
    pub(super) fn tell_launcher(&mut self) {
        if MARK.is_none() {
            return;
        }
        let state: Vec<PluginId> = self.list.iter().filter(|p| p.error.is_none()).map(|p| p.id).collect();
        if self.told.as_ref() != Some(&state) {
            let running = self.list.iter().filter(|p| p.error.is_none());
            let all = running.map(|p| Running { name: &p.info.name, version: &p.info.version, file: super::file_name(&p.path), tabs: &p.tabs });
            tell(&News::Plugins(all.collect()));
            self.told = Some(state);
        }
    }
}
