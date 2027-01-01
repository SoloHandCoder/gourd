//! Moving boxes through the world. Shared by items, mobs and projectiles.
use crate::entity::{Body, Vec3};
use crate::world::{View, World};
use gourd_data::fast::floor;
use gourd_data::{Aabb, State, block_in_tag, block_of, flag, info, shape};
use gourd_world::BlockPos;
use std::sync::LazyLock;

/// Which axes were stopped by a collision.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hit {
    pub x: bool,
    pub y: bool,
    pub z: bool,
}

pub fn body_box(b: &Body) -> Aabb {
    if let Some((_, area)) = b.block {
        return area;
    }
    let (w, h) = (b.ty().width * b.scale / 2.0, b.ty().height * b.scale);
    Aabb { min: [b.pos[0] - w, b.pos[1], b.pos[2] - w], max: [b.pos[0] + w, b.pos[1] + h, b.pos[2] + w] }
}
/// Collision boxes of blocks touching `area`, in world coordinates. Unloaded chunks are empty.
pub fn block_boxes(w: &World, area: Aabb) -> Vec<Aabb> {
    let lo = area.min.map(|c| floor(c - 1e-7));
    let hi = area.max.map(|c| floor(c + 1e-7));
    let mut out = vec![];
    for x in lo[0]..=hi[0] {
        for z in lo[2]..=hi[2] {
            let Some(c) = w.chunk_at((x, 0, z)) else { continue };
            // one lower, for shapes taller than a block such as fences
            for y in lo[1] - 1..=hi[1] {
                let state = info(c.get(x, y, z));
                if state.block == gourd_data::block::MOVING_PISTON {
                    out.extend(crate::redstone::moving_boxes(w, (x, y, z)).into_iter().filter(|b| overlaps(b, &area)));
                }
                for s in shape(state.collision) {
                    let o = [x as f64, y as f64, z as f64];
                    let b = Aabb { min: std::array::from_fn(|i| s.min[i] + o[i]), max: std::array::from_fn(|i| s.max[i] + o[i]) };
                    if overlaps(&b, &area) {
                        out.push(b);
                    }
                }
            }
        }
    }
    out
}
pub fn overlaps(a: &Aabb, b: &Aabb) -> bool {
    (0..3).all(|i| a.min[i] < b.max[i] && a.max[i] > b.min[i])
}
/// Is the box free of block collisions?
pub fn is_free(w: &World, b: Aabb) -> bool {
    block_boxes(w, b).is_empty()
}

/// Moves a box along an axis until it touches another; returns how far it got.
pub(crate) fn clip(boxes: &[Aabb], b: &mut Aabb, axis: usize, mut d: f64) -> f64 {
    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
    for o in boxes {
        if [u, v].iter().all(|&i| o.min[i] < b.max[i] - 1e-7 && o.max[i] > b.min[i] + 1e-7) {
            if d > 0.0 && o.min[axis] >= b.max[axis] - 1e-7 {
                d = d.min(o.min[axis] - b.max[axis]);
            } else if d < 0.0 && o.max[axis] <= b.min[axis] + 1e-7 {
                d = d.max(o.max[axis] - b.min[axis]);
            }
        }
    }
    b.min[axis] += d;
    b.max[axis] += d;
    d
}
fn sweep(w: &World, start: Aabb, v: Vec3) -> Vec3 {
    let area = Aabb { min: std::array::from_fn(|i| start.min[i] + v[i].min(0.0)), max: std::array::from_fn(|i| start.max[i] + v[i].max(0.0)) };
    let boxes = block_boxes(w, area);
    let mut b = start;
    let mut out = [0.0; 3];
    out[1] = clip(&boxes, &mut b, 1, v[1]);
    let order = if v[0].abs() < v[2].abs() { [2, 0] } else { [0, 2] };
    for a in order {
        out[a] = clip(&boxes, &mut b, a, v[a]);
    }
    out
}

