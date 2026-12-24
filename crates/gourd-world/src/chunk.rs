use crate::{BlockPos, ChunkPos, Dim};
use gourd_data::fast::HashMap;
use gourd_data::{State, block_in_tag, flag, info};
use gourd_protocol::{ItemStack, Nbt, Packet, compound};
use std::sync::OnceLock;

/// 4096 values, indexed `y << 8 | z << 4 | x`. Sections with few different values, which is nearly all of them, take a
/// quarter or half of the space. Writing keeps the form or grows it, [`Cells::compact`] finds the smallest one.
#[derive(Clone, Debug)]
pub enum Cells {
    Uniform(u16),
    Few(Box<Few>),
    Many(Box<Many>),
    Dense(Box<[u16; 4096]>),
}
/// Up to 16 different values: two indices into `palette` per byte, low half first.
#[derive(Clone, Debug)]
pub struct Few {
    palette: [u16; 16],
    len: u8,
    data: [u8; 2048],
}
/// Up to 256 different values.
#[derive(Clone, Debug)]
pub struct Many {
    palette: [u16; 256],
    len: u16,
    data: [u8; 4096],
}

impl PartialEq for Cells {
    fn eq(&self, other: &Self) -> bool {
        (0..4096).all(|i| self.get(i) == other.get(i))
    }
}

impl Cells {
    #[inline]
    pub fn get(&self, i: usize) -> u16 {
        match self {
            Cells::Uniform(v) => *v,
            Cells::Few(f) => f.palette[(f.data[i >> 1] >> ((i & 1) * 4) & 15) as usize],
            Cells::Many(m) => m.palette[m.data[i] as usize],
            Cells::Dense(d) => d[i],
        }
    }
    pub fn set(&mut self, i: usize, v: u16) {
        match self {
            Cells::Uniform(u) if *u == v => {}
            Cells::Uniform(u) => {
                let mut f = Few { palette: [*u; 16], len: 2, data: [0; 2048] };
                f.palette[1] = v;
                f.set(i, 1);
                *self = Cells::Few(Box::new(f));
            }
            Cells::Few(f) => match slot(&mut f.palette, f.len as usize, v) {
                Some(n) => {
                    f.len = f.len.max(n as u8 + 1);
                    f.set(i, n as u8);
                }
                None => {
                    let mut m = Many { palette: [0; 256], len: 17, data: std::array::from_fn(|i| f.data[i >> 1] >> ((i & 1) * 4) & 15) };
                    m.palette[..16].copy_from_slice(&f.palette);
                    m.palette[16] = v;
                    m.data[i] = 16;
                    *self = Cells::Many(Box::new(m));
                }
            },
            Cells::Many(m) => match slot(&mut m.palette, m.len as usize, v) {
                Some(n) => {
                    m.len = m.len.max(n as u16 + 1);
                    m.data[i] = n as u8;
                }
                None => {
                    let mut d = self.dense();
                    d[i] = v;
                    *self = Cells::Dense(d);
                }
            },
            Cells::Dense(d) => d[i] = v,
        }
    }
    fn dense(&self) -> Box<[u16; 4096]> {
        let mut d = Box::new([0; 4096]);
        d.iter_mut().enumerate().for_each(|(i, v)| *v = self.get(i));
        d
    }
    pub fn iter(&self) -> impl Iterator<Item = u16> + '_ {
        (0..4096).map(|i| self.get(i))
    }
    /// False if no value matches. True doesn't mean that one does: it may have been replaced.
    pub fn may_have(&self, f: impl Fn(u16) -> bool) -> bool {
        match self {
            Cells::Uniform(v) => f(*v),
            Cells::Few(c) => c.palette[..c.len as usize].iter().any(|v| f(*v)),
            Cells::Many(c) => c.palette[..c.len as usize].iter().any(|v| f(*v)),
            Cells::Dense(d) => d.iter().any(|v| f(*v)),
        }
    }
    /// How many cells of each column match.
    pub fn columns(&self, f: impl Fn(u16) -> bool) -> [u8; 256] {
        let mut out = [0; 256];
        let mut add = |i: usize, hit: bool| out[i & 255] += hit as u8;
        match self {
            Cells::Uniform(v) => return [f(*v) as u8 * 16; 256],
            Cells::Few(c) => {
                let hits = c.palette.map(f);
                for (i, two) in c.data.iter().enumerate() {
                    add(i * 2, hits[*two as usize & 15]);
                    add(i * 2 + 1, hits[*two as usize >> 4]);
                }
            }
            Cells::Many(c) => {
                let hits = c.palette.map(f);
                c.data.iter().enumerate().for_each(|(i, v)| add(i, hits[*v as usize]));
            }
            Cells::Dense(d) => d.iter().enumerate().for_each(|(i, v)| add(i, f(*v))),
        }
        out
    }
    /// The different values in order of appearance, and for every cell which of them it is.
    pub(crate) fn indexed(&self, ids: &mut [u16; 4096]) -> Vec<u16> {
        thread_local!(static SLOTS: std::cell::RefCell<Vec<u16>> = std::cell::RefCell::new(vec![u16::MAX; 1 << 16]));
        SLOTS.with_borrow_mut(|slots| {
            let mut palette: Vec<u16> = vec![];
            for (i, id) in ids.iter_mut().enumerate() {
                let v = self.get(i);
                let slot = &mut slots[v as usize];
                if *slot == u16::MAX {
                    *slot = palette.len() as u16;
                    palette.push(v);
                }
                *id = *slot;
            }
            palette.iter().for_each(|v| slots[*v as usize] = u16::MAX);
            palette
        })
    }
    /// Changes to the smallest form.
    pub fn compact(&mut self) {
        if let Cells::Uniform(_) = self {
            return;
        }
        let mut ids = [0; 4096];
        let palette = self.indexed(&mut ids);
        *self = match palette.len() {
            1 => Cells::Uniform(palette[0]),
            n @ 2..=16 => {
                let mut f = Few { palette: [0; 16], len: n as u8, data: std::array::from_fn(|i| (ids[i * 2] | ids[i * 2 + 1] << 4) as u8) };
                f.palette[..n].copy_from_slice(&palette);
                Cells::Few(Box::new(f))
            }
            n @ 17..=256 => {
                let mut m = Many { palette: [0; 256], len: n as u16, data: ids.map(|i| i as u8) };
                m.palette[..n].copy_from_slice(&palette);
                Cells::Many(Box::new(m))
            }
            _ => return,
        };
    }
}
impl Few {
    fn set(&mut self, i: usize, n: u8) {
        let shift = (i & 1) * 4;
        self.data[i >> 1] = self.data[i >> 1] & !(15 << shift) | n << shift;
    }
}
/// Finds or makes room for a value among the first `len` of a palette.
fn slot(palette: &mut [u16], len: usize, v: u16) -> Option<usize> {
    let found = palette[..len].iter().position(|p| *p == v);
    found.or_else(|| {
        *palette.get_mut(len)? = v;
        Some(len)
    })
}

