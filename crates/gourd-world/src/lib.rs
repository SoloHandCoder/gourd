//! Chunks and their wire format, plus the traits world generators and storage implement.
pub mod anvil;
pub mod chunk;
pub mod light;
pub mod region;
pub use anvil::Anvil;
pub use chunk::{BlockEntity, Chunk, Light, Section, Spawn, StructureArea};

/// Chunk coordinates.
pub type ChunkPos = (i32, i32);
/// Block coordinates.
pub type BlockPos = (i32, i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dim {
    Overworld,
    Nether,
    End,
}

impl Dim {
    pub const ALL: [Dim; 3] = [Dim::Overworld, Dim::Nether, Dim::End];
    pub fn min_y(self) -> i32 {
        if self == Dim::Overworld { -64 } else { 0 }
    }
    /// Number of 16-block sections.
    pub fn sections(self) -> usize {
        if self == Dim::Overworld { 24 } else { 16 }
    }
    pub fn height(self) -> i32 {
        self.sections() as i32 * 16
    }
    pub fn has_sky(self) -> bool {
        self != Dim::Nether
    }
    pub fn name(self) -> &'static str {
        ["overworld", "the_nether", "the_end"][self as usize]
    }
    pub fn from_name(s: &str) -> Option<Dim> {
        Dim::ALL.into_iter().find(|d| d.name() == gourd_data::strip_ns(s))
    }
}

/// Makes new chunks. Called from worker threads, must be deterministic for a seed.
pub trait Generator: Send + Sync {
    fn generate(&self, dim: Dim, pos: ChunkPos) -> Chunk;
    /// So many players may walk into new terrain at once.
    fn expect(&self, _dim: Dim, _players: usize) {}
    /// Where new players appear in the overworld.
    fn spawn(&self) -> BlockPos;
    /// The nearest structure with this name, or of this `#tag`, that generation puts within `radius` chunks of `from`
    /// (spacings of the structure's grid rather than chunks for those placed on one, like the original game: 100 is
    /// usual). The height of the result means nothing. May take a while: call it from a worker thread where possible.
    fn locate(&self, dim: Dim, what: &str, from: BlockPos, radius: i32) -> Option<BlockPos> {
        let _ = (dim, what, from, radius);
        None
    }
    /// The nearest of some biomes within `radius` blocks. May take a while too.
    fn find_biome(&self, dim: Dim, wanted: &[u16], from: BlockPos, radius: i32) -> Option<(u16, BlockPos)> {
        let _ = (dim, wanted, from, radius);
        None
    }
    /// Like `locate`, but passes over results that `skip` holds for.
    fn locate_except(&self, dim: Dim, what: &str, from: BlockPos, radius: i32, skip: &dyn Fn(BlockPos) -> bool) -> Option<BlockPos> {
        self.locate(dim, what, from, radius).filter(|p| !skip(*p))
    }
    /// Structures that reach into a chunk.
    fn structures(&self, _dim: Dim, _pos: ChunkPos) -> Vec<StructureArea> {
        vec![]
    }
    /// The biomes generation puts at `size` x `size` places from `corner` on, `step` blocks apart, by z, then x.
    /// `None` if it can't tell without making the chunks.
    fn biome_map(&self, dim: Dim, corner: BlockPos, step: i32, size: usize) -> Option<Vec<u16>> {
        let _ = (dim, corner, step, size);
        None
    }
}

/// Loads and saves chunks. Called from worker threads.
pub trait Storage: Send + Sync {
    fn load(&self, dim: Dim, pos: ChunkPos) -> anyhow::Result<Option<Chunk>>;
    /// The entities of a chunk that itself could not be loaded.
    fn entities(&self, _dim: Dim, _pos: ChunkPos) -> Vec<gourd_protocol::Nbt> {
        vec![]
    }
    /// May write in the background; `load` and `read_file` always see what was saved last.
    fn save(&self, dim: Dim, chunk: &Chunk) -> anyhow::Result<()>;
    /// Reads a compressed NBT file such as `level.dat`, by path inside the world folder.
    fn read_file(&self, _path: &str) -> anyhow::Result<Option<gourd_protocol::Nbt>> {
        Ok(None)
    }
    /// Replaces a compressed NBT file.
    fn write_file(&self, _path: &str, _data: gourd_protocol::Nbt) -> anyhow::Result<()> {
        Ok(())
    }
    /// Reads a plain text file, by path inside the world folder.
    fn read_text(&self, _path: &str) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
    /// Keeps a file under another name because what it says makes no sense.
    fn set_aside(&self, _path: &str) -> anyhow::Result<()> {
        Ok(())
    }
    /// Replaces a plain text file.
    fn write_text(&self, _path: &str, _text: String) -> anyhow::Result<()> {
        Ok(())
    }
    /// Waits until everything is safely on disk.
    fn flush(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Keeps nothing; for tests.
pub struct NoStorage;
impl Storage for NoStorage {
    fn load(&self, _: Dim, _: ChunkPos) -> anyhow::Result<Option<Chunk>> {
        Ok(None)
    }
    fn save(&self, _: Dim, _: &Chunk) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Classic superflat: bedrock, two dirt, grass.
pub struct Flat;
impl Generator for Flat {
    fn generate(&self, dim: Dim, pos: ChunkPos) -> Chunk {
        use gourd_data::state;
        let mut c = Chunk::new(dim, pos);
        let y = dim.min_y();
        for (i, s) in [state::BEDROCK, state::DIRT, state::DIRT, state::GRASS_BLOCK].into_iter().enumerate() {
            for xz in 0..256 {
                c.set(xz & 15, y + i as i32, xz >> 4, s);
            }
        }
        c
    }
    fn spawn(&self) -> BlockPos {
        (0, -60, 0)
    }
}
