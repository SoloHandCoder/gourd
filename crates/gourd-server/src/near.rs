//! Who is close to what: the chunks around players and the distance to the nearest one, for work that would otherwise
//! compare every chunk or entity with every player.
use crate::entity::{Vec3, distance};
use gourd_data::fast::HashMap;
use gourd_world::{BlockPos, Chunk, ChunkPos};
use rayon::prelude::*;

/// Runs `f` over a list in pieces, on several threads if there are many. The results keep their order.
pub fn pieces<T: Send, R: Send>(list: &mut [T], size: usize, f: impl Fn(&mut [T]) -> Vec<R> + Sync) -> Vec<R> {
    if list.len() <= size {
        return f(list);
    }
    list.par_chunks_mut(size).map(&f).collect::<Vec<_>>().into_iter().flatten().collect()
}

/// The chunks within some distance of any of a few centers, kept from tick to tick.
#[derive(Default)]
pub struct Near {
    range: i32,
    centers: Vec<ChunkPos>,
    /// How many centers a chunk is close to.
    counts: HashMap<ChunkPos, u32>,
}
impl Near {
    /// Returns the chunks that aren't close any more and those that have become it. Some can be in both, in this order.
    pub fn update(&mut self, centers: impl Iterator<Item = ChunkPos>, range: i32) -> [Vec<ChunkPos>; 2] {
        let mut new: Vec<ChunkPos> = centers.collect();
        new.sort_unstable();
        let (mut left, mut entered) = (vec![], vec![]);
        if range != self.range {
            (self.range, self.centers) = (range, vec![]);
            left.extend(self.counts.drain().map(|c| c.0));
        }
        if new == self.centers {
            return [left, entered];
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
                for c in around(self.centers[j]) {
                    let n = self.counts.entry(c).or_default();
                    *n += 1;
                    entered.extend((*n == 1).then_some(c));
                }
            }
            if order.is_lt() {
                for c in around(old[i]) {
                    if let Some(n) = self.counts.get_mut(&c) {
                        *n -= 1;
                        if *n == 0 {
                            self.counts.remove(&c);
                            left.push(c);
                        }
                    }
                }
            }
            i += order.is_le() as usize;
            j += order.is_ge() as usize;
        }
        [left, entered]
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

/// Something known about every loaded chunk around players, small and in one piece: the chunks themselves are spread all
/// over the memory, so visiting thousands of them each tick takes long.
pub struct Nearby<T> {
    pub near: Near,
    pub known: HashMap<ChunkPos, T>,
    /// Chunks that may have to be looked at.
    waiting: Vec<ChunkPos>,
}
impl<T> Default for Nearby<T> {
    fn default() -> Self {
        Self { near: Near::default(), known: HashMap::default(), waiting: vec![] }
    }
}
impl<T: Send + Sync> Nearby<T> {
    /// Call every tick. `check` finds chunks that were missed. Returns the new ones, for `known`.
    pub fn update(
        &mut self,
        centers: impl Iterator<Item = ChunkPos>,
        range: i32,
        check: bool,
        chunks: &HashMap<ChunkPos, Chunk>,
        look: impl Fn(&Chunk) -> T + Sync,
    ) -> Vec<(ChunkPos, T)> {
        let [left, entered] = self.near.update(centers, range);
        left.iter().for_each(|c| _ = self.known.remove(c));
        self.waiting.extend(entered);
        if check {
            self.waiting.extend(self.near.counts.keys());
        }
        let mut new = std::mem::take(&mut self.waiting);
        new.retain(|c| !self.known.contains_key(c) && self.near.contains(*c));
        new.sort_unstable();
        new.dedup();
        pieces(&mut new, 16, |new| new.iter().filter_map(|c| Some((*c, look(chunks.get(c)?)))).collect())
    }
    /// A chunk is loaded or was unloaded.
    pub fn forget(&mut self, c: ChunkPos) {
        self.known.remove(&c);
        self.waiting.push(c);
    }
}

/// When blocks last changed, by chunk, so what was found out about a place holds until then.
#[derive(Default)]
pub struct Altered {
    now: u64,
    chunks: HashMap<ChunkPos, u64>,
    /// Older changes were forgotten.
    since: u64,
}
impl Altered {
    pub fn note(&mut self, c: ChunkPos) {
        self.now += 1;
        if self.chunks.len() > 1 << 14 {
            self.chunks.clear();
            self.since = self.now;
        }
        self.chunks.insert(c, self.now);
    }
    pub fn now(&self) -> u64 {
        self.now
    }
    /// Is an area of blocks, from `lo` to `hi`, still what it was at some time?
    pub fn same(&self, then: u64, lo: BlockPos, hi: BlockPos) -> bool {
        then == self.now
            || then >= self.since
                && (lo.0 >> 4..=hi.0 >> 4)
                    .flat_map(|x| (lo.2 >> 4..=hi.2 >> 4).map(move |z| (x, z)))
                    .all(|c| self.chunks.get(&c).is_none_or(|t| *t <= then))
    }
}

/// Side of a cell of [`Crowd`] and the farthest it can see.
const CELL: f64 = 128.0;

/// Positions by place: for every cell those in it and next to it.
#[derive(Default)]
pub struct Crowd {
    cells: HashMap<(i32, i32), Vec<Vec3>>,
}
impl Crowd {
    pub fn new(all: impl Iterator<Item = Vec3>) -> Self {
        let mut cells: HashMap<_, Vec<Vec3>> = HashMap::default();
        for p in all {
            let c = cell(p);
            (-1..=1).flat_map(|x| (-1..=1).map(move |z| (c.0 + x, c.1 + z))).for_each(|c| cells.entry(c).or_default().push(p));
        }
        Self { cells }
    }
    /// Distance to the nearest one; infinite if that is more than 128 blocks.
    pub fn distance(&self, p: Vec3) -> f64 {
        let d = self.cells.get(&cell(p)).into_iter().flatten().map(|q| distance(*q, p)).fold(f64::INFINITY, f64::min);
        if d > CELL { f64::INFINITY } else { d }
    }
    /// Is anyone within 128 blocks of the middle of a chunk, at any height?
    pub fn beside(&self, c: ChunkPos) -> bool {
        let (x, z) = (c.0 as f64 * 16.0 + 8.0, c.1 as f64 * 16.0 + 8.0);
        let close = |q: &Vec3| (q[0] - x).powi(2) + (q[2] - z).powi(2) < CELL * CELL;
        self.cells.get(&cell([x, 0.0, z])).is_some_and(|all| all.iter().any(close))
    }
}
fn cell(p: Vec3) -> (i32, i32) {
    ((p[0] / CELL).floor() as i32, (p[2] / CELL).floor() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_changes() {
        let mut a = Altered::default();
        let (lo, hi) = ((14, 0, 3), (16, 2, 3));
        let then = a.now();
        assert!(a.same(then, lo, hi));
        a.note((5, 5));
        assert!(a.same(then, lo, hi));
        a.note((1, 0));
        assert!(!a.same(then, lo, hi) && a.same(a.now(), lo, hi) && a.same(then, lo, (15, 2, 3)));
        (0..20000).for_each(|x| a.note((x, 9)));
        assert!(!a.same(then, lo, (15, 2, 3)));
    }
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
