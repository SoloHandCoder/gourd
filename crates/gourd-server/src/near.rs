//! Who is close to what: the chunks around players and the distance to the nearest one, for work that would otherwise
//! compare every chunk or entity with every player.
use crate::entity::{Vec3, distance};
use gourd_data::fast::HashMap;
use gourd_world::ChunkPos;

/// The chunks within some distance of any of a few centers, kept from tick to tick.
#[derive(Default)]
pub struct Near {
    range: i32,
    centers: Vec<ChunkPos>,
    /// How many centers a chunk is close to.
    counts: HashMap<ChunkPos, u32>,
}
impl Near {
    pub fn update(&mut self, centers: impl Iterator<Item = ChunkPos>, range: i32) {
        let mut new: Vec<ChunkPos> = centers.collect();
        new.sort_unstable();
        if range != self.range {
            (self.range, self.centers) = (range, vec![]);
            self.counts.clear();
        }
        if new == self.centers {
            return;
        }
        let old = std::mem::replace(&mut self.centers, new);
        let around = |c: ChunkPos| (-range..=range).flat_map(move |x| (-range..=range).map(move |z| (c.0 + x, c.1 + z)));
        // both are sorted, so what only one of them has can be found by walking through them together
        let (mut i, mut j) = (0, 0);
        while i < old.len() || j < self.centers.len() {
            let order = match (old.get(i), self.centers.get(j)) {
                (Some(a), Some(b)) => a.cmp(b),
                (Some(_), None) => std::cmp::Ordering::Less,
                _ => std::cmp::Ordering::Greater,
            };
            if order.is_gt() {
                around(self.centers[j]).for_each(|c| *self.counts.entry(c).or_default() += 1);
            }
            if order.is_lt() {
                for c in around(old[i]) {
                    if let Some(n) = self.counts.get_mut(&c) {
                        *n -= 1;
                        if *n == 0 {
                            self.counts.remove(&c);
                        }
                    }
                }
            }
            i += order.is_le() as usize;
            j += order.is_ge() as usize;
        }
    }
    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
    pub fn contains(&self, c: ChunkPos) -> bool {
        self.counts.contains_key(&c)
    }
    pub fn chunks(&self) -> Vec<ChunkPos> {
        self.counts.keys().copied().collect()
    }
}

/// Side of a cell of [`Crowd`] and the farthest it can see.
const CELL: f64 = 128.0;

/// Positions by place.
#[derive(Default)]
pub struct Crowd {
    cells: HashMap<(i32, i32), Vec<Vec3>>,
}
impl Crowd {
    pub fn new(all: impl Iterator<Item = Vec3>) -> Self {
        let mut cells: HashMap<_, Vec<Vec3>> = HashMap::default();
        all.for_each(|p| cells.entry(cell(p)).or_default().push(p));
        Self { cells }
    }
    /// Distance to the nearest one; infinite if that is more than 128 blocks.
    pub fn distance(&self, p: Vec3) -> f64 {
        let c = cell(p);
        let near = (-1..=1).flat_map(|x| (-1..=1).filter_map(move |z| self.cells.get(&(c.0 + x, c.1 + z)))).flatten();
        let d = near.map(|q| distance(*q, p)).fold(f64::INFINITY, f64::min);
        if d > CELL { f64::INFINITY } else { d }
    }
}
fn cell(p: Vec3) -> (i32, i32) {
    ((p[0] / CELL).floor() as i32, (p[2] / CELL).floor() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_players() {
        let mut n = Near::default();
        let check = |n: &mut Near, centers: &[ChunkPos], range: i32| {
            n.update(centers.iter().copied(), range);
            let mut got = n.chunks();
            got.sort_unstable();
            let all = (-20..20).flat_map(|x| (-20..20).map(move |z| (x, z)));
            let near = |c: &ChunkPos| centers.iter().any(|p| (p.0 - c.0).abs() <= range && (p.1 - c.1).abs() <= range);
            assert_eq!(got, all.filter(near).collect::<Vec<_>>());
        };
        check(&mut n, &[(0, 0), (0, 0), (3, 1)], 2);
        check(&mut n, &[(4, 1), (0, 0)], 2);
        check(&mut n, &[(4, 1), (0, 0), (-9, 5)], 3);
        check(&mut n, &[(-9, 5)], 3);
        check(&mut n, &[], 3);
        assert!(n.is_empty());
    }
    #[test]
    fn nearest() {
        let c = Crowd::new([[0.0; 3], [300.0, 0.0, 0.0]].into_iter());
        assert_eq!(c.distance([-3.0, 4.0, 0.0]), 5.0);
        assert_eq!(c.distance([200.0, 0.0, 0.0]), 100.0);
        assert_eq!(c.distance([0.0, 0.0, 129.0]), f64::INFINITY);
    }
}