/// Moves a body by its velocity, stopping at blocks and climbing steps up to `step`.
/// Updates position, `on_ground` and `fall_distance`, and zeroes blocked velocity axes.
/// Where no chunk is loaded, nothing moves, nor gets in from outside: it would fall out of the world.
pub fn move_body(w: &World, b: &mut Body, step: f64) -> Hit {
    // looking for blocks along the way of something absurdly fast would take for ever
    b.vel = b.vel.map(|v| if v.is_finite() { v.clamp(-100.0, 100.0) } else { 0.0 });
    let here = b.chunk();
    let there = |x: f64, z: f64| (floor(b.pos[0] + x) >> 4, floor(b.pos[2] + z) >> 4);
    let next = there(b.vel[0], b.vel[2]);
    if !w.chunks.contains_key(&here) {
        return Hit { x: false, y: false, z: false };
    }
    if next != here && [next, there(b.vel[0], 0.0), there(0.0, b.vel[2])].iter().any(|c| !w.chunks.contains_key(c)) {
        (b.vel[0], b.vel[2]) = (0.0, 0.0);
    }
    let v = b.vel;
    let start = body_box(b);
    let mut d = sweep(w, start, v);
    let blocked = |d: Vec3| d[0] != v[0] || d[2] != v[2];
    if step > 0.0 && blocked(d) && (b.on_ground || v[1] < 0.0 && d[1] != v[1]) {
        let up = sweep(w, start, [0.0, step, 0.0])[1];
        let lift = |a: Aabb, y: f64| Aabb { min: [a.min[0], a.min[1] + y, a.min[2]], max: [a.max[0], a.max[1] + y, a.max[2]] };
        let side = sweep(w, lift(start, up), [v[0], 0.0, v[2]]);
        if side[0].powi(2) + side[2].powi(2) > d[0].powi(2) + d[2].powi(2) + 1e-9 {
            let mut top = lift(start, up);
            for i in [0, 2] {
                top.min[i] += side[i];
                top.max[i] += side[i];
            }
            let down = sweep(w, top, [0.0, -up, 0.0])[1];
            d = [side[0], up + down, side[2]];
        }
    }
    let hit = Hit { x: d[0] != v[0], y: d[1] != v[1], z: d[2] != v[2] };
    (0..3).for_each(|i| b.pos[i] += d[i]);
    b.on_ground = hit.y && v[1] < 0.0;
    if b.on_ground {
        b.vel[1] = 0.0;
    } else if d[1] < 0.0 {
        b.fall_distance -= d[1];
    }
    if hit.y {
        b.vel[1] = 0.0;
    }
    if hit.x {
        b.vel[0] = 0.0;
    }
    if hit.z {
        b.vel[2] = 0.0;
    }
    hit
}

/// Bits of [`TRAITS`].
mod special {
    pub const CLIMB: u8 = 1;
    pub const WEB: u8 = 2;
    pub const BERRIES: u8 = 4;
    pub const POWDER_SNOW: u8 = 8;
}
/// Blocks that change how things move, per state.
static TRAITS: LazyLock<Vec<u8>> = LazyLock::new(|| {
    (0..gourd_data::state_count() as State)
        .map(|s| match block_of(s).name {
            "cobweb" => special::WEB,
            "sweet_berry_bush" => special::BERRIES,
            "powder_snow" => special::POWDER_SNOW,
            _ if block_in_tag(s, "climbable") => special::CLIMB,
            _ => 0,
        })
        .collect()
});

