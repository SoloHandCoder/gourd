//! What plugins keep on disk: `data.json`, `config.toml` and `plugins/permissions.toml`.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Replaces a file in one step, so a crash never leaves half of it.
fn write(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).with_context(|| format!("could not write {}", path.display()))
}

/// Everything one plugin may keep in `data.json`, which is written in one go. Larger things belong in files.
const DATA_LIMIT: usize = 128 << 20;

/// Kept as text: numbers of any size survive, and reading is quick.
type Data = BTreeMap<String, Box<RawValue>>;
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    global: Data,
    players: BTreeMap<String, SavedPlayer>,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedPlayer {
    name: String,
    data: Data,
}

/// Key-value data of one plugin.
#[derive(Default)]
pub struct Store {
    /// `plugins/<name>`; `None` keeps everything in memory.
    dir: Option<PathBuf>,
    saved: Saved,
    /// Bytes in there.
    size: usize,
    dirty: bool,
}
fn size(key: &str, value: &RawValue) -> usize {
    key.len() + value.get().len()
}
fn hex(uuid: u128) -> String {
    format!("{uuid:032x}")
}
impl Store {
    pub fn open(dir: Option<PathBuf>) -> Result<Self> {
        let mut s = Self { dir, ..Self::default() };
        if let Some(p) = s.file()
            && p.exists()
        {
            let text = std::fs::read_to_string(&p)?;
            s.saved = serde_json::from_str(&text).with_context(|| format!("{} is damaged, fix or delete it", p.display()))?;
            let all = s.saved.players.values().map(|p| &p.data).chain([&s.saved.global]);
            s.size = all.flatten().map(|(k, v)| size(k, v)).sum();
        }
        Ok(s)
    }
    fn file(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join("data.json"))
    }
    pub fn get(&self, player: Option<u128>, key: &str) -> Option<String> {
        let map = match player {
            Some(p) => &self.saved.players.get(&hex(p))?.data,
            None => &self.saved.global,
        };
        map.get(key).map(|v| v.get().to_owned())
    }
    pub fn set(&mut self, player: Option<(u128, String)>, key: String, json: Option<&str>) -> Result<(), String> {
        let value: Option<Box<RawValue>> = json.map(serde_json::from_str).transpose().map_err(|e| e.to_string())?;
        let map = match player {
            Some((id, name)) => {
                let p = self.saved.players.entry(hex(id)).or_default();
                if !name.is_empty() {
                    p.name = name;
                }
                &mut p.data
            }
            None => &mut self.saved.global,
        };
        let left = self.size - map.get(&key).map_or(0, |v| size(&key, v));
        let new = value.as_ref().map_or(0, |v| size(&key, v));
        if new > 0 && left + new > DATA_LIMIT {
            return Err(format!("a plugin can save {} MB. Use write_file for large things", DATA_LIMIT >> 20));
        }
        self.size = left + new;
        match value {
            Some(v) => map.insert(key, v),
            None => map.remove(&key),
        };
        self.dirty = true;
        Ok(())
    }
    pub fn all_players(&self, key: &str) -> Vec<(u128, String, String)> {
        let of = |(id, p): (&String, &SavedPlayer)| Some((u128::from_str_radix(id, 16).ok()?, p.name.clone(), p.data.get(key)?.get().to_owned()));
        self.saved.players.iter().filter_map(of).collect()
    }
    pub fn flush(&mut self) -> Result<()> {
        if let Some(p) = self.file()
            && self.dirty
        {
            write(&p, &serde_json::to_string_pretty(&self.saved)?)?;
            self.dirty = false; // else it is tried again later
        }
        Ok(())
    }

    /// Reads the config file, adding settings that are missing. Returns all settings as JSON.
    pub fn config(&self, defaults: &str, docs: &[(String, String)]) -> Result<String> {
        let Value::Object(mut settings) = serde_json::from_str(defaults)? else { anyhow::bail!("a config must be a struct") };
        let Some(path) = self.dir.as_ref().map(|d| d.join("config.toml")) else { return Ok(defaults.into()) };
        let old = if path.exists() { std::fs::read_to_string(&path)?.replace("\r\n", "\n") } else { String::new() };
        let user: toml::Table = toml::from_str(&old).with_context(|| format!("{} has a mistake", path.display()))?;
        let mentioned = |k: &str| old.lines().any(|l| l.trim_end() == format!("# {k} ="));
        let missing: Vec<_> = docs.iter().filter(|(k, _)| !user.contains_key(k) && !mentioned(k)).collect();
        if !missing.is_empty() {
            let (mut top, mut tables) = (String::new(), String::new());
            for (k, doc) in missing {
                // TOML has no null, so an unset option is only mentioned
                let v = settings.get(k).unwrap_or(&Value::Null);
                let mut entry: String = doc.lines().map(|l| format!("# {l}\n")).collect();
                if v.is_null() {
                    top += &format!("{entry}# {k} = \n\n");
                    continue;
                }
                let mut one = toml::Table::new();
                one.insert(k.clone(), toml::Value::try_from(v)?);
                entry += &toml::to_string_pretty(&one)?;
                entry.push('\n');
                *(if entry.lines().any(|l| l.starts_with('[')) { &mut tables } else { &mut top }) += &entry;
            }
            // plain settings must come before the first table
            write(&path, &format!("{}\n", format!("{top}{old}\n{tables}").trim_end()))?;
        }
        for (k, v) in user {
            settings.insert(k, serde_json::to_value(v)?);
        }
        Ok(Value::Object(settings).to_string())
    }
}

