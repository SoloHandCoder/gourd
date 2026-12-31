//! The settings in `gourd.toml` that the launcher offers. Everything else in the file is left as it is.
use anyhow::{Context, Result, anyhow};
use std::collections::HashSet;
use std::path::Path;
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};

pub const FILE: &str = "gourd.toml";
pub const DEFAULT_PORT: u16 = 25565;
pub const GAMEMODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];
pub const DIFFICULTIES: [&str; 4] = ["peaceful", "easy", "normal", "hard"];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub gamemode: String,
    pub difficulty: String,
    pub max_players: i64,
    pub seed: String,
    pub online_mode: bool,
    /// The part of `address` before the port.
    pub host: String,
    pub port: u16,
    pub view_distance: i64,
    pub world_dir: String,
    pub plugin_dir: String,
}

/// The server's own defaults, for keys that are missing.
impl Default for Settings {
    fn default() -> Self {
        Self {
            gamemode: "survival".into(),
            difficulty: "easy".into(),
            max_players: 20,
            seed: String::new(),
            online_mode: true,
            host: "0.0.0.0".into(),
            port: DEFAULT_PORT,
            view_distance: 10,
            world_dir: "world".into(),
            plugin_dir: "plugins".into(),
        }
    }
}

impl Settings {
    /// Reads the file in `folder`; the defaults if there is none.
    pub fn load(folder: &Path) -> Result<Self> {
        let path = folder.join(FILE);
        if !path.exists() {
            return Ok(Self::default());
        }
        let doc = read(&path)?;
        let text = |key: &str, default: String| doc.get(key).and_then(Item::as_str).map_or(default, str::to_owned);
        let number = |key: &str, default: i64| doc.get(key).and_then(Item::as_integer).unwrap_or(default);
        let d = Self::default();
        let address = text("address", format!("{}:{}", d.host, d.port));
        let (host, port) = address.rsplit_once(':').and_then(|(h, p)| Some((h.to_owned(), p.parse().ok()?))).unwrap_or((d.host, d.port));
        Ok(Self {
            gamemode: text("gamemode", d.gamemode),
            difficulty: text("difficulty", d.difficulty),
            max_players: number("max_players", d.max_players),
            seed: text("seed", d.seed),
            online_mode: doc.get("online_mode").and_then(Item::as_bool).unwrap_or(d.online_mode),
            host,
            port,
            view_distance: number("view_distance", d.view_distance),
            world_dir: text("world_dir", d.world_dir),
            plugin_dir: text("plugin_dir", d.plugin_dir),
        })
    }

    /// Writes what differs from `before`. The file is read again first, because the server changes it too.
    pub fn save(&self, folder: &Path, before: &Settings) -> Result<()> {
        let path = folder.join(FILE);
        let mut doc = if path.exists() { read(&path)? } else { DocumentMut::new() };
        let mut set = |key: &str, changed: bool, value: Value| {
            if changed {
                set_key(&mut doc, key, value);
            }
        };
        set("gamemode", self.gamemode != before.gamemode, self.gamemode.as_str().into());
        set("difficulty", self.difficulty != before.difficulty, self.difficulty.as_str().into());
        set("max_players", self.max_players != before.max_players, self.max_players.into());
        set("seed", self.seed != before.seed, self.seed.as_str().into());
        set("online_mode", self.online_mode != before.online_mode, self.online_mode.into());
        set("address", self.port != before.port, format!("{}:{}", self.host, self.port).into());
        set("view_distance", self.view_distance != before.view_distance, self.view_distance.into());
        write(&path, &doc)
    }
}

/// Replaces a TOML file as a whole.
pub fn write(path: &Path, doc: &DocumentMut) -> Result<()> {
    let aside = path.with_extension("toml.new");
    // may be a link, and may be closed to others because of the password in it
    let path = path.canonicalize().unwrap_or(path.into());
    let write = || {
        std::fs::write(&aside, doc.to_string())?;
        if let Ok(old) = path.metadata() {
            std::fs::set_permissions(&aside, old.permissions())?;
        }
        std::fs::rename(&aside, &path)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&aside);
    })?;
    Ok(())
}

