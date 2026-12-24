//! Nether portals: which one belongs to which, and building the missing ones.
use super::{Found, HOLD, Look, Search, Way, background, is_nether_portal, scan, spectator};
use crate::blocks::offset;
use crate::entity::{Body, EntityId, Vec3};
use crate::server::Server;
use crate::world::World;
use gourd_data::{Aabb, flag, info, prop, state, with};
use gourd_world::{BlockPos, ChunkPos, Dim};

/// Farthest a coordinate can be from the centre of the world.
const BORDER: f64 = 29999983.0;
/// Highest and widest a portal can be.
const LARGEST: i32 = 21;
/// How far from the ideal place a new portal is built.
const REACH: i32 = 16;

/// The inside of a portal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Lowest corner towards negative coordinates.
    pub corner: BlockPos,
    pub width: i32,
    pub height: i32,
    pub along_x: bool,
}
impl Frame {
    /// The portal around one of its blocks.
    pub fn around(w: &World, p: BlockPos) -> Option<Frame> {
        let st = w.get(p);
        if !is_nether_portal(st) {
            return None;
        }
        let along_x = prop(st, "axis") == Some("x");
        let at = |p: BlockPos, i: i32, y: i32| if along_x { (p.0 + i, p.1 + y, p.2) } else { (p.0, p.1 + y, p.2 + i) };
        let run = |p: BlockPos, i: i32, y: i32| (1..LARGEST).take_while(|n| w.get(at(p, i * n, y * n)) == st).count() as i32;
        let low = at(p, 0, -run(p, 0, -1));
        let corner = at(low, -run(low, -1, 0), 0);
        Some(Frame { corner, width: run(corner, 1, 0) + 1, height: run(corner, 0, 1) + 1, along_x })
    }

    /// Where a body is inside: along the width and height from 0 to 1, and its distance from the middle plane.
    fn relative(&self, b: &Body) -> Vec3 {
        let (wide, high) = size(b);
        let (along, across) = if self.along_x { (0, 2) } else { (2, 0) };
        let corner = [self.corner.0 as f64, self.corner.1 as f64, self.corner.2 as f64];
        let share = |at: f64, room: f64, none: f64| if room > 0.0 { (at / room).clamp(0.0, 1.0) } else { none };
        [
            share(b.pos[along] - corner[along] - wide / 2.0, self.width as f64 - wide, 0.5),
            share(b.pos[1] - corner[1], self.height as f64 - high, 0.0),
            b.pos[across] - corner[across] - 0.5,
        ]
    }
    /// The opposite of `relative`.
    fn place(&self, b: &Body, [right, up, forward]: Vec3) -> Vec3 {
        let (wide, high) = size(b);
        let right = wide / 2.0 + (self.width as f64 - wide) * right;
        let up = (self.height as f64 - high) * up;
        let (x, z) = if self.along_x { (right, 0.5 + forward) } else { (0.5 + forward, right) };
        [self.corner.0 as f64 + x, self.corner.1 as f64 + up, self.corner.2 as f64 + z]
    }
}
fn size(b: &Body) -> (f64, f64) {
    let a = crate::physics::body_box(b);
    (a.max[0] - a.min[0], a.max[1] - a.min[1])
}

/// The other dimension and the place there that corresponds to where `id` is.
fn target(s: &Server, id: EntityId) -> Option<(Dim, BlockPos)> {
    let b = s.body(id)?;
    let (to, scale) = if b.dim == Dim::Nether { (Dim::Overworld, 8.0) } else { (Dim::Nether, 0.125) };
    let at = |c: f64| (c * scale).clamp(-BORDER, BORDER);
    let inside = s.world(to).border.clamp([at(b.pos[0]), b.pos[1], at(b.pos[2])]);
    Some((to, crate::entity::block_pos(inside)))
}