/// Blocks that do something to those who touch them or notice it.
pub(crate) static SPECIAL: LazyLock<Vec<bool>> = LazyLock::new(|| {
    use crate::redstone::signal::{Kind, facts};
    use gourd_data::block::*;
    (0..gourd_data::state_count() as State)
        .map(|s| {
            let i = info(s);
            i.fluid_kind() != 0
                || TRAITS[s as usize] != 0
                || block_in_tag(s, "fall_damage_resetting")
                || matches!(i.block, FIRE | SOUL_FIRE | CAMPFIRE | SOUL_CAMPFIRE | CACTUS | MAGMA_BLOCK | NETHER_PORTAL | END_PORTAL | END_GATEWAY)
                || matches!(facts(s).kind, Kind::Plate | Kind::Button | Kind::DetectorRail | Kind::Tripwire)
        })
        .collect()
});
/// What a body touches or stands on, a bit more than its box.
fn reach(b: &Aabb) -> (BlockPos, BlockPos) {
    let lo = [b.min[0] - 0.01, b.min[1] - 0.2, b.min[2] - 0.01].map(floor);
    let hi = b.max.map(|c| floor(c + 0.01));
    (lo.into(), hi.into())
}
/// Looks whether a body touches anything but air and ordinary blocks and remembers it if not. That is so for nearly all
/// mobs, and everything that asks for special blocks around them can take it from there.
pub fn look_around(w: &World, b: &mut Body) -> bool {
    if is_plain(w, b) {
        return true;
    }
    let area = body_box(b);
    let (lo, hi) = reach(&area);
    let plain = (lo.0..=hi.0).all(|x| {
        (lo.2..=hi.2).all(|z| {
            let Some(c) = w.chunk_at((x, 0, z)) else { return true };
            (lo.1..=hi.1).all(|y| !SPECIAL[c.get(x, y, z) as usize])
        })
    });
    let plain = plain && !chokes(w, b);
    b.plain = plain.then(|| (area, w.altered.now()));
    plain
}
/// Is its head inside of a block?
pub fn chokes(w: &World, b: &Body) -> bool {
    b.kind != gourd_data::entity::VEX && smothers(w, b.eye(), b.ty().width * b.scale)
}
/// Is a head with its eyes at `eye` inside of a block? Half of it is enough.
pub fn smothers(w: &World, eye: Vec3, width: f64) -> bool {
    let r = width * 0.4;
    let (lo, hi) = ([eye[0] - r, eye[2] - r], [eye[0] + r, eye[2] + r]);
    let y = floor(eye[1]);
    let inside = |x: i32, z: i32| {
        let i = info(w.get((x, y, z)));
        let at = [x as f64, y as f64, z as f64];
        let hit = |b: &Aabb| {
            let clear = |axis: usize, lo: f64, hi: f64| at[axis] + b.max[axis] <= lo || at[axis] + b.min[axis] >= hi;
            !clear(0, lo[0], hi[0]) && !clear(1, eye[1] - 5e-7, eye[1] + 5e-7) && !clear(2, lo[1], hi[1])
        };
        i.is(flag::SUFFOCATING) && shape(i.collision).iter().any(hit)
    };
    (floor(lo[0])..=floor(hi[0])).any(|x| (floor(lo[1])..=floor(hi[1])).any(|z| inside(x, z)))
}
/// Is it known that there is nothing special around a body, and that its head is free?
pub fn is_plain(w: &World, b: &Body) -> bool {
    let Some((area, then)) = &b.plain else { return false };
    let (lo, hi) = reach(area);
    *area == body_box(b) && w.altered.same(*then, lo, hi)
}

/// What surrounds a body.
#[derive(Clone, Copy, Debug, Default)]
pub struct Medium {
    /// How deep the feet are in water and lava, in blocks.
    pub water: f64,
    pub lava: f64,
    /// Unit vector of the current, zero in still fluids.
    pub flow: Vec3,
    pub climb: bool,
    /// Movement is multiplied by this inside cobwebs, berry bushes and powder snow.
    pub stuck: Option<Vec3>,
}

/// Surface height of a fluid inside its block, 0 when there is none of this kind.
fn fluid_height(w: &World, p: BlockPos, kind: u8) -> f64 {
    let i = info(w.get(p));
    match i.fluid_kind() {
        k if k != kind => 0.0,
        _ if info(w.get((p.0, p.1 + 1, p.2))).fluid_kind() == kind => 1.0,
        _ => i.fluid_amount() as f64 / 9.0,
    }
}
/// Direction a fluid block pushes in.
pub fn fluid_flow(w: &World, p: BlockPos) -> Vec3 {
    let i = info(w.get(p));
    let kind = i.fluid_kind();
    if kind == 0 {
        return [0.0; 3];
    }
    let own = i.fluid_amount() as f64 / 9.0;
    let mut f = [0.0; 3];
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let n = info(w.get((p.0 + dx, p.1, p.2 + dz)));
        let mut fall = 0.0;
        if n.fluid_kind() == kind {
            fall = own - n.fluid_amount() as f64 / 9.0;
        } else if n.fluid_kind() == 0 && !n.is(flag::SOLID) {
            let below = info(w.get((p.0 + dx, p.1 - 1, p.2 + dz)));
            if below.fluid_kind() == kind {
                fall = own - (below.fluid_amount() as f64 / 9.0 - 8.0 / 9.0);
            }
        }
        f[0] += dx as f64 * fall;
        f[2] += dz as f64 * fall;
    }
    normalize(f)
}
pub fn normalize(v: Vec3) -> Vec3 {
    let l = length(v);
    if l < 1e-6 { [0.0; 3] } else { v.map(|c| c / l) }
}
pub fn length(v: Vec3) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

