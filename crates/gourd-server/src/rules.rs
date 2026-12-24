//! Game rules, with the names of this Minecraft version.
use crate::config::Config;
use crate::level::{read_data, write_data};
use gourd_protocol::Nbt;
use gourd_world::Storage;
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
    /// Explosions of beds, crystals... destroy some of the drops.
    block_explosion_drop_decay: bool = true,
    /// Tell operators what command blocks did.
    command_block_output: bool = true,
    command_blocks_work: bool = true,
    drowning_damage: bool = true,
    /// Check how fast players glide.
    elytra_movement_check: bool = true,
    ender_pearls_vanish_on_death: bool = true,
    /// Boats, minecarts, paintings... drop items.
    entity_drops: bool = true,
    fall_damage: bool = true,
    fire_damage: bool = true,
    /// Distance in blocks from a player in which fire spreads, 0 to stop it, -1 for everywhere.
    fire_spread_radius_around_player: i32 = 128,
    /// Angry animals calm down when who they are angry at dies.
    forgive_dead_players: bool = true,
    freeze_damage: bool = true,
    /// Some sounds are heard everywhere.
    global_sound_events: bool = true,
    immediate_respawn: bool = false,
    keep_inventory: bool = false,
    lava_source_conversion: bool = false,
    /// Players can only craft what they know.
    limited_crafting: bool = false,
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
    /// Layers of snow that fall, 0 to 8.
    max_snow_accumulation_height: i32 = 1,
    mob_drops: bool = true,
    mob_explosion_drop_decay: bool = true,
    mob_griefing: bool = true,
    natural_health_regeneration: bool = true,
    /// Check how fast players move.
    player_movement_check: bool = true,
    /// Ticks in a nether portal before players travel, in creative mode and otherwise.
    players_nether_portal_creative_delay: i32 = 0,
    players_nether_portal_default_delay: i32 = 80,
    /// Share of players that must sleep to skip the night.
    players_sleeping_percentage: i32 = 100,
    projectiles_can_break_blocks: bool = true,
    pvp: bool = true,
    raids: bool = true,
    /// Random ticks per chunk section and tick.
    random_tick_speed: i32 = 3,
    /// The debug screen of clients shows no coordinates.
    reduced_debug_info: bool = false,
    respawn_radius: i32 = 10,
    /// Tell players what their commands did.
    send_command_feedback: bool = true,
    /// Announce advancements in chat.
    show_advancement_messages: bool = true,
    show_death_messages: bool = true,
    spawn_mobs: bool = true,
    spawn_monsters: bool = true,
    spawn_patrols: bool = true,
    spawn_phantoms: bool = true,
    spawn_wandering_traders: bool = true,
    spawn_wardens: bool = true,
    spawner_blocks_work: bool = true,
    spectators_generate_chunks: bool = true,
    spread_vines: bool = true,
    tnt_explodes: bool = true,
    tnt_explosion_drop_decay: bool = false,
    /// Angry animals are angry at every player.
    universal_anger: bool = false,
    water_source_conversion: bool = true,
}

const FILE: &str = "game_rules";

impl Rules {
    /// The rules of a world. Some kept by earlier versions of Gourd are in a file of their own.
    pub fn load(config: &Config, storage: &dyn Storage) -> Self {
        let mut rules = match read_data(storage, FILE) {
            Ok(Some(saved)) => Self::from_nbt(&saved),
            Ok(None) if config.persistent() => match storage.read_text("gamerules.json") {
                Ok(text) => text.and_then(|t| serde_json::from_str(&t).inspect_err(|e| tracing::error!("gamerules.json is not valid: {e}")).ok()),
                Err(e) => {
                    tracing::error!("could not read gamerules.json: {e:#}");
                    None
                }
            }
            .unwrap_or_default(),
            // worlds that are never saved are for tests, which want to know where players start
            Ok(None) => Self { respawn_radius: 0, ..Self::default() },
            Err(e) => {
                tracing::error!("could not read the game rules, all of them are back to normal: {e:#}");
                Self::default()
            }
        };
        if rules.pvp != config.pvp {
            tracing::warn!("the world says pvp = {}, but the configuration decides: pvp = {}", rules.pvp, config.pvp);
            rules.pvp = config.pvp;
        }
        rules
    }
    fn from_nbt(n: &Nbt) -> Self {
        let mut rules = Self::default();
        for (name, number) in Self::ALL {
            if let Some(v) = n.i64(&format!("minecraft:{name}")) {
                rules.set(name, &if *number { v.to_string() } else { (v != 0).to_string() });
            }
        }
        rules
    }
    /// Rules we don't know stay as they are.
    pub fn save(&self, storage: &dyn Storage) -> anyhow::Result<()> {
        let mut n = read_data(storage, FILE)?.unwrap_or(Nbt::Compound(vec![]));
        for (name, number) in Self::ALL {
            let value = self.get(name).unwrap_or_default();
            let value = if *number { Nbt::Int(value.parse()?) } else { (value == "true").into() };
            n.set(&format!("minecraft:{name}"), value);
        }
        write_data(storage, FILE, n)
    }
}