/// What the owner allows a plugin, in `[plugins."Name"]`.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct Grant {
    /// `udp:24454`
    pub listen: Vec<String>,
    /// `example.com:443`
    pub connect: Vec<String>,
    pub virtual_players: bool,
    pub translate: bool,
    /// Show its tabs in the launcher.
    pub launcher_tab: bool,
}

/// The section of a plugin; it is made if it is missing. Capital letters don't matter.
fn section<'a>(doc: &'a mut DocumentMut, plugin: &str) -> Result<&'a mut dyn TableLike> {
    let wrong = || anyhow!("{FILE} has a mistake at [plugins]");
    let all = doc.entry("plugins").or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let all = all.as_table_like_mut().ok_or_else(wrong)?;
    let name = all.iter().map(|(k, _)| k.to_owned()).find(|k| k.eq_ignore_ascii_case(plugin)).unwrap_or(plugin.into());
    all.entry(&name).or_insert_with(|| Item::Table(Table::new())).as_table_like_mut().ok_or_else(wrong)
}

impl Grant {
    /// Adds this to what the plugin may do already.
    pub fn add(&self, folder: &Path, plugin: &str) -> Result<()> {
        if *self == Self::default() {
            return Ok(());
        }
        change(folder, plugin, |s| {
            for (key, wanted) in [("listen", &self.listen), ("connect", &self.connect)] {
                if wanted.is_empty() {
                    continue;
                }
                let list = s.entry(key).or_insert_with(|| Item::Value(Array::new().into())).as_array_mut();
                let list = list.with_context(|| format!("{FILE} has a mistake at {key} of {plugin}"))?;
                for w in wanted {
                    if !list.iter().any(|v| v.as_str() == Some(w)) {
                        list.push(w.as_str());
                    }
                }
            }
            for (key, on) in [("virtual_players", self.virtual_players), ("translate", self.translate), ("launcher_tab", self.launcher_tab)] {
                if on {
                    s.insert(key, Item::Value(true.into()));
                }
            }
            Ok(())
        })
    }
    /// What this means for the owner, in plain words.
    pub fn explain(&self) -> Vec<String> {
        let mut all = vec![];
        let port = |l: &String| l.rsplit(':').next().unwrap_or(l).to_owned();
        let mut ports: Vec<String> = self.listen.iter().map(port).collect();
        ports.dedup();
        if !ports.is_empty() {
            all.push(format!("opens port {} for players", ports.join(" and ")));
        }
        if !self.connect.is_empty() {
            // the last two parts say whose it is
            let owner = |c: &String| {
                let host = c.rsplit_once(':').map_or(c.as_str(), |(h, _)| h);
                host.rmatch_indices('.').nth(1).map_or(host, |(i, _)| &host[i + 1..]).to_owned()
            };
            let mut hosts: Vec<String> = self.connect.iter().map(owner).collect();
            hosts.dedup();
            all.push(format!("connects to {}", hosts.join(" and ")));
        }
        if self.virtual_players {
            all.push("checks the accounts of its players itself".into());
        }
        if self.translate {
            all.push("translates everything between the server and players with other versions".into());
        }
        all
    }
}

fn change(folder: &Path, plugin: &str, how: impl FnOnce(&mut dyn TableLike) -> Result<()>) -> Result<()> {
    let path = folder.join(FILE);
    let mut doc = if path.exists() { read(&path)? } else { DocumentMut::new() };
    how(section(&mut doc, plugin)?)?;
    write(&path, &doc)
}

/// Shows or hides the tabs of a plugin.
pub fn set_tab(folder: &Path, plugin: &str, on: bool) -> Result<()> {
    change(folder, plugin, |s| {
        s.insert("launcher_tab", Item::Value(on.into()));
        Ok(())
    })
}
/// The plugins whose tabs are shown, in lower case.
pub fn shown_tabs(folder: &Path) -> HashSet<String> {
    let Ok(doc) = read(&folder.join(FILE)) else { return HashSet::new() };
    let all = doc.get("plugins").and_then(Item::as_table_like);
    let on = |i: &Item| i.as_table_like().and_then(|t| t.get("launcher_tab")).and_then(Item::as_bool) == Some(true);
    all.into_iter().flat_map(|t| t.iter()).filter(|(_, i)| on(i)).map(|(k, _)| k.to_lowercase()).collect()
}