pub fn medium(w: &World, b: &Body) -> Medium {
    if is_plain(w, b) {
        return Medium::default();
    }
    let a = body_box(b);
    let (lo, hi) = (a.min.map(|c| floor(c + 1e-3)), a.max.map(|c| floor(c - 1e-3)));
    let mut m = Medium::default();
    let feet = b.block_pos();
    for x in lo[0]..=hi[0] {
        for z in lo[2]..=hi[2] {
            let Some(c) = w.chunk_at((x, 0, z)) else { continue };
            for y in lo[1]..=hi[1] {
                let s = c.get(x, y, z);
                if s == 0 {
                    continue;
                }
                let kind = info(s).fluid_kind();
                if kind != 0 {
                    let depth = y as f64 + fluid_height(w, (x, y, z), kind) - a.min[1];
                    if depth > 0.0 {
                        let d = if kind == 1 { &mut m.water } else { &mut m.lava };
                        *d = d.max(depth);
                        let f = fluid_flow(w, (x, y, z));
                        (0..3).for_each(|i| m.flow[i] += f[i]);
                    }
                }
                match TRAITS[s as usize] {
                    special::CLIMB if (x, y, z) == feet => m.climb = true,
                    special::WEB => m.stuck = Some([0.25, 0.05, 0.25]),
                    special::BERRIES => m.stuck = Some([0.8, 0.75, 0.8]),
                    special::POWDER_SNOW => m.stuck = Some([0.9, 1.5, 0.9]),
                    _ => {}
                }
            }
        }
    }
    m.flow = normalize(m.flow);
    m
}

/// How a living thing wants to move this tick.
#[derive(Clone, Copy, Debug)]
pub struct Travel {
    /// Direction times speed attribute; 0.23 is a walking zombie.
    pub input: Vec3,
    /// Acceleration in the air per unit of input.
    pub air: f64,
    pub jump: Option<f64>,
    pub gravity: f64,
    pub step: f64,
    /// Climb up any wall like spiders.
    pub climbs: bool,
}
impl Default for Travel {
    fn default() -> Self {
        Self { input: [0.0; 3], air: 0.02, jump: None, gravity: 0.08, step: 0.6, climbs: false }
    }
}

