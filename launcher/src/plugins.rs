//! Plugins in the plugins folder, and those that can be installed with one click.
use crate::release::{Asset, Source};
use crate::settings::Grant;
use anyhow::{Context, Result, ensure};
use semver::Version;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

/// A plugin that can be installed from here. Every one has a repository of its own next to Gourd's.
pub struct Offer {
    pub name: &'static str,
    pub repository: &'static str,
    pub file: &'static str,
    pub about: &'static str,
    /// What is good to know before the first use.
    pub hint: &'static str,
    listen: &'static [&'static str],
    connect: &'static [&'static str],
    virtual_players: bool,
    translate: bool,
}

pub const OFFERS: [Offer; 4] = [
    Offer {
        name: "Skript",
        repository: "gourd-skript",
        file: "gourd_skript.wasm",
        about: "Make your own commands, menus and minigames in almost plain English, without programming.",
        hint: "Your scripts go into the folder plugins/Skript.",
        listen: &[],
        connect: &[],
        virtual_players: false,
        translate: false,
    },
    Offer {
        name: "Simple Voice Chat",
        repository: "gourd-simple-voice-chat",
        file: "simple_voice_chat.wasm",
        about: "Players hear each other when they are close. They need the mod Simple Voice Chat.",
        hint: "For friends outside of your network, your router has to forward port 24454 (UDP).",
        listen: &["udp:24454"],
        connect: &[],
        virtual_players: false,
        translate: false,
    },
    Offer {
        name: "ViaVersion",
        repository: "gourd-viaversion",
        file: "gourd_viaversion.wasm",
        about: "Players with older versions of Minecraft can join.",
        hint: "",
        listen: &[],
        connect: &[],
        virtual_players: false,
        translate: true,
    },
    Offer {
        name: "Geyser",
        repository: "gourd-geyser",
        file: "gourd_geyser.wasm",
        about: "Players with the Bedrock Edition can join, from phones, tablets, consoles and Windows.",
        hint: "Early version. They join with port 19132.",
        listen: &["udp:19132", "tcp:19132"],
        connect: &["client.discovery.minecraft-services.net:443", "authorization.franchise.minecraft-services.net:443"],
        virtual_players: true,
        translate: false,
    },
];

impl Offer {
    /// What it can't work without.
    pub fn grant(&self) -> Grant {
        let all = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        Grant {
            listen: all(self.listen),
            connect: all(self.connect),
            virtual_players: self.virtual_players,
            translate: self.translate,
            launcher_tab: false,
        }
    }

    /// The newest version that is published.
    pub fn latest(&self, source: &Source) -> Result<Found> {
        let release = source.of(self.repository).latest()?;
        let asset = release.asset(self.file).with_context(|| format!("Version {} has no file {}.", release.version, self.file))?;
        Ok(Found { asset: asset.clone(), version: release.version })
    }

    /// Puts the plugin into its folder and allows it what it needs. Nothing is changed if something goes wrong.
    pub fn install(&self, found: &Found, server: &Path, dir: &Path, source: &Source, progress: &dyn Fn(f32)) -> Result<()> {
        std::fs::create_dir_all(dir).context("The plugins folder can't be made.")?;
        let aside = dir.join(format!("{}.part", self.file));
        let work = || {
            let mut file = File::create(&aside).context("The plugins folder can't be written to.")?;
            let hash = source.download(&found.asset, &mut file, &AtomicBool::new(false), progress)?;
            file.flush()?;
            drop(file);
            let wanted = found.sum().with_context(|| format!("There is no checksum for {}, so it can't be verified.", self.file))?;
            ensure!(wanted.eq_ignore_ascii_case(&hash), "The download is damaged: {} doesn't match its checksum. It was not installed.", self.file);
            // without its rights the plugin would start and complain
            self.grant().add(server, self.name)?;
            std::fs::rename(&aside, dir.join(self.file)).context("The plugin can't be put into its folder.")
        };
        work().inspect_err(|_| {
            let _ = std::fs::remove_file(&aside);
        })
    }
}

/// What can be downloaded for an [`Offer`].
#[derive(Clone, Debug)]
pub struct Found {
    pub version: Version,
    pub asset: Asset,
}
impl Found {
    /// The SHA-256 sum that GitHub made.
    fn sum(&self) -> Option<&str> {
        self.asset.digest.as_deref()?.strip_prefix("sha256:")
    }
}