/// A 16x16x16 piece of a chunk.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub states: Cells,
    /// Biome id of every block, same index order as `states`.
    pub biomes: Cells,
}

/// Nibble light data of one section: 2048 bytes, low nibble first, same index order as blocks.
#[derive(Clone, Debug, PartialEq)]
pub enum Light {
    Uniform(u8),
    Data(Box<[u8; 2048]>),
}

impl Light {
    #[inline]
    pub fn get(&self, i: usize) -> u8 {
        match self {
            Light::Uniform(v) => *v,
            Light::Data(d) => d[i >> 1] >> ((i & 1) * 4) & 15,
        }
    }
    pub fn set(&mut self, i: usize, v: u8) {
        if self.get(i) == v {
            return;
        }
        if let Light::Uniform(u) = *self {
            *self = Light::Data(Box::new([u | u << 4; 2048]));
        }
        if let Light::Data(d) = self {
            let s = (i & 1) * 4;
            d[i >> 1] = d[i >> 1] & !(15 << s) | v << s;
        }
    }
}

impl Light {
    /// Back to the uniform form where possible.
    pub fn compact(&mut self) {
        if let Light::Data(d) = self
            && d.iter().all(|b| *b == d[0])
            && d[0] & 15 == d[0] >> 4
        {
            *self = Light::Uniform(d[0] & 15);
        }
    }
}

/// Extra data of a block (chest contents, sign text...).
#[derive(Clone, Debug, PartialEq)]
pub struct BlockEntity {
    /// `gourd_data::block_entity` id.
    pub kind: u16,
    /// Item slots, empty for blocks that hold none.
    pub items: Vec<ItemStack>,
    /// Everything else, using vanilla key names.
    pub nbt: Nbt,
}

