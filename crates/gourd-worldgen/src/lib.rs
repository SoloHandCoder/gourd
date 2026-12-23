//! World generation driven by the official data: the same seed gives the same landscape as the original game.
mod aquifer;
mod biome;
mod carver;
mod data;
mod density;
mod material;
mod noise;
mod providers;
mod rng;
mod terrain;

use gourd_world::{BlockPos, Chunk, ChunkPos, Dim, Generator, Section};
use terrain::Terrain;

/// A seed as typed by a user: a number, or any text. `None` when empty, meaning a random one.
pub fn parse_seed(text: &str) -> Option<i64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    Some(t.parse().unwrap_or_else(|_| rng::java_hash(t) as i64))
}

/// The default world type.
pub struct NormalGenerator {
    dims: [Terrain; 3],
}

impl NormalGenerator {
    pub fn new(seed: i64) -> Self {
        Self { dims: Dim::ALL.map(|d| Terrain::new(d, seed)) }
    }
}

impl Generator for NormalGenerator {
    fn generate(&self, dim: Dim, pos: ChunkPos) -> Chunk {
        let b = self.dims[dim as usize].base(pos);
        let mut c = Chunk::new(dim, pos);
        c.sections = b.states.iter().zip(b.biomes).map(|(s, b)| Section { states: (**s).clone(), biomes: b }).collect();
        c
    }
    fn spawn(&self) -> BlockPos {
        (0, 100, 0)
    }
}