/// Walking, falling, swimming and climbing with vanilla friction for one tick.
pub fn travel(w: &World, b: &mut Body, m: &Medium, t: Travel) -> Hit {
    b.vel = b.vel.map(|v| if v.abs() < 0.003 { 0.0 } else { v });
    let push = if m.lava > 0.0 { 0.0023 } else { 0.014 };
    (0..3).for_each(|i| b.vel[i] += m.flow[i] * push);
    let deep = m.water.max(m.lava);
    let below = (floor(b.pos[0]), floor(b.pos[1] - 0.5), floor(b.pos[2]));
    let ground = block_of(w.get(below));
    if let Some(power) = t.jump {
        if deep > 0.4 || deep > 0.0 && !b.on_ground {
            b.vel[1] += 0.04;
        } else if b.on_ground {
            b.vel[1] = power * ground.jump.min(block_of(w.get(b.block_pos())).jump) as f64;
        }
    }
    let friction = if b.on_ground { ground.friction as f64 } else { 1.0 };
    let grip = if deep > 0.0 {
        0.02
    } else if b.on_ground {
        // input is already scaled by the speed attribute once
        length(t.input).max(1e-9) * if friction > 0.6 { 0.216 / friction.powi(3) } else { 1.0 }
    } else {
        t.air
    };
    (0..3).for_each(|i| b.vel[i] += t.input[i] * grip);
    if m.climb {
        b.vel = [b.vel[0].clamp(-0.15, 0.15), b.vel[1].max(-0.15), b.vel[2].clamp(-0.15, 0.15)];
    }
    if let Some(s) = m.stuck {
        (0..3).for_each(|i| b.vel[i] *= s[i]);
    }
    let y = b.pos[1];
    let hit = move_body(w, b, t.step);
    if deep > 0.0 || m.climb || m.stuck.is_some() {
        b.fall_distance = 0.0;
    }
    if m.stuck.is_some() {
        b.vel = [0.0; 3];
    }
    let wall = hit.x || hit.z;
    if (wall || t.jump.is_some()) && m.climb || wall && t.climbs {
        b.vel[1] = 0.2;
    }
    if deep > 0.0 {
        let (side, up, sink) = if m.water > 0.0 { (0.8, 0.8, t.gravity / 16.0) } else { (0.5, 0.5, t.gravity / 4.0) };
        b.vel = [b.vel[0] * side, b.vel[1] * up - sink, b.vel[2] * side];
        if wall {
            // hop out at the shore
            let a = body_box(b);
            let lift = |v: Vec3| Aabb { min: std::array::from_fn(|i| a.min[i] + v[i]), max: std::array::from_fn(|i| a.max[i] + v[i]) };
            if is_free(w, lift([b.vel[0], b.vel[1] + 0.6 - b.pos[1] + y, b.vel[2]])) {
                b.vel[1] = 0.3;
            }
        }
    } else {
        let f = friction * 0.91;
        b.vel = [b.vel[0] * f, (b.vel[1] - t.gravity) * 0.98, b.vel[2] * f];
    }
    let inside = block_of(w.get(b.block_pos())).speed;
    let slow = if inside != 1.0 {
        inside
    } else if b.on_ground {
        ground.speed
    } else {
        1.0
    };
    b.vel[0] *= slow as f64;
    b.vel[2] *= slow as f64;
    hit
}