impl BlockEntity {
    const OWN_KEYS: [&str; 5] = ["id", "x", "y", "z", "keepPacked"];

    pub fn new(kind: u16, slots: usize) -> Self {
        Self { kind, items: vec![ItemStack::EMPTY; slots], nbt: Nbt::Compound(vec![]) }
    }
    /// Reads vanilla's form, where items are part of the NBT. `None` for unknown kinds.
    pub fn from_nbt(mut nbt: Nbt) -> Option<(BlockPos, Self)> {
        let pos = [nbt.i64("x")?, nbt.i64("y")?, nbt.i64("z")?].map(|c| c as i32);
        let kind = gourd_data::id_of("block_entity_type", nbt.str("id")?)?;
        let (slots, key) = item_storage(kind);
        let stored = nbt.get(key).cloned();
        if let Nbt::Compound(c) = &mut nbt {
            c.retain(|(k, _)| k != key && !Self::OWN_KEYS.contains(&&k[..]));
        }
        let mut items = vec![ItemStack::EMPTY; slots];
        match &stored {
            Some(Nbt::List(l)) => {
                for i in l {
                    let slot = i.i64("Slot").unwrap_or(0) as u8 as usize;
                    items.resize(items.len().max(slot + 1), ItemStack::EMPTY);
                    items[slot] = ItemStack::from_nbt(i);
                }
            }
            Some(i) if slots == 1 => items[0] = ItemStack::from_nbt(i),
            _ => {}
        }
        Some(((pos[0], pos[1], pos[2]), Self { kind, items, nbt }))
    }
    /// The part clients may see, as in vanilla: what they need to draw it. `None` for chests and the like, which have no such part.
    pub fn client_nbt(&self) -> Option<Nbt> {
        use gourd_data::block_entity::*;
        let only = |keys: &[&str]| {
            let all = self.to_nbt((0, 0, 0));
            Nbt::Compound(keys.iter().filter_map(|k| Some((k.to_string(), all.get(k)?.clone()))).collect())
        };
        Some(match self.kind {
            BANNER | SKULL | SIGN | HANGING_SIGN | BEACON | CONDUIT | CREAKING_HEART | JIGSAW | STRUCTURE_BLOCK | TEST_BLOCK
            | TEST_INSTANCE_BLOCK | END_GATEWAY | PISTON => self.nbt.clone(),
            MOB_SPAWNER => {
                let mut n = self.nbt.clone();
                n.remove("SpawnPotentials");
                n
            }
            CAMPFIRE => only(&["Items"]),
            SHELF => only(&["Items", "align_items_to_bottom"]),
            DECORATED_POT => only(&["sherds", "item"]),
            BRUSHABLE_BLOCK => only(&["hit_direction", "item"]),
            TRIAL_SPAWNER => only(&["spawn_data", "next_mob_spawns_at"]),
            VAULT => only(&["shared_data"]),
            _ => return None,
        })
    }
    /// The inverse of [`BlockEntity::from_nbt`].
    pub fn to_nbt(&self, (x, y, z): BlockPos) -> Nbt {
        let id = format!("minecraft:{}", gourd_data::name_of("block_entity_type", self.kind));
        let mut n = compound! { "id" => id, "x" => x, "y" => y, "z" => z, "keepPacked" => false };
        if let (Nbt::Compound(n), Nbt::Compound(own)) = (&mut n, &self.nbt) {
            n.extend(own.iter().filter(|(k, _)| !BlockEntity::OWN_KEYS.contains(&&k[..])).cloned());
        }
        let filled = || self.items.iter().enumerate().filter(|(_, i)| !i.is_empty());
        match item_storage(self.kind) {
            (_, "Items") if !self.items.is_empty() => {
                let list = filled().map(|(slot, i)| {
                    let mut i = i.to_nbt();
                    i.set("Slot", slot as i8);
                    i
                });
                n.set("Items", list.collect::<Vec<_>>());
            }
            (_, key) => filled().take(1).for_each(|(_, i)| n.set(key, i.to_nbt())),
        }
        n
    }
}

