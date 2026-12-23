//! Colours of maps: what a piece of land looks like from above.
use crate::world::World;
use gourd_data::{State, block_of, in_tag, info, map_color};
use gourd_world::Dim;

/// Pixels along each side.
pub const SIZE: i32 = 128;

/// Colours of the map palette used by name.
const DIRT: u8 = 10;
const STONE: u8 = 11;
const WATER: u8 = 12;
const ORANGE: u8 = 15;
const BROWN: u8 = 26;

/// Brightness, the lower two bits of a pixel.
const LOW: u8 = 0;
const NORMAL: u8 = 1;
const HIGH: u8 = 2;
const LOWEST: u8 = 3;

/// The land behind one pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Patch {
    color: u8,
    /// Mean depth of water.
    depth: i32,
    /// Mean height of the surface.
    pub height: f64,
}
/// Looks at `s` x `s` blocks from (x, z) on. `None` where no chunk is loaded.
pub fn look(w: &World, (x, z): (i32, i32), s: i32) -> Option<Patch> {
    let chunk = w.chunk_at((x, 0, z))?;
    if w.dim == Dim::Nether {
        // the ceiling would be all there is to see
        let n = x.wrapping_add(z.wrapping_mul(231871));
        let n = n.wrapping_mul(n).wrapping_mul(31287121).wrapping_add(n.wrapping_mul(11));
        return Some(Patch { color: if n >> 20 & 1 == 0 { DIRT } else { STONE }, depth: 0, height: 100.0 });
    }
    let min = w.dim.min_y();
    let (mut depth, mut height) = (0, 0.0);
    // few colours meet in one pixel; the first of the most common wins
    let mut colors: Vec<(u8, i32)> = vec![];
    for (x, z) in (0..s).flat_map(|dx| (0..s).map(move |dz| (x + dx, z + dz))) {
        let y = chunk.height(x, z, |s| map_color(s) != 0) - 1;
        let mut color = STONE;
        if y >= min {
            let state = chunk.get(x, y, z);
            color = map_color(state);
            if y > min && info(state).fluid_kind() != 0 {
                depth += 1;
                depth += (min + 1..y).rev().take_while(|y| info(chunk.get(x, *y, z)).fluid_kind() != 0).count() as i32;
                color = map_color(surface(state));
            }
        }
        height += y.max(min) as f64 / (s * s) as f64;
        match colors.iter_mut().find(|c| c.0 == color) {
            Some(c) => c.1 += 1,
            None => colors.push((color, 1)),
        }
    }
    let most = colors.iter().map(|c| c.1).max()?;
    let color = colors.iter().find(|c| c.1 == most)?.0;
    Some(Patch { color, depth: depth / (s * s), height })
}
/// Plants under water look like water, waterlogged slabs like slabs.
fn surface(state: State) -> State {
    let i = info(state);
    match i.fluid_kind() {
        _ if i.face_sturdy(1) => state,
        1 => gourd_data::state::WATER,
        2 => gourd_data::state::LAVA,
        _ => state,
    }
}
impl Patch {
    /// The pixel at (px, py); `before` is the height of the one to the north.
    pub fn shade(&self, (px, py): (i32, i32), before: f64, s: i32) -> u8 {
        let odd = ((px + py) & 1) as f64;
        let light = if self.color == WATER {
            match self.depth as f64 * 0.1 + odd * 0.2 {
                d if d < 0.5 => HIGH,
                d if d > 0.9 => LOW,
                _ => NORMAL,
            }
        } else {
            match (self.height - before) * 4.0 / (s + 4) as f64 + (odd - 0.5) * 0.4 {
                d if d > 0.6 => HIGH,
                d if d < -0.6 => LOW,
                _ => NORMAL,
            }
        };
        self.color * 4 + light
    }
}

/// The sketch on a fresh explorer map: coasts in brown and striped water. Unknown land stays blank.
pub fn sketch(biome: impl Fn(i32, i32) -> Option<u16>) -> Vec<u8> {
    let wet: Vec<bool> =
        (0..SIZE * SIZE).map(|i| biome(i % SIZE, i / SIZE).is_some_and(|b| in_tag("worldgen/biome", "water_on_map_outlines", b))).collect();
    let is_wet = |x: i32, y: i32| wet[(y * SIZE + x) as usize];
    let mut out = vec![0; (SIZE * SIZE) as usize];
    for (x, y) in (1..SIZE - 1).flat_map(|y| (1..SIZE - 1).map(move |x| (x, y))) {
        let around = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy))).filter(|d| *d != (0, 0));
        let n = around.filter(|(dx, dy)| is_wet(x + dx, y + dy)).count();
        let pixel = match (is_wet(x, y), n) {
            (true, 8) if y % 2 != 0 => continue,
            (true, 8) => {
                let wave = ((y as f32).sin() * 7.0) as i32;
                ORANGE * 4 + [LOW, NORMAL, HIGH, NORMAL, LOW].get(((x + wave) / 8 % 5) as usize).copied().unwrap_or(LOWEST)
            }
            (true, 6..) => ORANGE * 4 + NORMAL,
            (true, 2..) => ORANGE * 4 + LOW,
            (true, _) => ORANGE * 4 + LOWEST,
            (false, 0) => continue,
            (false, 4..) => BROWN * 4 + NORMAL,
            (false, _) => BROWN * 4 + LOWEST,
        };
        out[(y * SIZE + x) as usize] = pixel;
    }
    out
}

/// `red` for a red banner on the ground or a wall.
pub fn banner_color(state: State) -> Option<&'static str> {
    let name = block_of(state).name;
    name.strip_suffix("_wall_banner").or(name.strip_suffix("_banner"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{biome, state};
    use gourd_world::Chunk;

    fn land(dim: Dim, build: impl Fn(&mut Chunk)) -> World {
        let mut w = World::new(dim);
        let mut c = Chunk::new(dim, (0, 0));
        build(&mut c);
        w.chunks.insert((0, 0), c);
        w
    }

    #[test]
    fn surfaces() {
        let w = land(Dim::Overworld, |c| {
            for x in 0..16 {
                c.set(x, 60, 0, state::SAND);
            }
            c.set(1, 61, 0, state::GLASS);
            for y in 61..64 {
                c.set(2, y, 0, state::WATER);
            }
            c.set(3, 64, 0, state::STONE);
        });
        let at = |x| look(&w, (x, 0), 1).unwrap();
        assert_eq!(at(0), Patch { color: 2, depth: 0, height: 60.0 });
        // glass has no colour, water has a depth
        assert_eq!(at(1), at(0));
        assert_eq!(at(2), Patch { color: WATER, depth: 3, height: 63.0 });
        assert_eq!(at(3).height, 64.0);
        assert_eq!((at(0).shade((0, 0), 60.0, 1), at(3).shade((0, 0), 60.0, 1), at(0).shade((0, 0), 64.0, 1)), (9, STONE * 4 + HIGH, 8));
        assert_eq!(look(&w, (99, 0), 1), None);
    }
    #[test]
    fn coasts() {
        let map = sketch(|x, _| Some(if x < 20 { biome::OCEAN } else { biome::PLAINS }));
        let at = |x: usize, y: usize| map[y * 128 + x];
        assert_eq!((at(20, 50), at(19, 50), at(40, 50), at(5, 51)), (BROWN * 4 + LOWEST, ORANGE * 4 + LOW, 0, 0));
        assert_eq!(at(5, 50) / 4, ORANGE);
    }
}
