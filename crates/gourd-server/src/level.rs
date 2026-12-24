//! The world as a whole: which one is opened and how it is generated, `level.dat` and its companions.
use crate::Config;
use crate::server::Server;
use anyhow::{Context, Result, bail, ensure};
use gourd_data::{DATA_VERSION, VERSION};
use gourd_protocol::{Nbt, compound};
use gourd_world::{Anvil, BlockPos, Chunk, ChunkPos, Dim, Flat, Generator, NoStorage, Storage};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The error for worlds of older versions. Nothing is wrong with them, but only vanilla can convert them: see [`crate::upgrade`].
#[derive(Clone, Debug)]
pub struct Outdated {
    pub world: String,
    /// The version that saved it last.
    pub from: String,
    /// How many chunks and players are of an older version, if the rest of the world isn't.
    pub parts: usize,
}
impl std::error::Error for Outdated {}
impl std::fmt::Display for Outdated {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.parts {
            0 => write!(f, "{} was last saved by Minecraft {}, and Gourd needs {VERSION}.", self.world, self.from)?,
            n => write!(f, "{n} chunks or players of {} were last saved by an older version of Minecraft, and Gourd needs {VERSION}.", self.world)?,
        }
        write!(f, " To upgrade the world, run: gourd upgrade-world")
    }
}
/// The format of worlds since Minecraft 1.2, the only one that vanilla still reads.
const ANVIL: i64 = 19133;

/// What is known about the world before the server runs.
pub struct Level {
    pub seed: i64,
    pub game_time: u64,
    pub weather: crate::weather::Weather,
    pub day_time: u64,
    pub spawn: BlockPos,
    pub generator: Arc<dyn Generator>,
    pub storage: Arc<dyn Storage>,
    /// The `Data` part of `level.dat`, so that what we do not use survives.
    pub saved: Nbt,
}

/// Saved data in the form of vanilla: `data/minecraft/<name>.dat`. For weather, game rules, maps...
pub fn read_data(storage: &dyn Storage, name: &str) -> Result<Option<Nbt>> {
    Ok(storage.read_file(&data_path(name))?.and_then(|n| n.get("data").cloned()))
}
pub fn write_data(storage: &dyn Storage, name: &str, data: Nbt) -> Result<()> {
    storage.write_file(&data_path(name), compound! { "data" => data, "DataVersion" => DATA_VERSION })
}
/// The same for data that belongs to a dimension.
pub fn read_dim_data(storage: &dyn Storage, dim: Dim, name: &str) -> Result<Option<Nbt>> {
    Ok(storage.read_file(&dim_path(dim, name))?.and_then(|n| n.get("data").cloned()))
}
pub fn write_dim_data(storage: &dyn Storage, dim: Dim, name: &str, data: Nbt) -> Result<()> {
    storage.write_file(&dim_path(dim, name), compound! { "data" => data, "DataVersion" => DATA_VERSION })
}
fn dim_path(dim: Dim, name: &str) -> String {
    format!("dimensions/minecraft/{}/data/minecraft/{name}.dat", dim.name())
}
fn data_path(name: &str) -> String {
    format!("data/minecraft/{name}.dat")
}

/// The seed the owner asked for, or a random one. Only for new worlds: existing ones keep theirs.
fn new_seed(config: &Config) -> i64 {
    gourd_worldgen::parse_seed(&config.seed).unwrap_or_else(rand::random)
}
fn generator(world_type: &str, seed: i64) -> Result<Arc<dyn Generator>> {
    Ok(match world_type {
        "flat" => Arc::new(Flat),
        "normal" => Arc::new(gourd_worldgen::NormalGenerator::new(seed)),
        t => bail!("unknown world_type {t:?}, expected normal or flat"),
    })
}