/// How vanilla stores the items of a block entity: number of slots and NBT key.
fn item_storage(kind: u16) -> (usize, &'static str) {
    use gourd_data::block_entity::*;
    match kind {
        CHEST | TRAPPED_CHEST | BARREL | SHULKER_BOX => (27, "Items"),
        DISPENSER | DROPPER | CRAFTER => (9, "Items"),
        CHISELED_BOOKSHELF => (6, "Items"),
        HOPPER | BREWING_STAND => (5, "Items"),
        CAMPFIRE => (4, "Items"),
        FURNACE | BLAST_FURNACE | SMOKER | SHELF => (3, "Items"),
        JUKEBOX => (1, "RecordItem"),
        LECTERN => (1, "Book"),
        DECORATED_POT | BRUSHABLE_BLOCK => (1, "item"),
        _ => (0, "Items"),
    }
}

/// A kind of mob that appears naturally.
#[derive(Clone, Debug)]
pub struct Spawn {
    /// `gourd_data::entity` id.
    pub kind: u16,
    pub weight: u32,
    /// Size of a group.
    pub min: i32,
    pub max: i32,
}

/// A structure that reaches into a chunk.
#[derive(Clone, Debug)]
pub struct StructureArea {
    /// Its name first, then its `#tags`.
    pub names: std::sync::Arc<Vec<String>>,
    /// Lowest and highest corners of its parts in this chunk.
    pub pieces: Vec<[BlockPos; 2]>,
    pub whole: [BlockPos; 2],
    /// Mobs that appear here instead of those of the biome: category, whether only inside of the parts, and which.
    pub spawns: std::sync::Arc<Vec<(String, bool, Vec<Spawn>)>>,
}
impl StructureArea {
    /// Whether a block is inside of one of its parts.
    pub fn has(&self, p: BlockPos) -> bool {
        self.pieces.iter().any(|b| within(b, p))
    }
    /// Whether it changes which mobs of a category appear.
    pub fn has_spawns(&self, category: &str) -> bool {
        self.spawns.iter().any(|s| s.0 == category)
    }
    /// The mobs of a category that appear in a place, given what is below it. `None` for those of the biome.
    pub fn spawns(&self, category: &str, p: BlockPos, below: State) -> Option<&[Spawn]> {
        let (_, by_piece, list) = self.spawns.iter().find(|s| s.0 == category)?;
        let bridge = below == gourd_data::state::NETHER_BRICKS && self.names[0] == "fortress";
        (if *by_piece && !bridge { self.has(p) } else { within(&self.whole, p) }).then_some(list)
    }
}
fn within([a, b]: &[BlockPos; 2], p: BlockPos) -> bool {
    (a.0..=b.0).contains(&p.0) && (a.1..=b.1).contains(&p.1) && (a.2..=b.2).contains(&p.2)
}

/// What a saved chunk contains that this version doesn't know, from mods, data packs or newer versions. It goes back to
/// where it was when the chunk is saved, unless something else is there by then.
#[derive(Clone, Debug, Default)]
pub(crate) struct Kept {
    /// By section; in the world they are [`Kept::BLOCK`] and [`Kept::BIOME`].
    pub blocks: Vec<(usize, KeptCells)>,
    pub biomes: Vec<(usize, KeptCells)>,
    /// With the block they belong to, if they have a place.
    pub block_entities: Vec<(Option<(BlockPos, State)>, Nbt)>,
    pub block_ticks: Vec<Nbt>,
    pub fluid_ticks: Vec<Nbt>,
    /// Outside of the height of the dimension.
    pub sections: Vec<Nbt>,
}
impl Kept {
    /// Nothing falls, flows or breaks because of it, and in survival mode nobody can take it away.
    pub const BLOCK: State = gourd_data::state::BEDROCK;
    pub const BIOME: u16 = gourd_data::biome::PLAINS;
}
#[derive(Clone, Debug)]
pub(crate) struct KeptCells {
    pub palette: Vec<Nbt>,
    /// Index into `palette` + 1, or 0 for what is known.
    pub ids: Box<[u16; 4096]>,
}