/// A plugin file that is there.
#[derive(Clone, Debug, PartialEq)]
pub struct Plugin {
    pub file: String,
    pub size: u64,
    changed: Option<SystemTime>,
    pub sum: String,
    pub about: Option<About>,
}

/// What a plugin says of itself.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
}

impl Plugin {
    /// The offer this came from.
    pub fn offer(&self) -> Option<&'static Offer> {
        OFFERS.iter().find(|o| o.file == self.file)
    }
    /// Plugins made before 0.2 don't say their name.
    pub fn name(&self) -> Option<&str> {
        self.about.as_ref().map(|a| a.name.as_str()).or(self.offer().map(|o| o.name))
    }
    /// True if there is something newer than this.
    pub fn is_older(&self, found: &Found) -> bool {
        let own = self.about.as_ref().and_then(|a| Version::parse(&a.version).ok());
        found.sum().is_some_and(|s| !s.eq_ignore_ascii_case(&self.sum)) && own.is_none_or(|v| v < found.version)
    }
}

/// All plugins in a folder. Files that are the same as in `known` aren't read again.
pub fn list(dir: &Path, known: &[Plugin]) -> Vec<Plugin> {
    let mut all = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, file) = (e.path(), e.file_name().to_string_lossy().into_owned());
        let Some(meta) = path.metadata().ok().filter(|m| m.is_file() && path.extension().is_some_and(|x| x == "wasm")) else { continue };
        let (size, changed) = (meta.len(), meta.modified().ok());
        if let Some(same) = known.iter().find(|p| p.file == file && p.size == size && p.changed == changed) {
            all.push(same.clone());
            continue;
        }
        let bytes = std::fs::read(&path).unwrap_or_default();
        let sum = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        all.push(Plugin { file, size, changed, sum, about: about(&bytes) });
    }
    all.sort_by(|a, b| a.file.cmp(&b.file));
    all
}

/// The settings of a plugin. The server doesn't mind capital letters in the name of the folder either.
pub fn config_file(dir: &Path, name: &str) -> PathBuf {
    let exact = dir.join(name);
    let same = |f: &std::fs::DirEntry| f.file_name().to_string_lossy().eq_ignore_ascii_case(name) && f.path().is_dir();
    let folder = if exact.is_dir() { exact } else { std::fs::read_dir(dir).ok().and_then(|d| d.flatten().find(same)).map_or(exact, |f| f.path()) };
    folder.join("config.toml")
}

/// Finds the name, version, author and description in a plugin, on a line each between two marks.
fn about(wasm: &[u8]) -> Option<About> {
    const MARK: &[u8] = b"\x01gourd.plugin\x01";
    if !wasm.starts_with(b"\0asm") {
        return None;
    }
    let start = wasm.windows(MARK.len()).position(|w| w == MARK)? + MARK.len();
    let end = wasm[start..].iter().take(4096).position(|b| *b == 1)?;
    let text = std::str::from_utf8(&wasm[start..start + end]).ok()?;
    let mut lines = text.splitn(4, '\n').map(|l| l.chars().filter(|c| !c.is_control()).take(300).collect::<String>());
    let mut next = || lines.next().unwrap_or_default();
    Some(About { name: next(), version: next(), author: next(), description: next() }).filter(|a| is_name(&a.name))
}
/// The server has the same rule. The name leads to a folder.
fn is_name(s: &str) -> bool {
    (1..=40).contains(&s.len()) && s.trim() == s && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_ ".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_say_who_they_are() {
        let file = |text: &str| format!("\0asm\x01\0\0\0 some code \x01gourd.plugin\x01{text}\x01 more").into_bytes();
        let a = about(&file("My Plugin\n1.2.3\nMe\nDoes\nthings")).unwrap();
        assert_eq!((a.name.as_str(), a.version.as_str(), a.author.as_str(), a.description.as_str()), ("My Plugin", "1.2.3", "Me", "Doesthings"));
        assert!(about(&file("../evil\n1\n\n")).is_none());
        assert!(about(b"\0asm\x01\0\0\0\x01gourd.plugin\x01A\n1").is_none());
        assert!(about(b"\0asm\x01\0\0\0").is_none());
    }
}