/// A superflat world of vanilla: layers of its own, and the usual other dimensions.
struct Layers {
    states: Vec<gourd_data::State>,
    biome: u16,
    rest: gourd_worldgen::NormalGenerator,
}
impl Layers {
    fn new(settings: Option<&Nbt>, seed: i64) -> Layers {
        let layer = |l: &Nbt| {
            let block = l.str("block").and_then(gourd_data::block_by_name).map_or(0, |b| b.default);
            vec![block; l.i64("height").unwrap_or(1).clamp(0, Dim::Overworld.height() as i64) as usize]
        };
        let states = settings.and_then(|s| s.get("layers")).map_or(&[][..], Nbt::as_list).iter().flat_map(layer);
        let biome = settings.and_then(|s| gourd_data::id_of("worldgen/biome", s.str("biome")?));
        let states = states.take(Dim::Overworld.height() as usize).collect();
        Layers { states, biome: biome.unwrap_or(gourd_data::biome::PLAINS), rest: gourd_worldgen::NormalGenerator::new(seed) }
    }
}
impl Generator for Layers {
    fn generate(&self, dim: Dim, pos: ChunkPos) -> Chunk {
        if dim != Dim::Overworld {
            return self.rest.generate(dim, pos);
        }
        let mut c = Chunk::new(dim, pos);
        for (y, state) in (dim.min_y()..).zip(&self.states) {
            (0..256).for_each(|i| _ = c.set(i & 15, y, i >> 4, *state));
        }
        for y in (0..dim.height()).step_by(16) {
            (0..4096).for_each(|i| c.set_biome(i & 15, dim.min_y() + y + (i >> 8), i >> 4 & 15, self.biome));
        }
        c
    }
    fn spawn(&self) -> BlockPos {
        (0, Dim::Overworld.min_y() + self.states.len() as i32, 0)
    }
    fn locate(&self, dim: Dim, what: &str, from: BlockPos, radius: i32) -> Option<BlockPos> {
        if dim == Dim::Overworld { None } else { self.rest.locate(dim, what, from, radius) }
    }
    fn structures(&self, dim: Dim, pos: ChunkPos) -> Vec<gourd_world::StructureArea> {
        if dim == Dim::Overworld { vec![] } else { self.rest.structures(dim, pos) }
    }
}

/// Whether all chunks were found to have the format of this version. Vanilla drops the key.
const CHECKED: &str = "gourd_checked";
/// Marks flat worlds of our own: they are flat in every dimension.
const FLAT: &str = "gourd_flat";