#[derive(Clone, Debug)]
pub struct Chunk {
    pub dim: Dim,
    pub pos: ChunkPos,
    pub sections: Vec<Section>,
    /// One entry per section plus one below and one above the world.
    pub sky_light: Vec<Light>,
    pub block_light: Vec<Light>,
    pub block_entities: HashMap<BlockPos, BlockEntity>,
    /// Mobs and items that should be spawned when the chunk is loaded, vanilla entity NBT.
    pub entities: Vec<Nbt>,
    /// The entities are out in the world and not in `entities`, so saving must leave the stored ones alone.
    pub entities_live: bool,
    /// Scheduled ticks, only filled while the chunk is on its way to or from storage: position, block id, delay. Those of
    /// fluids have the id of water or lava, also in waterlogged blocks.
    pub ticks: Vec<(BlockPos, u16, i32)>,
    /// Data from vanilla that is kept but not used (structures...).
    pub extra: Vec<(String, Nbt)>,
    pub(crate) kept: Option<Box<Kept>>,
    /// Fluids of a new chunk that should start to flow when it is loaded.
    pub flows: Vec<BlockPos>,
    /// Structures here, found again from the seed whenever the chunk is loaded.
    pub structures: Vec<StructureArea>,
    /// Changed since it was last saved.
    pub dirty: bool,

    // see `light.rs`
    /// The light arrays are valid; otherwise `light::prepare` fills them.
    pub lit: bool,
    /// Lowest cell open to the sky per column, counted from the bottom of the world.
    pub sky_open: Box<[i16; 256]>,
    /// Sections (bits, sky and block) whose light changed since it was last sent.
    pub light_changed: [u32; 2],
    /// `surface` of every column, from when it is first asked for.
    pub(crate) tops: OnceLock<Box<[i16; 256]>>,
}

