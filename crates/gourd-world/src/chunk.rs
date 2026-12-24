use crate::{BlockPos, ChunkPos, Dim};
use gourd_data::fast::HashMap;
use gourd_data::{State, block_in_tag, flag, info};
use gourd_protocol::{ItemStack, Nbt, Packet, compound};

/// 4096 values, stored as one value while uniform. Indexed `y << 8 | z << 4 | x`.
#[derive(Clone, Debug, PartialEq)]
pub enum Cells {
    Uniform(u16),
    Dense(Box<[u16; 4096]>),
}

impl Cells {
    #[inline]
    pub fn get(&self, i: usize) -> u16 {
        match self {
            Cells::Uniform(v) => *v,
            Cells::Dense(d) => d[i],
        }
    }
    pub fn set(&mut self, i: usize, v: u16) {
        match self {
            Cells::Uniform(u) if *u == v => {}
            Cells::Uniform(u) => {
                let mut d = Box::new([*u; 4096]);
                d[i] = v;
                *self = Cells::Dense(d);
            }
            Cells::Dense(d) => d[i] = v,
        }
    }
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
    /// Scheduled block ticks, only filled while the chunk is on its way to or from storage: position, block id, delay.
    pub ticks: Vec<(BlockPos, u16, i32)>,
    /// Data from vanilla that is kept but not used (structures...).
    pub extra: Vec<(String, Nbt)>,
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
            flows: vec![],
            structures: vec![],
            dirty: false,
            lit: false,
            sky_open: Box::new([0; 256]),
            light_changed: [0; 2],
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
        let motion = MotionBlocking::get();
        self.height(x, z, |s| motion.all[s as usize])
    }

    fn write_heightmap(&self, p: Packet, id: i32, matches: impl Fn(State) -> bool) -> Packet {
        // values 0..=height need 9 bits, 7 per long
        let mut longs = [0u64; 37];
        for i in 0..256 {
            let h = (self.height(i & 15, i >> 4, &matches) - self.dim.min_y()) as u64;
            longs[i as usize / 7] |= h << (i as usize % 7 * 9);
        }
        p.varint(id).list(longs.iter(), |p, l| p.u64(*l))
    }

    /// The `level_chunk_with_light` packet.
    pub fn to_packet(&self) -> Packet {
        let mut p = Packet::new(gourd_data::packet::play_s2c::LEVEL_CHUNK_WITH_LIGHT).i32(self.pos.0).i32(self.pos.1).varint(3);
        let motion = MotionBlocking::get();
        p = self.write_heightmap(p, 1, |s| !info(s).is(flag::AIR));
        p = self.write_heightmap(p, 4, |s| motion.all[s as usize]);
        p = self.write_heightmap(p, 5, |s| motion.no_leaves[s as usize]);
        let mut data = Packet::raw();
        for s in &self.sections {
            let (mut blocks, mut fluids) = (0, 0);
            let mut count = |s: State, n: i16| {
                let i = info(s);
                blocks += if i.is(flag::AIR) { 0 } else { n };
                fluids += if i.fluid != 0 { n } else { 0 };
            };
            match &s.states {
                Cells::Uniform(v) => count(*v, 4096),
                Cells::Dense(d) => d.iter().for_each(|s| count(*s, 1)),
            }
            data = data.i16(blocks).i16(fluids);
            data = match &s.states {
                Cells::Uniform(v) => data.u8(0).varint(*v as i32),
                Cells::Dense(d) => write_paletted(data, &d[..], 4, 8, bits_for(gourd_data::state_count())),
            };
            data = match &s.biomes {
                Cells::Uniform(v) => data.u8(0).varint(*v as i32),
                Cells::Dense(d) => write_paletted(data, &d[..], 1, 8, bits_for(gourd_data::registry("worldgen/biome").len())),
            };
        }
        p = p.byte_array(&data.buf);
        p = p.list(self.block_entities.iter(), |p, ((x, y, z), be)| {
            p.u8(((x & 15) << 4 | (z & 15)) as u8).i16(*y as i16).varint(be.kind as i32).nbt(&be.client_nbt().unwrap_or(Nbt::Compound(vec![])))
        });
        self.write_light(p, [u32::MAX; 2])
    }
    /// The light part shared by `level_chunk_with_light` and `light_update`, for the sections in `masks` (sky, block).
    pub fn write_light(&self, mut p: Packet, masks: [u32; 2]) -> Packet {
        let layers = [0, 1].map(|i| {
            let picked = self.layer(i).iter().enumerate().filter(move |(s, _)| masks[i] >> s & 1 != 0);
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
}

/// Heightmap predicates precomputed per state; tag lookups would be too slow per block.
struct MotionBlocking {
    all: Vec<bool>,
    no_leaves: Vec<bool>,
}
impl MotionBlocking {
    fn get() -> &'static Self {
        static T: std::sync::LazyLock<MotionBlocking> = std::sync::LazyLock::new(|| {
            let f = |tag| (0..gourd_data::state_count() as State).map(|s| info(s).fluid != 0 || block_in_tag(s, tag)).collect();
            MotionBlocking { all: f("blocks_motion_in_heightmap"), no_leaves: f("blocks_motion_in_heightmap_no_leaves") }
        });
        &T
    }
}

pub(crate) fn bits_for(n: usize) -> u32 {
    usize::BITS - (n - 1).leading_zeros()
}

fn write_paletted(p: Packet, cells: &[u16], min_bits: u32, max_bits: u32, global_bits: u32) -> Packet {
    let mut palette: Vec<u16> = vec![];
    let mut last = 0;
    let mut ids = Vec::with_capacity(cells.len());
    for &c in cells {
        if palette.get(last) != Some(&c) {
            last = palette.iter().position(|v| *v == c).unwrap_or_else(|| {
                palette.push(c);
                palette.len() - 1
            });
        }
        ids.push(last as u16);
        if palette.len() > 1 << max_bits {
            break;
        }
    }
    if palette.len() == 1 {
        return p.u8(0).varint(palette[0] as i32);
    }
    let mut bits = bits_for(palette.len()).max(min_bits);
    let mut p = if bits > max_bits {
        bits = global_bits;
        ids = cells.to_vec();
        p.u8(bits as u8)
    } else {
        p.u8(bits as u8).list(palette.iter(), |p, v| p.varint(*v as i32))
    };
    for c in ids.chunks(64 / bits as usize) {
        p = p.u64(c.iter().rev().fold(0, |a, v| a << bits | *v as u64));
    }
    p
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
    fn paletted_encoding() {
        for kinds in [1usize, 2, 17, 300] {
            let cells: Vec<u16> = (0..4096).map(|i| (i % kinds) as u16 * 3).collect();
            let p = write_paletted(Packet::raw(), &cells, 4, 8, 16);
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