/// The portal nearest to `near`, `None` while some chunks are still being looked at.
fn nearest(s: &mut Server, dim: Dim, near: BlockPos) -> Option<Option<BlockPos>> {
    let radius = if dim == Dim::Nether { 16 } else { 128 };
    let chunks: Vec<ChunkPos> = ((near.0 - radius) >> 4..=(near.0 + radius) >> 4)
        .flat_map(|x| ((near.2 - radius) >> 4..=(near.2 + radius) >> 4).map(move |z| (x, z)))
        .collect();
    let w = s.world(dim);
    let unknown: Vec<ChunkPos> = chunks.iter().filter(|c| !w.portals.contains_key(c) && !s.portals.scanning.contains(&(dim, **c))).copied().collect();
    for some in unknown.chunks(16) {
        s.portals.scanning.extend(some.iter().map(|c| (dim, *c)));
        let some = some.to_vec();
        background(s, move |storage, tx| {
            for c in some {
                // damaged and missing chunks have no portals
                let list = storage.load(dim, c).ok().flatten().map_or(vec![], |c| scan(&c));
                let _ = tx.send(Found::Portals(dim, c, list));
            }
        });
    }
    let w = s.world(dim);
    if !chunks.iter().all(|c| w.portals.contains_key(c)) {
        return None;
    }
    let far = |p: &BlockPos| [p.0 - near.0, p.1 - near.1, p.2 - near.2].map(|d| (d as i64).pow(2)).iter().sum::<i64>();
    let close = |p: &&BlockPos| (p.0 - near.0).abs() <= radius && (p.2 - near.2).abs() <= radius;
    Some(chunks.iter().flat_map(|c| &w.portals[c]).filter(close).min_by_key(|p| (far(p), p.1)).copied())
}

/// The nearest portal once the area around it is loaded, or none once the area to build one is.
fn ready(s: &mut Server, dim: Dim, near: BlockPos) -> Option<Option<BlockPos>> {
    let found = nearest(s, dim, near)?;
    let (center, radius) = found.map_or((near, (REACH >> 4) + 1), |p| (p, 1));
    if !s.hold_chunks(dim, (center.0 >> 4, center.2 >> 4), radius, HOLD) {
        return None;
    }
    match found {
        // the list was wrong; loading the chunk corrected it
        Some(p) if !is_nether_portal(s.block(dim, p)) => {
            let scanned = s.world(dim).chunk_at(p).map(scan)?;
            s.world_mut(dim).portals.insert((p.0 >> 4, p.2 >> 4), scanned);
            None
        }
        found => Some(found),
    }
}
/// Starts looking and loading for someone who will travel soon.
pub fn prepare(s: &mut Server, id: EntityId, _entry: BlockPos) {
    if let Some((dim, near)) = target(s, id) {
        ready(s, dim, near);
    }
}

pub(super) fn way(s: &mut Server, id: EntityId, entry: BlockPos) -> Search {
    let Some((dim, near)) = target(s, id) else { return Search::Nowhere };
    let Some(found) = ready(s, dim, near) else { return Search::Wait };
    let Some(b) = s.body(id) else { return Search::Nowhere };
    let from = Frame::around(s.world(b.dim), entry);
    let along_x = from.is_none_or(|f| f.along_x);
    if found.is_none() && spectator(s, id) {
        return Search::Nowhere;
    }
    let corner = found.unwrap_or_else(|| build(s, dim, near, along_x));
    let (w, b) = (s.world(dim), s.body(id).unwrap());
    let Some(exit) = Frame::around(w, corner) else { return Search::Nowhere };
    let relative = from.map_or([0.5, 0.0, 0.0], |f| f.relative(b));
    let turned = if along_x == exit.along_x { 0.0 } else { 90.0 };
    Search::Found(Way { dim, pos: free_place(w, b, exit.place(b, relative)), look: Look::Turned(turned), sound: true })
}

/// Moves a position out of blocks if there is room within a body's width or a block above.
fn free_place(w: &World, b: &Body, at: Vec3) -> Vec3 {
    let (wide, high) = size(b);
    if wide > 4.0 || high > 4.0 {
        return at;
    }
    let half = wide / 2.0;
    let free = |p: &Vec3| crate::physics::is_free(w, Aabb { min: [p[0] - half, p[1], p[2] - half], max: [p[0] + half, p[1] + high, p[2] + half] });
    for up in [0.0, 0.0625, 0.125, 0.25, 0.5, 0.75, 1.0] {
        for x in [0.0, 0.25, -0.25, 0.5, -0.5] {
            for z in [0.0, 0.25, -0.25, 0.5, -0.5] {
                let p = [at[0] + x * wide, at[1] + up, at[2] + z * wide];
                if free(&p) {
                    return p;
                }
            }
        }
    }
    at
}