/// Opens or creates the configured world. An existing world decides over `config.world_type` and the seed.
pub fn open(config: &mut Config) -> Result<Level> {
    if config.world_dir.is_empty() {
        return create(config, Arc::new(NoStorage));
    }
    let anvil = Anvil::open(&config.world_dir)?;
    let Some(file) = anvil.read_file("level.dat")? else {
        ensure!(!anvil.has_chunks(), "{} contains a world but no level.dat", config.world_dir);
        return create(config, Arc::new(anvil));
    };
    let mut saved = file.get("Data").context("level.dat has no Data")?.clone();
    let version = saved.i64("DataVersion").unwrap_or(0);
    let name = saved.get("Version").and_then(|v| v.str("Name")).map(str::to_owned);
    let world = config.world_dir.clone();
    ensure!(
        version <= DATA_VERSION as i64,
        "{world} was saved by a newer version of Minecraft{}. Gourd needs {VERSION}, and worlds can't be turned back into older ones. Choose \
         another world_dir",
        name.map_or(String::new(), |n| format!(" ({n})"))
    );
    if version < DATA_VERSION as i64 {
        let format = saved.i64("version").unwrap_or(0);
        ensure!(format == ANVIL, "{world} is from a time before Minecraft 1.2. Open it once in Minecraft 1.6.4, then try again");
        bail!(Outdated { world, from: name.unwrap_or("1.8 or older".into()), parts: 0 });
    }
    if saved.i64(CHECKED) != Some(DATA_VERSION as i64) {
        // vanilla converts a chunk only when somebody goes there, and a player only when they join
        tracing::info!("Checking all chunks of the world, once");
        let old = anvil.outdated()?.count() + old_players(&config.world_dir);
        if old > 0 {
            bail!(Outdated { world, from: name.unwrap_or(VERSION.into()), parts: old });
        }
        saved.set(CHECKED, DATA_VERSION);
    }
    let generation = read_data(&anvil, "world_gen_settings")?;
    let seed = generation.as_ref().and_then(|g| g.i64("seed")).context("the world has no seed")?;
    let overworld = generation.as_ref().and_then(|g| g.get("dimensions")?.get("minecraft:overworld")?.get("generator"));
    let kind = overworld.and_then(|g| g.str("type")).map(gourd_data::strip_ns);
    let world_type = if kind == Some("flat") { "flat" } else { "normal" };
    let settings = overworld.and_then(|g| g.get("settings"));
    let biomes = overworld.and_then(|g| g.get("biome_source")?.str("preset"));
    if kind != Some("flat") && [settings.and_then(Nbt::as_str), biomes].map(|s| s.map(gourd_data::strip_ns)) != [Some("overworld"); 2] {
        tracing::warn!("this world is generated in a special way that Gourd doesn't know: new terrain will not fit to the old one");
    }
    if config.world_type != world_type {
        tracing::warn!("the existing world is of type {world_type}, ignoring world_type = {:?}", config.world_type);
        config.world_type = world_type.into();
    }
    // Gourds that didn't mark theirs yet never wrote a brand either
    if world_type == "flat" && saved.get("ServerBrands").is_none() {
        saved.set(FLAT, true);
    }
    let generator =
        if world_type == "flat" && saved.i64(FLAT).is_none() { Arc::new(Layers::new(settings, seed)) } else { generator(world_type, seed)? };
    let spawn = saved.get("spawn").and_then(|s| match s.get("pos")? {
        Nbt::IntArray(p) => Some((*p.first()?, *p.get(1)?, *p.get(2)?)),
        _ => None,
    });
    let clocks = read_data(&anvil, "world_clocks")?;
    let game_time = saved.i64("Time").unwrap_or(0).max(0) as u64;
    Ok(Level {
        seed,
        weather: read_data(&anvil, "weather")?.map_or_else(Default::default, |n| crate::weather::Weather::from_nbt(&n)),
        game_time,
        day_time: clocks.and_then(|c| c.get("minecraft:overworld")?.i64("total_ticks")).map_or(game_time, |t| t.max(0) as u64),
        spawn: spawn.unwrap_or_else(|| generator.spawn()),
        generator,
        storage: Arc::new(anvil),
        saved,
    })
}

/// Counts the players that were saved by versions with another format.
fn old_players(world: &str) -> usize {
    let files = std::fs::read_dir(Path::new(world).join("players/data")).into_iter().flatten().flatten().map(|f| f.path());
    let files = files.filter(|p| p.extension().is_some_and(|e| e == "dat"));
    let version = |p: PathBuf| {
        let mut bytes = vec![];
        flate2::read::GzDecoder::new(std::fs::File::open(p).ok()?).read_to_end(&mut bytes).ok()?;
        Some(Nbt::read_file(&bytes).ok()?.i64("DataVersion").unwrap_or(0))
    };
    files.filter_map(version).filter(|v| *v < gourd_world::anvil::LAST_CHANGE).count()
}

