use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// `gourd.toml`. Missing keys take their defaults; the file is created on first start.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub address: String,
    pub motd: String,
    pub max_players: usize,
    /// Check accounts with Mojang. Turn off only for local testing.
    pub online_mode: bool,
    pub view_distance: i32,
    pub simulation_distance: i32,
    /// survival, creative, adventure or spectator
    pub gamemode: String,
    /// peaceful, easy, normal or hard
    pub difficulty: String,
    /// `normal` or `flat`
    pub world_type: String,
    /// Empty picks a random seed on first start.
    pub seed: String,
    pub world_dir: String,
    pub plugin_dir: String,
    /// Reload a plugin when its file changes. Handy while writing one.
    pub plugin_auto_reload: bool,
    pub pvp: bool,
    /// Players who hang in the air without being able to fly are kicked unless this is on.
    pub allow_flight: bool,
    /// Animals and monsters appear by themselves.
    pub spawn_mobs: bool,
    pub whitelist: bool,
    /// Packets of at least this many bytes are compressed; -1 turns compression off.
    pub compression_threshold: i32,
    /// Refuse players whose session was started from another address (VPNs, proxies). Online mode only.
    pub prevent_proxy_connections: bool,
    /// Where official services are looked up. Change only to test against a local mock.
    pub discovery_url: String,
    /// Players sending more packets than this per second are kicked; 0 turns the limit off.
    pub max_packets_per_second: u32,
    /// Connections one address may open within 10 seconds; 0 turns the limit off. Local connections are never limited.
    pub connections_per_address: u32,
    /// Operator level of players who are not in ops.json. Leave at 0 on real servers.
    pub default_op_level: i32,
    /// Players who do nothing for this many minutes are kicked; 0 turns that off.
    pub player_idle_timeout: i32,
    /// Remote console, off when the password is empty.
    pub rcon_address: String,
    pub rcon_password: String,
    /// What each plugin may do beyond the game: `[plugins."Name"]`. See `plugins/permits.rs`.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub plugins: std::collections::BTreeMap<String, toml::Value>,

    /// Folder of the config file, where ban lists and the like are kept.
    #[serde(skip)]
    pub dir: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            address: "0.0.0.0:25565".into(),
            motd: "&6A Gourd server".into(),
            max_players: 20,
            online_mode: true,
            view_distance: 10,
            simulation_distance: 8,
            gamemode: "survival".into(),
            difficulty: "easy".into(),
            world_type: "normal".into(),
            seed: String::new(),
            world_dir: "world".into(),
            plugin_dir: "plugins".into(),
            plugin_auto_reload: false,
            pvp: true,
            allow_flight: false,
            spawn_mobs: true,
            whitelist: false,
            compression_threshold: 256,
            prevent_proxy_connections: false,
            discovery_url: "https://discovery.minecraftservices.com/minecraft/client".into(),
            max_packets_per_second: 500,
            connections_per_address: 20,
            default_op_level: 0,
            player_idle_timeout: 0,
            rcon_address: "127.0.0.1:25575".into(),
            rcon_password: String::new(),
            plugins: Default::default(),
            dir: PathBuf::new(),
        }
    }
}

impl Config {
    /// Size from which packets are compressed.
    pub fn compression(&self) -> Option<usize> {
        usize::try_from(self.compression_threshold).ok()
    }
    pub fn load(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        let dir = path.parent().unwrap_or(Path::new("")).to_owned();
        if !path.exists() {
            let c = Self { dir, ..Self::default() };
            std::fs::write(path, toml::to_string_pretty(&c)?)?;
            return Ok(c);
        }
        let text = std::fs::read_to_string(path)?;
        let mut c: Self = toml::from_str(&text)?;
        // not an error, so that settings of other versions don't stop the server
        for key in unknown_keys(&text)? {
            tracing::warn!("{} has an unknown setting: {key}", path.display());
        }
        c.dir = dir;
        c.view_distance = c.view_distance.clamp(2, 32);
        c.simulation_distance = c.simulation_distance.clamp(2, c.view_distance);
        Ok(c)
    }

    /// False for in-memory servers (tests), which must not touch the disk.
    pub fn persistent(&self) -> bool {
        !self.world_dir.is_empty()
    }
    pub fn file(&self) -> PathBuf {
        self.dir.join("gourd.toml")
    }
    /// What the owner allows a plugin right now: they change the file while the server runs, then reload the plugin.
    pub fn grant(&self, plugin: &str) -> anyhow::Result<crate::plugins::Grant> {
        let all = if self.persistent() && self.file().exists() {
            let table: toml::Table =
                std::fs::read_to_string(self.file())?.parse().with_context(|| format!("{} has a mistake", self.file().display()))?;
            table.get("plugins").and_then(|p| p.as_table()).cloned().unwrap_or_default().into_iter().collect()
        } else {
            self.plugins.clone()
        };
        let section = all.into_iter().find(|(name, _)| name.eq_ignore_ascii_case(plugin));
        let read = |(name, v): (String, toml::Value)| v.try_into().with_context(|| format!("[plugins.{name:?}] in {}", self.file().display()));
        section.map_or(Ok(Default::default()), read)
    }
    /// Changes one setting in the config file, leaving the rest of the file as the owner wrote it.
    pub fn persist(&self, key: &str, value: impl Into<toml::Value>) {
        if !self.persistent() {
            return;
        }
        let path = self.file();
        let result = std::fs::read_to_string(&path).and_then(|t| std::fs::write(&path, set_key(&t, key, &value.into())));
        if let Err(e) = result {
            tracing::warn!("could not save {key} to {}: {e}", path.display());
        }
    }
}

/// Replaces a top level key, or adds it at the start of the file.
fn set_key(text: &str, key: &str, value: &toml::Value) -> String {
    let new = format!("{key} = {value}");
    let mut found = false;
    let top = text.lines().take_while(|l| !l.trim_start().starts_with('[')).count();
    let mut lines: Vec<&str> = text.lines().collect();
    for l in &mut lines[..top] {
        if l.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            *l = &new;
            found = true;
        }
    }
    if !found {
        lines.insert(0, &new);
    }
    lines.join("\n") + "\n"
}

fn unknown_keys(text: &str) -> anyhow::Result<Vec<String>> {
    let known = toml::Table::try_from(Config::default())?;
    Ok(text.parse::<toml::Table>()?.into_iter().map(|(k, _)| k).filter(|k| !known.contains_key(k) && k != "plugins").collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_settings_are_named() {
        assert_eq!(super::unknown_keys("motd = \"hi\"\nmax_player = 3\nseed = \"\"\n[plugins.\"My Chat\"]\nlisten = []").unwrap(), ["max_player"]);
    }
    #[test]
    fn set_key_keeps_the_rest() {
        let old = "# mine\npvp = true # comment\nwhitelist = false\n[other]\npvp = 1\n";
        let new = super::set_key(old, "pvp", &false.into());
        assert_eq!(new, "# mine\npvp = false\nwhitelist = false\n[other]\npvp = 1\n");
        assert!(super::set_key(old, "motd", &"a \"b\"".into()).parse::<toml::Table>().is_ok_and(|t| t["motd"].as_str() == Some("a \"b\"")));
    }
}
