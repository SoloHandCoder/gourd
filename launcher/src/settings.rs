//! The settings in `gourd.toml` that the launcher offers. Everything else in the file is left as it is.
use anyhow::{Context, Result};
use std::path::Path;
use toml_edit::{DocumentMut, Item, Value};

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
        let aside = folder.join("gourd.toml.new");
        // may be a link, and may be closed to others because of the password in it
        let path = path.canonicalize().unwrap_or(path);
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

fn read(path: &Path) -> Result<DocumentMut> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{} can't be read", path.display()))?;
    text.parse().with_context(|| format!("{FILE} has a mistake"))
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
