//! Game rules, with the names of this Minecraft version.
use crate::config::Config;
use serde::{Deserialize, Serialize};

macro_rules! rules {
    ($($(#[$doc:meta])* $name:ident: $ty:tt = $default:literal,)*) => {
        #[derive(Clone, Debug, Serialize, Deserialize)]
        #[serde(default)]
        pub struct Rules {
            $($(#[$doc])* pub $name: $ty,)*
        }
        impl Default for Rules {
            fn default() -> Self {
                Self { $($name: $default,)* }
            }
        }
        impl Rules {
            /// Name of every rule and whether it is a number.
            pub const ALL: &[(&str, bool)] = &[$((stringify!($name), rules!(@int $ty)),)*];
            pub fn get(&self, name: &str) -> Option<String> {
                match name {
                    $(stringify!($name) => Some(self.$name.to_string()),)*
                    _ => None,
                }
            }
            /// False for unknown rules and values of the wrong type.
            pub fn set(&mut self, name: &str, value: &str) -> bool {
                match name {
                    $(stringify!($name) => value.parse().map(|v| self.$name = v).is_ok(),)*
                    _ => false,
                }
            }
        }
    };
    (@int bool) => { false };
    (@int i32) => { true };
}
rules! {
    /// The day goes on.
    advance_time: bool = true,
    advance_weather: bool = true,
    allow_entering_nether_using_portals: bool = true,
    /// Broken blocks drop items.
    block_drops: bool = true,
    /// Tell operators what command blocks did.
    command_block_output: bool = true,
    command_blocks_work: bool = true,
    drowning_damage: bool = true,
    /// Boats, minecarts, paintings... drop items.
    entity_drops: bool = true,
    fall_damage: bool = true,
    fire_damage: bool = true,
    /// Distance in blocks from a player in which fire spreads, 0 to stop it, -1 for everywhere.
    fire_spread_radius_around_player: i32 = 128,
    freeze_damage: bool = true,
    immediate_respawn: bool = false,
    keep_inventory: bool = false,
    lava_source_conversion: bool = false,
    /// Show players where the others are.
    locator_bar: bool = true,
    /// Tell other operators about commands.
    log_admin_commands: bool = true,
    /// Most blocks a single command may change.
    max_block_modifications: i32 = 32768,
    /// Most places `/execute` may split up into.
    max_command_forks: i32 = 65536,
    /// Most commands a function or a chain of command blocks may run.
    max_command_sequence_length: i32 = 65536,
    max_entity_cramming: i32 = 24,
    mob_drops: bool = true,
    mob_griefing: bool = true,
    natural_health_regeneration: bool = true,
    /// Ticks in a nether portal before players travel, in creative mode and otherwise.
    players_nether_portal_creative_delay: i32 = 0,
    players_nether_portal_default_delay: i32 = 80,
    /// Share of players that must sleep to skip the night.
    players_sleeping_percentage: i32 = 100,
    projectiles_can_break_blocks: bool = true,
    pvp: bool = true,
    /// Random ticks per chunk section and tick.
    random_tick_speed: i32 = 3,
    respawn_radius: i32 = 10,
    /// Tell players what their commands did.
    send_command_feedback: bool = true,
    /// Announce advancements in chat.
    show_advancement_messages: bool = true,
    show_death_messages: bool = true,
    spawn_mobs: bool = true,
    spawn_monsters: bool = true,
    spawn_phantoms: bool = true,
    spawn_wardens: bool = true,
    spawner_blocks_work: bool = true,
    spread_vines: bool = true,
    tnt_explodes: bool = true,
    water_source_conversion: bool = true,
}

impl Rules {
    fn path(config: &Config) -> Option<std::path::PathBuf> {
        config.persistent().then(|| std::path::Path::new(&config.world_dir).join("gamerules.json"))
    }
    pub fn load(config: &Config) -> Self {
        // worlds that are never saved are for tests, which want to know where players start
        let Some(path) = Self::path(config) else { return Self { respawn_radius: 0, ..Self::default() } };
        let Ok(text) = std::fs::read_to_string(path) else { return Self::default() };
        serde_json::from_str(&text).unwrap_or_else(|e| {
            tracing::error!("gamerules.json is not valid: {e}");
            Self::default()
        })
    }
    pub fn save(&self, config: &Config) {
        let Some(path) = Self::path(config) else { return };
        let write = |p: &std::path::Path| -> std::io::Result<()> {
            std::fs::create_dir_all(&config.world_dir)?;
            crate::config::replace(p, &serde_json::to_string_pretty(self)?)
        };
        if let Err(e) = write(&path) {
            tracing::error!("could not save {}: {e}", path.display());
        }
    }
}
