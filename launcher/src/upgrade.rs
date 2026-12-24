//! Brings a world of an older Minecraft version up to date. The server does the work: `gourd upgrade-world`.
use crate::install::Folder;
use crate::process;
use crate::server::LAUNCHED;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// The server ends with this code if its world has to be upgraded first.
pub const EXIT_CODE: i32 = 26;
/// How long it gets to clean up after a cancel.
const PATIENCE: Duration = Duration::from_secs(20);

pub const STEPS: [&str; 6] = [
    "Download the official server from Mojang",
    "Get Java, which it needs",
    "Copy the world",
    "Upgrade the copy",
    "Finish the places where players were",
    "Check the new world and put it in place",
];

/// What the server would do.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub world: String,
    pub from: String,
    pub to: String,
    /// How many chunks and players are old, if the rest of the world isn't.
    pub parts: usize,
    /// The folder that the old world will be in.
    pub backup: String,
    /// Size of the world and of the downloads.
    pub bytes: u64,
    pub download: u64,
    /// Java is among the downloads.
    pub java: bool,
    /// Folders with other dimensions that are not taken over.
    pub apart: Vec<String>,
    pub eula: String,
    /// Why it can't work.
    pub problem: Option<String>,
}

fn command(folder: &Folder, option: &str) -> Command {
    let mut c = process::hidden(&folder.server(), &folder.path);
    c.args(["upgrade-world", option]).env(LAUNCHED, "1").env("NO_COLOR", "1");
    c
}

impl Plan {
    /// Asks the server. `None` if there is nothing to upgrade.
    pub fn load(folder: &Folder) -> Result<Option<Self>> {
        let last = std::cell::RefCell::new(String::new());
        process::follow(command(folder, "--plan"), &AtomicBool::new(false), Duration::ZERO, &|l| *last.borrow_mut() = l.into())?;
        serde_json::from_str(&last.borrow()).context("The server doesn't say what has to be done.")
    }
}

/// Upgrades the world, which includes a yes to Mojang's EULA. Reports the number of the step and how many percent of it are
/// done, and returns what else the server had to say about the result. If it fails, the world is as it was.
pub fn run(folder: &Folder, cancel: &AtomicBool, report: &dyn Fn(usize, u32)) -> Result<Vec<String>> {
    let step = std::cell::Cell::new(0);
    let said = std::cell::RefCell::new(vec![]);
    let line = |l: &str| {
        if let Some(n) = l.strip_prefix('[').and_then(|l| l.split_once('/')?.0.parse().ok()) {
            step.set(n);
            said.borrow_mut().clear();
            report(n, 0);
        } else if let Some(p) = l.strip_suffix(" %").and_then(|p| p.trim().parse().ok()) {
            report(step.get(), p);
        } else if step.get() == STEPS.len() {
            said.borrow_mut().push(l.to_owned());
        }
    };
    process::follow(command(folder, "--yes"), cancel, PATIENCE, &line)?;
    Ok(said.into_inner())
}