/// Who may do what, besides operators, who may do everything.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Permissions {
    everyone: Vec<String>,
    /// By player name.
    players: BTreeMap<String, Vec<String>>,
}
const PERMISSIONS_HELP: &str = "# Permissions of plugins. Operators have all of them. \"shop.*\" includes everything that starts with \"shop.\".
# everyone = [\"homes.use\"]
# [players]
# Alice = [\"shop.*\"]

";
impl Permissions {
    fn path(dir: &str) -> PathBuf {
        Path::new(dir).join("permissions.toml")
    }
    pub fn open(dir: &str) -> Result<Self> {
        let p = Self::path(dir);
        if !p.exists() {
            write(&p, PERMISSIONS_HELP)?;
        }
        toml::from_str(&std::fs::read_to_string(&p)?).with_context(|| format!("{} has a mistake", p.display()))
    }
    pub fn has(&self, player: &str, permission: &str) -> bool {
        let covers = |p: &String| match p.strip_suffix('*') {
            Some(start) => permission.starts_with(start),
            None => p == permission,
        };
        let own = self.players.iter().filter(|(n, _)| n.eq_ignore_ascii_case(player)).flat_map(|(_, l)| l);
        self.everyone.iter().chain(own).any(covers)
    }
    pub fn set(&mut self, player: &str, permission: String, on: bool, dir: &str) -> Result<()> {
        // the owner may have changed the file; if it has a mistake, writing it would lose everything in it
        if !dir.is_empty() {
            *self = Self::open(dir)?;
        }
        let list = self.players.entry(player.into()).or_default();
        let had = list.contains(&permission);
        match (on, had) {
            (true, false) => list.push(permission),
            (false, true) => list.retain(|p| *p != permission),
            _ => return Ok(()),
        }
        if dir.is_empty() {
            return Ok(());
        }
        write(&Self::path(dir), &format!("{PERMISSIONS_HELP}{}", toml::to_string_pretty(self)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gourd-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn data_survives() {
        let d = dir("data");
        let mut s = Store::open(Some(d.clone())).unwrap();
        s.set(None, "a".into(), Some("[1,2]")).unwrap();
        s.set(Some((7, "Al".into())), "coins".into(), Some("5")).unwrap();
        s.set(Some((8, "Bo".into())), "gems".into(), Some("1")).unwrap();
        s.flush().unwrap();
        let mut s = Store::open(Some(d.clone())).unwrap();
        assert_eq!(s.get(None, "a").unwrap(), "[1,2]");
        assert_eq!(s.all_players("coins"), vec![(7, "Al".into(), "5".into())]);
        s.set(None, "a".into(), None).unwrap();
        assert_eq!(s.get(None, "a"), None);
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn data_comes_back_as_it_was() {
        let d = dir("exact");
        let mut s = Store::open(Some(d.clone())).unwrap();
        let big = u128::MAX.to_string();
        s.set(None, "big".into(), Some(&big)).unwrap();
        // the deepest JSON that plugins can read; the file has more around it
        let deep = "[".repeat(127) + &"]".repeat(127);
        s.set(Some((1, "Al".into())), "deep".into(), Some(&deep)).unwrap();
        assert!(s.set(None, "bad".into(), Some("{")).is_err());
        s.flush().unwrap();
        let s = Store::open(Some(d.clone())).unwrap();
        assert_eq!((s.get(None, "big"), s.get(Some(1), "deep")), (Some(big), Some(deep)));
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn a_failed_write_is_tried_again() {
        let d = dir("retry");
        let mut s = Store::open(Some(d.clone())).unwrap();
        s.set(None, "a".into(), Some("1")).unwrap();
        std::fs::write(&d, "a file where the folder should be").unwrap();
        s.flush().unwrap_err();
        std::fs::remove_file(&d).unwrap();
        s.flush().unwrap();
        assert_eq!(Store::open(Some(d.clone())).unwrap().get(None, "a").unwrap(), "1");
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn data_has_a_limit() {
        let mut s = Store::default();
        let text = format!("\"{}\"", "x".repeat(DATA_LIMIT / 4));
        let mut set = |k: &str, v: Option<&str>| s.set(None, k.into(), v);
        assert!((0..3).all(|i| set(&i.to_string(), Some(&text)).is_ok()));
        assert!(set("3", Some(&text)).is_err());
        // replacing and deleting make room
        set("0", Some(&text)).unwrap();
        set("0", None).unwrap();
        set("3", Some(&text)).unwrap();
    }
    #[test]
    fn config_keeps_what_the_owner_wrote() {
        let d = dir("config");
        let s = Store::open(Some(d.clone())).unwrap();
        let docs = |k: &[&str]| k.iter().map(|k| (k.to_string(), format!("About {k}"))).collect::<Vec<_>>();
        s.config(r#"{"speed":1.5,"shop":{"open":true}}"#, &docs(&["speed", "shop"])).unwrap();
        let file = d.join("config.toml");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("# About speed\nspeed = 1.5"), "{text}");
        std::fs::write(&file, text.replace("1.5", "2 # fast")).unwrap();
        let got = s.config(r#"{"speed":1.5,"shop":{"open":true},"name":"x"}"#, &docs(&["speed", "shop", "name"])).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&got).unwrap(), serde_json::json!({"speed":2,"shop":{"open":true},"name":"x"}));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("2 # fast") && text.contains("name = \"x\""), "{text}");
        toml::from_str::<toml::Table>(&text).unwrap();
        // an unset option is mentioned once, whatever editor saved the file
        for _ in 0..3 {
            s.config(r#"{"color":null}"#, &docs(&["color"])).unwrap();
            let text = std::fs::read_to_string(&file).unwrap();
            assert_eq!(text.matches("# color =").count(), 1);
            std::fs::write(&file, text.replace('\r', "").replace(" \n", "\n").replace('\n', "\r\n")).unwrap();
        }
        // a broken plugin
        s.config("{}", &docs(&["nothing"])).unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn permissions() {
        let mut p = Permissions { everyone: vec!["a.b".into()], ..Default::default() };
        p.set("Al", "shop.*".into(), true, "").unwrap();
        assert!(p.has("Bo", "a.b") && !p.has("Bo", "shop.use") && p.has("al", "shop.use"));
        p.set("Al", "shop.*".into(), false, "").unwrap();
        assert!(!p.has("Al", "shop.use"));

        // what the owner writes while the server runs stays, even if it has a mistake
        let d = dir("permissions");
        let (dir, file) = (d.to_str().unwrap(), Permissions::path(d.to_str().unwrap()));
        let mut p = Permissions::open(dir).unwrap();
        std::fs::write(&file, "everyone = [\"a.b\"]").unwrap();
        p.set("Al", "x".into(), true, dir).unwrap();
        let p = Permissions::open(dir).unwrap();
        assert!(p.has("Bo", "a.b") && p.has("Al", "x"));
        std::fs::write(&file, "everyone = [\"a.b\"").unwrap();
        assert!(Permissions::default().set("Al", "y".into(), true, dir).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "everyone = [\"a.b\"");
        std::fs::remove_dir_all(d).unwrap();
    }
}