#[inline]
fn index(x: i32, y: i32, z: i32) -> usize {
    ((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize
}

impl Chunk {
    /// An all-air plains chunk with full sky light.
    pub fn new(dim: Dim, pos: ChunkPos) -> Self {
        let biome = [gourd_data::biome::PLAINS, gourd_data::biome::NETHER_WASTES, gourd_data::biome::THE_END][dim as usize];
        let n = dim.sections();
        let sky = if dim.has_sky() { 15 } else { 0 };
        Self {
            dim,
            pos,
            sections: vec![Section { states: Cells::Uniform(0), biomes: Cells::Uniform(biome) }; n],
            sky_light: vec![Light::Uniform(sky); n + 2],
            block_light: vec![Light::Uniform(0); n + 2],
            block_entities: HashMap::default(),
            entities: vec![],
            entities_live: false,
            ticks: vec![],
            extra: vec![],
            kept: None,
            flows: vec![],
            structures: vec![],
            dirty: false,
            lit: false,
            sky_open: Box::new([0; 256]),
            light_changed: [0; 2],
            tops: OnceLock::new(),
        }
    }
    fn section(&self, y: i32) -> Option<usize> {
        let s = (y - self.dim.min_y()) >> 4;
        (s >= 0 && (s as usize) < self.sections.len()).then_some(s as usize)
    }
    /// Block state; x and z may be world or chunk-local coordinates. Air outside the height range.
    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> State {
        self.section(y).map_or(0, |s| self.sections[s].states.get(index(x, y, z)))
    }
    /// Raw write without updates, light or notifications. Returns the old state.
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: State) -> State {
        let Some(s) = self.section(y) else { return 0 };
        let i = index(x, y, z);
        let old = self.sections[s].states.get(i);
        if old != state {
            self.sections[s].states.set(i, state);
            self.dirty = true;
            if let Some(tops) = self.tops.get_mut() {
                let (top, blocks) = (&mut tops[i & 255], MotionBlocking::get().all[state as usize]);
                if blocks {
                    *top = (*top).max(y as i16 + 1);
                } else if *top == y as i16 + 1 {
                    // the next one is somewhere below
                    let new = self.find_surface(x, z) as i16;
                    self.tops.get_mut().unwrap()[i & 255] = new;
                }
            }
        }
        old
    }
    pub fn biome(&self, x: i32, y: i32, z: i32) -> u16 {
        let y = y.clamp(self.dim.min_y(), self.dim.min_y() + self.dim.height() - 1);
        self.sections[self.section(y).unwrap()].biomes.get(index(x, y, z))
    }
    pub fn set_biome(&mut self, x: i32, y: i32, z: i32, biome: u16) {
        if let Some(s) = self.section(y) {
            self.sections[s].biomes.set(index(x, y, z), biome);
        }
    }
    /// (sky, block) light at a position.
    pub fn light(&self, x: i32, y: i32, z: i32) -> (u8, u8) {
        let s = ((y - self.dim.min_y()) >> 4) + 1;
        if s < 0 || s as usize >= self.sky_light.len() {
            return (if s > 0 && self.dim.has_sky() { 15 } else { 0 }, 0);
        }
        let i = index(x, y, z);
        (self.sky_light[s as usize].get(i), self.block_light[s as usize].get(i))
    }
    pub(crate) fn layer(&self, i: usize) -> &[Light] {
        if i == 0 { &self.sky_light } else { &self.block_light }
    }
    pub(crate) fn layer_mut(&mut self, i: usize) -> &mut [Light] {
        if i == 0 { &mut self.sky_light } else { &mut self.block_light }
    }
    /// Highest y + 1 whose state matches, or min_y.
    pub fn height(&self, x: i32, z: i32, matches: impl Fn(State) -> bool) -> i32 {
        let min = self.dim.min_y();
        for s in (0..self.sections.len()).rev() {
            if let Cells::Uniform(v) = self.sections[s].states
                && !matches(v)
            {
                continue;
            }
            let base = min + s as i32 * 16;
            for y in (base..base + 16).rev() {
                if matches(self.sections[s].states.get(index(x, y, z))) {
                    return y + 1;
                }
            }
        }
        min
    }
    /// First free y above the ground (or fluid), i.e. the vanilla MOTION_BLOCKING heightmap.
    pub fn surface(&self, x: i32, z: i32) -> i32 {
        let tops = self.tops.get_or_init(|| Box::new(std::array::from_fn(|i| self.find_surface(i as i32 & 15, i as i32 >> 4) as i16)));
        tops[index(x, 0, z)] as i32
    }
    fn find_surface(&self, x: i32, z: i32) -> i32 {
        let motion = MotionBlocking::get();
        self.height(x, z, |s| motion.all[s as usize])
    }

    /// A copy of what clients get to see, to encode it elsewhere.
    pub fn view(&self) -> View {
        let block_entities = Packet::raw().list(self.block_entities.iter(), |p, ((x, y, z), be)| {
            p.u8(((x & 15) << 4 | (z & 15)) as u8).i16(*y as i16).varint(be.kind as i32).nbt(&be.client_nbt().unwrap_or(Nbt::Compound(vec![])))
        });
        let light = [self.sky_light.clone(), self.block_light.clone()];
        View { pos: self.pos, sections: self.sections.clone(), light, block_entities }
    }
    /// The `level_chunk_with_light` packet.
    pub fn to_packet(&self) -> Packet {
        self.view().to_packet()
    }
    /// The light part shared by `level_chunk_with_light` and `light_update`, for the sections in `masks` (sky, block).
    pub fn write_light(&self, p: Packet, masks: [u32; 2]) -> Packet {
        write_light(p, [&self.sky_light, &self.block_light], masks)
    }

    /// Stores everything as small as possible, for chunks that were just made or read.
    pub fn compact(&mut self) {
        for s in &mut self.sections {
            s.states.compact();
            s.biomes.compact();
        }
    }
}

/// What clients see of a chunk, see [`Chunk::view`].
pub struct View {
    pos: ChunkPos,
    sections: Vec<Section>,
    light: [Vec<Light>; 2],
    block_entities: Packet,
}
impl View {
    /// The heightmaps clients need: highest block that isn't air, that stops motion, and the same without leaves. Counted
    /// from the bottom of the world.
    fn heightmaps(&self) -> [[u16; 256]; 3] {
        let kinds = &MotionBlocking::get().kinds;
        let mut out = [[0; 256]; 3];
        // which maps still look for their height, per column
        let mut open = [7u8; 256];
        let mut left = 256;
        for (s, section) in self.sections.iter().enumerate().rev() {
            if left == 0 {
                break;
            }
            if matches!(section.states, Cells::Uniform(v) if kinds[v as usize] == 0) {
                continue;
            }
            for y in (0..16).rev() {
                for (i, open) in open.iter_mut().enumerate().filter(|o| *o.1 != 0) {
                    let hit = kinds[section.states.get(y << 8 | i) as usize] & *open;
                    if hit != 0 {
                        (0..3).filter(|m| hit >> m & 1 != 0).for_each(|m| out[m][i] = (s * 16 + y + 1) as u16);
                        *open &= !hit;
                        left -= (*open == 0) as usize;
                    }
                }
            }
        }
        out
    }

    /// The `level_chunk_with_light` packet.
    pub fn to_packet(&self) -> Packet {
        let mut p = Packet::new(gourd_data::packet::play_s2c::LEVEL_CHUNK_WITH_LIGHT).i32(self.pos.0).i32(self.pos.1).varint(3);
        for (id, map) in [1, 4, 5].into_iter().zip(self.heightmaps()) {
            // values 0..=height need 9 bits, 7 per long
            let longs = map.chunks(7).map(|c| c.iter().rev().fold(0, |a, h| a << 9 | *h as u64));
            p = p.varint(id).list(longs, |p, l| p.u64(l));
        }
        let mut data = Packet::raw();
        let mut ids = [0; 4096];
        for s in &self.sections {
            let (mut blocks, mut fluids) = (0, 0);
            let mut count = |s: State, n: i16| {
                let i = info(s);
                blocks += if i.is(flag::AIR) { 0 } else { n };
                fluids += if i.fluid != 0 { n } else { 0 };
            };
            let mut palette = vec![];
            if let Cells::Uniform(v) = &s.states {
                count(*v, 4096);
            } else {
                palette = s.states.indexed(&mut ids);
                let mut counts = vec![0; palette.len()];
                ids.iter().for_each(|i| counts[*i as usize] += 1);
                palette.iter().zip(counts).for_each(|(s, n)| count(*s, n));
            }
            data = data.i16(blocks).i16(fluids);
            data = match &s.states {
                Cells::Uniform(v) => data.u8(0).varint(*v as i32),
                _ => write_paletted(data, &palette, &ids, 4, bits_for(gourd_data::state_count())),
            };
            data = match &s.biomes {
                Cells::Uniform(v) => data.u8(0).varint(*v as i32),
                b => {
                    let palette = b.indexed(&mut ids);
                    write_paletted(data, &palette, &ids, 1, bits_for(gourd_data::registry("worldgen/biome").len()))
                }
            };
        }
        p = p.byte_array(&data.buf);
        p = p.bytes(&self.block_entities.buf);
        write_light(p, [&self.light[0], &self.light[1]], [u32::MAX; 2])
    }
}

fn write_light(mut p: Packet, light: [&[Light]; 2], masks: [u32; 2]) -> Packet {
    let layers = [0, 1].map(|i| {
        let picked = light[i].iter().enumerate().filter(move |(s, _)| masks[i] >> s & 1 != 0);
        picked.partition::<Vec<_>, _>(|(_, l)| !matches!(l, Light::Uniform(0)))
    });
    let write_mask = |p: Packet, sections: &[(usize, &Light)]| {
        let b = sections.iter().fold(0u32, |m, (s, _)| m | 1 << s).to_le_bytes();
        let n = b.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
        p.byte_array(&b[..n])
    };
    p = layers.iter().fold(p, |p, l| write_mask(p, &l.0));
    p = layers.iter().fold(p, |p, l| write_mask(p, &l.1));
    for (lit, _) in &layers {
        p = p.list(lit.iter(), |p, (_, l)| match l {
            Light::Uniform(v) => p.byte_array(&[v | v << 4; 2048]),
            Light::Data(d) => p.byte_array(&d[..]),
        });
    }
    p
}

/// Heightmap predicates precomputed per state; tag lookups would be too slow per block.
struct MotionBlocking {
    all: Vec<bool>,
    /// Bits: not air, stops motion, stops motion and is no leaves.
    kinds: Vec<u8>,
}
impl MotionBlocking {
    fn get() -> &'static Self {
        static T: std::sync::LazyLock<MotionBlocking> = std::sync::LazyLock::new(|| {
            let has = |s, tag| (info(s).fluid != 0 || block_in_tag(s, tag)) as u8;
            let of = |s: State| {
                let motion = has(s, "blocks_motion_in_heightmap") << 1 | has(s, "blocks_motion_in_heightmap_no_leaves") << 2;
                !info(s).is(flag::AIR) as u8 | motion
            };
            let kinds: Vec<u8> = (0..gourd_data::state_count() as State).map(of).collect();
            MotionBlocking { all: kinds.iter().map(|k| k & 2 != 0).collect(), kinds }
        });
        &T
    }
}

