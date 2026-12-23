//! What plugins keep on disk: `data.json`, `config.toml` and `plugins/permissions.toml`.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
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

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    global: Map<String, Value>,
    players: BTreeMap<String, SavedPlayer>,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedPlayer {
    name: String,
    data: Map<String, Value>,
}

/// Key-value data of one plugin.
#[derive(Default)]
pub struct Store {
    /// `plugins/<name>`; `None` keeps everything in memory.
    dir: Option<PathBuf>,
    saved: Saved,
    dirty: bool,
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
        map.get(key).map(Value::to_string)
    }
    pub fn set(&mut self, player: Option<(u128, String)>, key: String, json: Option<&str>) -> Result<(), String> {
        let value: Option<Value> = json.map(serde_json::from_str).transpose().map_err(|e| e.to_string())?;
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
        match value {
            Some(v) => map.insert(key, v),
            None => map.remove(&key),
        };
        self.dirty = true;
        Ok(())
    }
    pub fn all_players(&self, key: &str) -> Vec<(u128, String, String)> {
        let of = |(id, p): (&String, &SavedPlayer)| Some((u128::from_str_radix(id, 16).ok()?, p.name.clone(), p.data.get(key)?.to_string()));
        self.saved.players.iter().filter_map(of).collect()
    }
    pub fn flush(&mut self) -> Result<()> {
        if let Some(p) = self.file()
            && std::mem::take(&mut self.dirty)
        {
            write(&p, &serde_json::to_string_pretty(&self.saved)?)?;
        }
        Ok(())
    }

    /// Reads the config file, adding settings that are missing. Returns all settings as JSON.
    pub fn config(&self, defaults: &str, docs: &[(String, String)]) -> Result<String> {
        let Value::Object(mut settings) = serde_json::from_str(defaults)? else { anyhow::bail!("a config must be a struct") };
        let Some(path) = self.dir.as_ref().map(|d| d.join("config.toml")) else { return Ok(defaults.into()) };
        let old = if path.exists() { std::fs::read_to_string(&path)? } else { String::new() };
        let user: toml::Table = toml::from_str(&old).with_context(|| format!("{} has a mistake", path.display()))?;
        let missing: Vec<_> = docs.iter().filter(|(k, _)| !user.contains_key(k) && !old.contains(&format!("# {k} = \n"))).collect();
        if !missing.is_empty() {
            let (mut top, mut tables) = (String::new(), String::new());
            for (k, doc) in missing {
                // TOML has no null, so an unset option is only mentioned
                let v = &settings[k];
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
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn permissions() {
        let mut p = Permissions { everyone: vec!["a.b".into()], ..Default::default() };
        p.set("Al", "shop.*".into(), true, "").unwrap();
        assert!(p.has("Bo", "a.b") && !p.has("Bo", "shop.use") && p.has("al", "shop.use"));
        p.set("Al", "shop.*".into(), false, "").unwrap();
        assert!(!p.has("Al", "shop.use"));
    }
}