fn create(config: &Config, storage: Arc<dyn Storage>) -> Result<Level> {
    let seed = new_seed(config);
    let generator = generator(&config.world_type, seed)?;
    let noise = |settings: &str, biomes: Nbt| compound! { "type" => "minecraft:noise", "biome_source" => biomes, "settings" => settings };
    let multi = |preset: &str| compound! { "type" => "minecraft:multi_noise", "preset" => preset };
    let layer = |block: &str, height: i32| compound! { "block" => block, "height" => height };
    let overworld = if config.world_type == "flat" {
        let layers = vec![layer("minecraft:bedrock", 1), layer("minecraft:dirt", 2), layer("minecraft:grass_block", 1)];
        let settings = compound! { "biome" => "minecraft:plains", "features" => false, "lakes" => false, "layers" => layers };
        compound! { "type" => "minecraft:flat", "settings" => settings }
    } else {
        noise("minecraft:overworld", multi("minecraft:overworld"))
    };
    let dimension = |kind: &str, generator: Nbt| compound! { "type" => kind, "generator" => generator };
    let settings = compound! {
        "seed" => seed,
        "generate_structures" => true,
        "bonus_chest" => false,
        "dimensions" => compound! {
            "minecraft:overworld" => dimension("minecraft:overworld", overworld),
            "minecraft:the_nether" => dimension("minecraft:the_nether", noise("minecraft:nether", multi("minecraft:nether"))),
            "minecraft:the_end" => dimension("minecraft:the_end", noise("minecraft:end", compound! { "type" => "minecraft:the_end" })),
        },
    };
    write_data(&*storage, "world_gen_settings", settings)?;
    Ok(Level {
        seed,
        weather: Default::default(),
        game_time: 0,
        day_time: 1000,
        spawn: generator.spawn(),
        generator,
        storage,
        saved: if config.world_type == "flat" {
            compound! { CHECKED => DATA_VERSION, FLAT => true }
        } else {
            compound! { CHECKED => DATA_VERSION }
        },
    })
}

impl Server {
    /// Reads what commands and plugins keep with the world: scoreboard, boss bars, borders.
    pub(crate) fn load_state(&mut self) {
        let storage = self.storage.clone();
        let read = |r: Result<Option<Nbt>>| r.inspect_err(|e| tracing::error!("could not read saved data: {e:#}")).ok().flatten();
        self.scoreboard = crate::scoreboard::Scoreboard::load(read(read_data(&*storage, "scoreboard")));
        self.bossbars = crate::bossbar::BossBars::load(read(read_data(&*storage, "custom_boss_events")));
        self.raids = crate::mobs::raid::Raids::load(&*storage);
        self.sequences = crate::sequences::Sequences::load(read(read_data(&*storage, "random_sequences")));
        if let Some(own) = read(read_data(&*storage, "world_clocks")).as_ref().and_then(|c| c.get("minecraft:overworld")) {
            let c = &mut self.clock;
            c.paused = own.i64("paused") == Some(1);
            c.rate = own.f64("rate").unwrap_or(1.0) as f32;
            c.part = own.f64("partial_tick").unwrap_or(0.0) as f32;
        }
        if let Some(spawn) = self.level.get("spawn") {
            self.spawn_look = (spawn.f64("yaw").unwrap_or(0.0) as f32, spawn.f64("pitch").unwrap_or(0.0) as f32);
        }
        self.functions.load_events(read(read_data(&*storage, "scheduled_events")));
        for w in &mut self.worlds {
            w.forced = crate::chunks::read_forced(read(read_dim_data(&*storage, w.dim, "chunk_tickets")));
            w.border = crate::border::Border::load(read(read_dim_data(&*storage, w.dim, "world_border")));
        }
    }
    fn save_state(&self) -> Result<()> {
        let storage = &*self.storage;
        self.rules.save(storage)?;
        write_data(storage, "scoreboard", self.scoreboard.save())?;
        write_data(storage, "custom_boss_events", self.bossbars.save())?;
        write_data(storage, "scheduled_events", self.functions.save_events())?;
        self.raids.save(storage, self.tick)?;
        write_data(storage, "random_sequences", self.sequences.save())?;
        self.storages.save()?;
        for w in &self.worlds {
            write_dim_data(storage, w.dim, "world_border", w.border.save())?;
            write_dim_data(storage, w.dim, "chunk_tickets", crate::chunks::write_forced(&w.forced))?;
        }
        Ok(())
    }
    /// Reads how the fight against the dragon stands.
    pub(crate) fn load_fight(&mut self) {
        let saved = read_dim_data(&*self.storage, Dim::End, "ender_dragon_fight");
        let saved = saved.inspect_err(|e| tracing::error!("could not read the dragon fight: {e:#}")).ok().flatten();
        self.bosses.fight = crate::bosses::Fight::load(saved, self.seed);
    }
    pub fn save_level(&mut self) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let (x, y, z) = self.spawn;
        let difficulty = ["peaceful", "easy", "normal", "hard"][self.difficulty().clamp(0, 3) as usize];
        let game_mode = self.default_gamemode() as i32;
        let new = self.level.get("version").is_none();
        let l = &mut self.level;
        if new {
            let name = std::path::Path::new(&self.config.world_dir).file_name().map_or("world".into(), |n| n.to_string_lossy().into_owned());
            l.set("LevelName", name);
            l.set("version", ANVIL as i32);
            l.set("initialized", true);
            l.set("allowCommands", false);
            l.set("WasModded", true);
        }
        l.set("DataVersion", DATA_VERSION);
        l.set("Version", compound! { "Id" => DATA_VERSION, "Name" => VERSION, "Series" => "main", "Snapshot" => false });
        l.set("Time", self.game_time as i64);
        l.set("LastPlayed", now);
        l.set("GameType", game_mode);
        let mut spawn = l.get("spawn").cloned().unwrap_or(compound! { "dimension" => "minecraft:overworld", "yaw" => 0f32, "pitch" => 0f32 });
        spawn.set("pos", vec![x, y, z]);
        spawn.set("yaw", self.spawn_look.0);
        spawn.set("pitch", self.spawn_look.1);
        l.set("spawn", spawn);
        let mut d = l.get("difficulty_settings").cloned().unwrap_or(compound! { "hardcore" => false, "locked" => false });
        d.set("difficulty", difficulty);
        l.set("difficulty_settings", d);