/// Replaces a value and keeps the comment behind it.
fn set_key(doc: &mut DocumentMut, key: &str, mut value: Value) {
    if let Some(old) = doc.get_mut(key).and_then(Item::as_value_mut) {
        *value.decor_mut() = old.decor().clone();
        *old = value;
    } else {
        doc.insert(key, Item::Value(value));
    }
}

pub fn read(path: &Path) -> Result<DocumentMut> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{} can't be read", path.display()))?;
    text.parse().with_context(|| format!("{} has a mistake", path.file_name().unwrap_or_default().to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_keeps_comments_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, "# my server\naddress = \"[::]:25565\" # all\nfuture_key = [1, 2]\nmax_players = 5 # friends\n\n[plugins.\"Voice Chat\"]\nlisten = [\"udp:24454\"] # allowed\n")
            .unwrap();
        let before = Settings::load(dir.path()).unwrap();
        assert_eq!((before.max_players, before.port, before.host.as_str()), (5, 25565, "[::]"));
        // the server changes the file while the launcher shows it
        let text = std::fs::read_to_string(&file).unwrap().replace("future_key = [1, 2]", "future_key = [3]\npvp = false");
        std::fs::write(&file, text).unwrap();
        let after = Settings { max_players: 8, port: 25570, seed: "a \"b\"".into(), ..before.clone() };
        after.save(dir.path(), &before).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# my server\naddress = \"[::]:25570\" # all\nfuture_key = [3]\npvp = false\nmax_players = 8 # friends\nseed = 'a \"b\"'\n\n[plugins.\"Voice Chat\"]\nlisten = [\"udp:24454\"] # allowed\n"
        );
        assert_eq!(Settings::load(dir.path()).unwrap(), after);
    }

    #[test]
    fn plugins_are_allowed_what_they_need() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, "motd = \"hi\"\n\n# mine\n[plugins.\"Voice Chat\"]\nlisten = [\"udp:1\"] # old\n").unwrap();
        let grant = Grant { listen: vec!["udp:1".into(), "udp:2".into()], translate: true, ..Default::default() };
        grant.add(dir.path(), "voice chat").unwrap();
        grant.add(dir.path(), "voice chat").unwrap();
        Grant { connect: vec!["a.b:443".into()], ..Default::default() }.add(dir.path(), "New One").unwrap();
        Grant::default().add(dir.path(), "Nothing").unwrap();
        set_tab(dir.path(), "NEW ONE", true).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "motd = \"hi\"\n\n# mine\n[plugins.\"Voice Chat\"]\nlisten = [\"udp:1\", \"udp:2\"] # old\ntranslate = true\n\n[plugins.\"New One\"]\nconnect = [\"a.b:443\"]\nlauncher_tab = true\n"
        );
        assert_eq!(shown_tabs(dir.path()), HashSet::from(["new one".to_string()]));
        set_tab(dir.path(), "New One", false).unwrap();
        assert!(shown_tabs(dir.path()).is_empty());
        // a file without any plugins, and none at all
        std::fs::write(&file, "seed = \"\"\n").unwrap();
        set_tab(dir.path(), "A", true).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "seed = \"\"\n\n[plugins.A]\nlauncher_tab = true\n");
    }

    /// The file has the password of the remote console in it, and may be kept elsewhere.
    #[cfg(unix)]
    #[test]
    fn saving_keeps_links_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (link, file) = (dir.path().join(FILE), elsewhere.path().join("mine.toml"));
        std::fs::write(&file, "max_players = 5\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let before = Settings::load(dir.path()).unwrap();
        Settings { max_players: 8, ..before.clone() }.save(dir.path(), &before).unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "max_players = 8\n");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}