/// Builds a portal of 2x3 near a place, on solid ground if there is any, and returns its lowest corner.
fn build(s: &mut Server, dim: Dim, near: BlockPos, along_x: bool) -> BlockPos {
    let (dx, dz) = if along_x { (1, 0) } else { (0, 1) };
    // `i` along the portal, `j` across
    let at = |p: BlockPos, i: i32, y: i32, j: i32| (p.0 + dx * i - dz * j, p.1 + y, p.2 + dz * i + dx * j);
    let w = s.world(dim);
    let min = dim.min_y();
    // the ceiling of the nether is no place to live
    let top = if dim == Dim::Nether { 127 } else { min + dim.height() - 1 };
    let open = |st| info(st).is(flag::REPLACEABLE) && info(st).fluid == 0;
    let fits = |p: BlockPos, j: i32| (-1..3).all(|i| info(w.get(at(p, i, -1, j))).is(flag::SOLID) && (0..4).all(|y| open(w.get(at(p, i, y, j)))));
    let far = |p: BlockPos| [p.0 - near.0, p.1 - near.1, p.2 - near.2].map(|d| (d as i64).pow(2)).iter().sum::<i64>();
    // with space on both sides, or at least room for the frame
    let (mut best, mut tight): (Option<(i64, BlockPos)>, Option<(i64, BlockPos)>) = (None, None);
    let better = |old: &Option<(i64, BlockPos)>, d: i64| old.is_none_or(|(o, _)| d < o);
    for (x, z) in (-REACH..=REACH).flat_map(|x| (-REACH..=REACH).map(move |z| (near.0 + x, near.2 + z))) {
        let Some(c) = w.chunk_at((x, 0, z)) else { continue };
        let mut y = top.min(c.surface(x, z));
        while y >= min {
            if !open(c.get(x, y, z)) {
                y -= 1;
                continue;
            }
            let first = y;
            while y > min && open(c.get(x, y - 1, z)) {
                y -= 1;
            }
            let p = (x, y, z);
            let gap = first - y;
            if y + 4 <= top && (gap == 0 || gap >= 3) && better(&best, far(p)) && fits(p, 0) {
                if fits(p, -1) && fits(p, 1) {
                    best = Some((far(p), p));
                } else if better(&tight, far(p)) {
                    tight = Some((far(p), p));
                }
            }
            y -= 1;
        }
    }
    let corner = best.or(tight).map(|b| b.1).unwrap_or_else(|| {
        // floating: a small platform with air above
        let p = (near.0 - dx, near.1.clamp(70, top - 9), near.2 - dz);
        for (i, y, j) in (-1..2).flat_map(|j| (0..2).flat_map(move |i| (-1..3).map(move |y| (i, y, j)))) {
            s.set_block(dim, at(p, i, y, j), if y < 0 { state::OBSIDIAN } else { state::AIR });
        }
        p
    });
    for (i, y) in (-1..3).flat_map(|i| (-1..4).map(move |y| (i, y))) {
        if i == -1 || i == 2 || y == -1 || y == 3 {
            s.set_block(dim, at(corner, i, y, 0), state::OBSIDIAN);
        }
    }
    let portal = with(state::NETHER_PORTAL, "axis", if along_x { "x" } else { "z" });
    for (i, y) in (0..2).flat_map(|i| (0..3).map(move |y| (i, y))) {
        s.set_quietly(dim, at(corner, i, y, 0), portal);
    }
    corner
}

/// A zombified piglin steps out of a portal now and then.
pub fn random_tick(s: &mut Server, dim: Dim, mut p: BlockPos) {
    if dim != Dim::Overworld || !s.rules.spawn_monsters || !s.rules.spawn_mobs || crate::blocks::roll(2000) >= s.difficulty() {
        return;
    }
    while is_nether_portal(s.block(dim, p)) {
        p = offset(p, 0);
    }
    if info(s.block(dim, p)).face_sturdy(1) {
        let at = [p.0 as f64 + 0.5, p.1 as f64 + 1.0, p.2 as f64 + 0.5];
        if let Some(b) = crate::mobs::spawn_mob(s, dim, at, gourd_data::entity::ZOMBIFIED_PIGLIN).and_then(|id| s.body_mut(id)) {
            b.portal.cooldown = 300;
        }
    }
}
