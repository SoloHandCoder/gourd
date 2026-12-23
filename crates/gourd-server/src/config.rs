use serde::{Deserialize, Serialize};
use std::path::Path;

/// `gourd.toml`. Missing keys take their defaults; the file is created on first start.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
    pub whitelist: bool,
    /// Packets of at least this many bytes are compressed; -1 turns compression off.
    pub compression_threshold: i32,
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
            whitelist: false,
            compression_threshold: 256,
        }
    }
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        if !path.exists() {
            let c = Self::default();
            std::fs::write(path, toml::to_string_pretty(&c)?)?;
            return Ok(c);
        }
        let mut c: Self = toml::from_str(&std::fs::read_to_string(path)?)?;
        c.view_distance = c.view_distance.clamp(2, 32);
        c.simulation_distance = c.simulation_distance.clamp(2, c.view_distance);
        Ok(c)
    }
}
