//! Moving boxes through the world. Shared by items, mobs and projectiles.
use crate::entity::{Body, Vec3};
use crate::world::World;
use gourd_data::{Aabb, info, shape};

/// Which axes were stopped by a collision.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hit {
    pub x: bool,
    pub y: bool,
    pub z: bool,
}

pub fn body_box(b: &Body) -> Aabb {
    let (w, h) = (b.ty().width / 2.0, b.ty().height);
    Aabb { min: [b.pos[0] - w, b.pos[1], b.pos[2] - w], max: [b.pos[0] + w, b.pos[1] + h, b.pos[2] + w] }
}
/// Collision boxes of blocks touching `area`, in world coordinates. Unloaded chunks are empty.
pub fn block_boxes(w: &World, area: Aabb) -> Vec<Aabb> {
    let lo = area.min.map(|c| (c - 1e-7).floor() as i32);
    let hi = area.max.map(|c| (c + 1e-7).floor() as i32);
    let mut out = vec![];
    for x in lo[0]..=hi[0] {
        for z in lo[2]..=hi[2] {
            // one lower, for shapes taller than a block such as fences
            for y in lo[1] - 1..=hi[1] {
                let state = info(w.get((x, y, z)));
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

fn clip(boxes: &[Aabb], b: &mut Aabb, axis: usize, mut d: f64) -> f64 {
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
pub fn move_body(w: &World, b: &mut Body, step: f64) -> Hit {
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

/// First block whose outline a ray hits: (block, face, point). `dir` includes the length.
pub fn raycast(w: &World, from: Vec3, dir: Vec3) -> Option<(gourd_world::BlockPos, usize, Vec3)> {
    raycast_shapes(w, from, dir, |i| i.outline)
}
/// Like [`raycast`], for what projectiles and explosions can't pass.
pub fn raycast_solid(w: &World, from: Vec3, dir: Vec3) -> Option<(gourd_world::BlockPos, usize, Vec3)> {
    raycast_shapes(w, from, dir, |i| i.collision)
}
fn raycast_shapes(
    w: &World,
    from: Vec3,
    dir: Vec3,
    shape_of: impl Fn(&gourd_data::StateInfo) -> u16,
) -> Option<(gourd_world::BlockPos, usize, Vec3)> {
    let mut cell = from.map(|c| c.floor() as i32);
    let len = (dir[0].powi(2) + dir[1].powi(2) + dir[2].powi(2)).sqrt();
    if len == 0.0 {
        return None;
    }
    for _ in 0..(len * 3.0) as usize + 4 {
        let p = (cell[0], cell[1], cell[2]);
        let mut best: Option<(f64, usize)> = None;
        for s in shape(shape_of(info(w.get(p)))) {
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
    fn rays() {
        let w = world();
        let (p, face, at) = raycast(&w, [1.5, -58.0, 1.5], [0.0, -5.0, 0.0]).unwrap();
        assert_eq!((p, face), ((1, -61, 1), 1));
        assert!((at[1] + 60.0).abs() < 1e-9);
        assert!(raycast(&w, [1.5, -58.0, 1.5], [3.0, 0.0, 3.0]).is_none());
    }
}