/// Can one point see another, with no solid block in between?
pub fn clear(w: &World, from: Vec3, to: Vec3) -> bool {
    cast(w, from, std::array::from_fn(|i| to[i] - from[i]), |s| info(s).collision).is_none()
}
/// First block whose outline a ray hits: (block, face, point). `dir` includes the length.
pub fn raycast(w: &World, from: Vec3, dir: Vec3) -> Option<(BlockPos, usize, Vec3)> {
    cast(w, from, dir, |s| info(s).outline)
}
/// Like [`raycast`], for what projectiles and explosions can't pass.
pub fn raycast_solid(w: &World, from: Vec3, dir: Vec3) -> Option<(BlockPos, usize, Vec3)> {
    cast(w, from, dir, |s| info(s).collision)
}
/// Like [`raycast`], with a choice of which shape to test.
pub fn cast(w: &World, from: Vec3, dir: Vec3, shape_of: impl Fn(State) -> u16) -> Option<(BlockPos, usize, Vec3)> {
    cast_in(&w.view(), from, dir, shape_of)
}
/// Like [`cast`], for many rays near each other.
pub fn cast_in(w: &View, from: Vec3, dir: Vec3, shape_of: impl Fn(State) -> u16) -> Option<(BlockPos, usize, Vec3)> {
    let mut cell = from.map(floor);
    let len = (dir[0].powi(2) + dir[1].powi(2) + dir[2].powi(2)).sqrt();
    if len == 0.0 {
        return None;
    }
    for _ in 0..(len * 3.0) as usize + 4 {
        let p = (cell[0], cell[1], cell[2]);
        let mut best: Option<(f64, usize)> = None;
        for s in shape(shape_of(w.get(p))) {
            let (mut enter, mut exit, mut face) = (0.0f64, 1.0f64, 0);
            for i in 0..3 {
                let (lo, hi) = (s.min[i] + cell[i] as f64 - from[i], s.max[i] + cell[i] as f64 - from[i]);
                if dir[i] == 0.0 {
                    if lo > 0.0 || hi < 0.0 {
                        exit = -1.0;
                    }
                    continue;
                }
                let (a, b) = (lo / dir[i], hi / dir[i]);
                if a.min(b) > enter {
                    enter = a.min(b);
                    // faces: down up north south west east
                    face = [4, 0, 2][i] + (dir[i] < 0.0) as usize;
                }
                exit = exit.min(a.max(b));
            }
            if enter <= exit && best.is_none_or(|b| enter < b.0) {
                best = Some((enter, face));
            }
        }
        if let Some((t, face)) = best {
            return Some((p, face, std::array::from_fn(|i| from[i] + dir[i] * t)));
        }
        // step to the next cell
        let (t, axis) = (0..3)
            .filter(|&i| dir[i] != 0.0)
            .map(|i| ((cell[i] as f64 + (dir[i] > 0.0) as i32 as f64 - from[i]) / dir[i], i))
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        if t > 1.0 {
            return None;
        }
        cell[axis] += if dir[axis] > 0.0 { 1 } else { -1 };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{entity, state};
    use gourd_world::{Dim, Flat, Generator};

    fn world() -> World {
        let mut w = World::new(Dim::Overworld);
        for p in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
            w.chunks.insert(p, Flat.generate(Dim::Overworld, p));
        }
        w
    }
    #[test]
    fn falls_walks_and_steps() {
        let mut w = world();
        let mut b = Body::new(entity::ZOMBIE, Dim::Overworld, [2.5, -55.0, 2.5]);
        for _ in 0..40 {
            b.vel[1] -= 0.08;
            move_body(&w, &mut b, 0.6);
        }
        assert!(b.on_ground && b.pos[1] == -60.0, "{:?}", b.pos);
        w.set_raw((4, -60, 2), state::STONE_SLAB);
        w.set_raw((6, -60, 2), state::STONE);
        for _ in 0..60 {
            b.vel = [0.1, -0.08, 0.0];
            move_body(&w, &mut b, 0.6);
        }
        assert!((b.pos[0] - 5.7).abs() < 1e-6 && b.pos[1] == -60.0, "{:?}", b.pos);
    }
    #[test]
    fn swims_climbs_and_sticks() {
        let mut w = world();
        for x in 1..=3 {
            for z in 1..=3 {
                (0..3).for_each(|y| _ = w.set_raw((x, -60 + y, z), state::WATER));
            }
        }
        let mut b = Body::new(entity::ZOMBIE, Dim::Overworld, [2.5, -60.0, 2.5]);
        let mut run = |w: &World, ticks: u32, t: Travel| {
            for _ in 0..ticks {
                let m = medium(w, &b);
                travel(w, &mut b, &m, t);
            }
            b.pos
        };
        let up = run(&w, 60, Travel { jump: Some(0.42), ..Travel::default() });
        assert!(up[1] > -58.0, "floats: {up:?}");
        for x in 1..=3 {
            for z in 1..=3 {
                (0..3).for_each(|y| _ = w.set_raw((x, -60 + y, z), 0));
            }
        }
        run(&w, 60, Travel::default());
        let to = run(&w, 40, Travel { input: [0.23, 0.0, 0.0], ..Travel::default() });
        // 2.3 blocks per second, as measured in vanilla
        assert!((to[0] - up[0] - 4.4).abs() < 0.4, "walks: {to:?}");
        w.set_raw((floor(to[0]), -60, 2), state::COBWEB);
        let stuck = run(&w, 40, Travel { input: [0.0, 0.0, 0.23], ..Travel::default() });
        assert!(stuck[2] - to[2] < 0.6, "webbed: {stuck:?}");
    }
    #[test]
    fn rays() {
        let w = world();
        let (p, face, at) = raycast(&w, [1.5, -58.0, 1.5], [0.0, -5.0, 0.0]).unwrap();
        assert_eq!((p, face), ((1, -61, 1), 1));
        assert!((at[1] + 60.0).abs() < 1e-9);
        assert!(raycast(&w, [1.5, -58.0, 1.5], [3.0, 0.0, 3.0]).is_none());
    }
}