pub(crate) fn bits_for(n: usize) -> u32 {
    usize::BITS - (n - 1).leading_zeros()
}

/// A container as clients read it; `ids` are indices into `palette`.
fn write_paletted(mut p: Packet, palette: &[u16], ids: &[u16; 4096], min_bits: u32, global_bits: u32) -> Packet {
    if let [v] = palette {
        return p.u8(0).varint(*v as i32);
    }
    let mut bits = bits_for(palette.len()).max(min_bits);
    let pack = |mut p: Packet, bits: u32, value: &dyn Fn(u16) -> u64| {
        for c in ids.chunks(64 / bits as usize) {
            p = p.u64(c.iter().rev().fold(0, |a, v| a << bits | value(*v)));
        }
        p
    };
    if bits > 8 {
        bits = global_bits;
        p = p.u8(bits as u8);
        return pack(p, bits, &|v| palette[v as usize] as u64);
    }
    p = p.u8(bits as u8).list(palette.iter(), |p, v| p.varint(*v as i32));
    pack(p, bits, &|v| v as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::state;
    use gourd_protocol::Reader;

    #[test]
    fn blocks_and_heights() {
        let mut c = Chunk::new(Dim::Overworld, (2, -1));
        assert_eq!(c.set(33, -64, -1, state::STONE), 0);
        assert_eq!(c.get(1, -64, 15), state::STONE);
        assert_eq!(c.surface(1, 15), -63);
        assert_eq!(c.surface(0, 0), -64);
        assert_eq!(c.set(0, 400, 0, state::STONE), 0);
        assert_eq!(c.get(0, 400, 0), 0);
        c.sky_light[1].set(5, 3);
        assert_eq!(c.light(5, -64, 0), (3, 0));
        assert_eq!(c.light(6, -64, 0), (15, 0));
    }

    #[test]
    fn cells_grow() {
        let mut c = Cells::Uniform(7);
        let value = |i: usize| (i * i % 1009) as u16;
        for (n, i) in (0..4096).step_by(3).enumerate() {
            c.set(i, value(i));
            let form = matches!((n, &c), (..=14, Cells::Few(_)) | (17..=100, Cells::Many(_)) | (900.., Cells::Dense(_)));
            assert!(form || (15..=16).contains(&n) || (101..900).contains(&n), "{n}");
        }
        let check = |c: &Cells| (0..4096).for_each(|i| assert_eq!(c.get(i), if i % 3 == 0 { value(i) } else { 7 }));
        check(&c);
        c.compact();
        check(&c);
        (0..4096).for_each(|i| c.set(i, (i % 2) as u16));
        c.compact();
        assert!(matches!(c, Cells::Few(_)) && c.may_have(|v| v == 1) && !c.may_have(|v| v == 2));
        (0..4096).for_each(|i| c.set(i, 5));
        c.compact();
        assert!(matches!(c, Cells::Uniform(5)));
    }

    #[test]
    fn paletted_encoding() {
        for kinds in [1usize, 2, 17, 300] {
            let cells: Vec<u16> = (0..4096).map(|i| (i % kinds) as u16 * 3).collect();
            let mut c = Cells::Dense(Box::new(cells.clone().try_into().unwrap()));
            assert_eq!(c.clone(), {
                c.compact();
                c.clone()
            });
            let mut ids = [0; 4096];
            let palette = c.indexed(&mut ids);
            let p = write_paletted(Packet::raw(), &palette, &ids, 4, 16);
            let mut r = Reader::new(&p.buf);
            let bits = r.u8().unwrap() as usize;
            if bits == 0 {
                assert_eq!(r.varint().unwrap(), 0);
                continue;
            }
            let pal: Vec<u16> = if bits > 8 { vec![] } else { (0..r.varint().unwrap()).map(|_| r.varint().unwrap() as u16).collect() };
            let per = 64 / bits;
            for chunk in cells.chunks(per) {
                let l = r.u64().unwrap();
                for (i, c) in chunk.iter().enumerate() {
                    let v = (l >> (i * bits) & ((1 << bits) - 1)) as u16;
                    assert_eq!(if bits > 8 { v } else { pal[v as usize] }, *c);
                }
            }
            assert!(r.data.is_empty());
        }
    }
}