        let file = compound! { "Data" => l.clone() };
        let clocks = || -> Result<()> {
            let mut c = read_data(&*self.storage, "world_clocks")?.unwrap_or(Nbt::Compound(vec![]));
            let mut own = c.get("minecraft:overworld").cloned().unwrap_or(Nbt::Compound(vec![]));
            own.set("total_ticks", self.day_time as i64);
            own.set("paused", self.clock.paused);
            own.set("rate", self.clock.rate);
            own.set("partial_tick", self.clock.part);
            c.set("minecraft:overworld", own);
            write_data(&*self.storage, "world_clocks", c)?;
            write_data(&*self.storage, "weather", self.weather.to_nbt())?;
            write_dim_data(&*self.storage, Dim::End, "ender_dragon_fight", self.bosses.fight.save())
        };
        if let Err(e) = self.storage.write_file("level.dat", file).and_then(|_| clocks()).and_then(|_| self.save_state()) {
            tracing::error!("could not save level.dat: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    /// A new world whose `level.dat` was changed by `f` afterwards.
    fn changed(name: &str, world_type: &str, f: impl Fn(&mut Nbt)) -> (Dir, Config) {
        let dir = Dir(std::env::temp_dir().join(format!("gourd-level-{}-{name}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let world_dir = dir.0.to_string_lossy().into_owned();
        let mut c = Config { world_dir, world_type: world_type.into(), seed: "5".into(), ..Config::default() };
        let l = open(&mut c).unwrap();
        let mut data = l.saved.clone();
        data.set("DataVersion", DATA_VERSION);
        f(&mut data);
        l.storage.write_file("level.dat", compound! { "Data" => data }).unwrap();
        l.storage.save(Dim::Overworld, &l.generator.generate(Dim::Overworld, (0, 0))).unwrap();
        l.storage.flush().unwrap();
        (dir, c)
    }

    #[test]
    fn worlds_of_other_versions_stay_as_they_are() {
        for (name, version, say) in [("older", DATA_VERSION - 100, "gourd upgrade-world"), ("newer", DATA_VERSION + 1, "Choose another")] {
            let (dir, mut c) = changed(name, "normal", |d| {
                d.set("DataVersion", version);
                d.set("version", ANVIL as i32);
            });
            let before = std::fs::read(dir.0.join("level.dat")).unwrap();
            let error = format!("{:#}", open(&mut c).err().unwrap());
            assert!(error.contains(say), "{error}");
            assert_eq!(std::fs::read(dir.0.join("level.dat")).unwrap(), before);
        }
    }

    #[test]
    fn game_rules_of_vanilla() {
        let (dir, mut c) = changed("rules", "flat", |_| {});
        // the way Gourd kept them before
        std::fs::write(dir.0.join("gamerules.json"), r#"{ "mob_griefing": false }"#).unwrap();
        let storage = open(&mut c).unwrap().storage;
        assert!(!crate::rules::Rules::load(&c, &*storage).mob_griefing);
        let saved = compound! { "minecraft:keep_inventory" => true, "minecraft:random_tick_speed" => 0, "minecraft:max_minecart_speed" => 9 };
        write_data(&*storage, "game_rules", saved).unwrap();
        let mut rules = crate::rules::Rules::load(&c, &*storage);
        assert_eq!((rules.keep_inventory, rules.random_tick_speed, rules.mob_griefing), (true, 0, true));
        rules.fall_damage = false;
        rules.save(&*storage).unwrap();
        let n = read_data(&*storage, "game_rules").unwrap().unwrap();
        let value = |k: &str| n.i64(&format!("minecraft:{k}"));
        let all = ["keep_inventory", "random_tick_speed", "max_minecart_speed", "fall_damage", "mob_drops"].map(value);
        assert_eq!(all, [Some(1), Some(0), Some(9), Some(0), Some(1)]);
    }

    #[test]
    fn flat_worlds_of_vanilla() {
        let own = |c: &mut Config| open(c).unwrap().generator.generate(Dim::Nether, (0, 0)).get(0, 31, 0);
        let (_dir, mut c) = changed("own", "flat", |d| d.remove(FLAT));
        assert_eq!(own(&mut c), 0);
        let (_dir, mut c) = changed("flat", "flat", |d| {
            d.remove(FLAT);
            d.set("ServerBrands", vec![Nbt::from("vanilla")]);
        });
        let layers = vec![compound! { "block" => "minecraft:stone", "height" => 3 }, compound! { "block" => "minecraft:sand", "height" => 1 }];
        let l = open(&mut c).unwrap();
        let mut g = read_data(&*l.storage, "world_gen_settings").unwrap().unwrap();
        let mut dims = g.get("dimensions").unwrap().clone();
        let settings = compound! { "layers" => layers, "biome" => "minecraft:desert" };
        let flat = compound! { "type" => "minecraft:flat", "settings" => settings };
        dims.set("minecraft:overworld", compound! { "type" => "minecraft:overworld", "generator" => flat });
        g.set("dimensions", dims);
        write_data(&*l.storage, "world_gen_settings", g).unwrap();
        l.storage.flush().unwrap();
        drop(l);
        let g = open(&mut c).unwrap().generator;
        let chunk = g.generate(Dim::Overworld, (3, -2));
        let column: Vec<_> = (-64..-59).map(|y| gourd_data::state_string(chunk.get(48, y, -32))).collect();
        assert_eq!(column, ["minecraft:stone", "minecraft:stone", "minecraft:stone", "minecraft:sand", "minecraft:air"]);
        assert_eq!(chunk.biome(48, 100, -32), gourd_data::id_of("worldgen/biome", "desert").unwrap());
        // the other dimensions are as always
        let nether = g.generate(Dim::Nether, (0, 0));
        assert_eq!(gourd_data::info(nether.get(0, 0, 0)).block, gourd_data::block::BEDROCK);
        assert_eq!(gourd_data::info(nether.get(0, 127, 0)).block, gourd_data::block::BEDROCK);
    }
}
