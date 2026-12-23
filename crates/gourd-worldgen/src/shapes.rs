//! Bigger single features: boulders, lakes, dungeons, icebergs, mushrooms, fungi, chorus.
use crate::blocks::{Pick, Set, Test};
use crate::data::state_of;
use crate::features::{Made, make};
use crate::placement::Loader;
use crate::providers::IntP;
use crate::region::*;
use crate::rng::Rng;
use gourd_data::{State, block_entity, block_in_tag, flag, info, state, with};
use gourd_protocol::Nbt;
use gourd_world::BlockPos;
use gourd_world::chunk::BlockEntity;
use serde_json::Value;

pub fn parse(j: &Value, l: &Loader) -> Made {
    let pick = |k: &str| Pick::parse(&j[k], l.heights);
    let test = |k: &str| Test::parse(&j[k], l.heights);
    let int = |k: &str| IntP::parse(&j[k]);
    match j["type"].as_str()? {
        "random_neighbor_spread" => {
            let (block, near, free) = (pick("block")?, Set::parse(&j["accepted_neighbors"])?, test("can_replace")?);
            let (attempts, xz, y) = (int("attempts")?, int("xz_offset")?, int("y_offset")?);
            make(move |w, r, p| {
                let s = block.get(w, r, p);
                w.set(p, s);
                for _ in 0..attempts.get(r) {
                    let (dx, dy, dz) = (xz.get(r), y.get(r), xz.get(r));
                    let q = add(p, dx, dy, dz);
                    if free.check(w, q) && (0..6).filter(|d| near.has(w.get(step(q, *d, 1)))).count() == 1 {
                        let s = block.get(w, r, q);
                        w.set(q, s);
                    }
                }
                true
            })
        }
        "block_blob" => {
            let (block, on) = (state_of(&j["state"])?, test("can_place_on")?);
            make(move |w, r, mut p| {
                while p.1 > w.min + 3 && !on.check(w, below(p)) {
                    p.1 -= 1;
                }
                if p.1 <= w.min + 3 {
                    return false;
                }
                for _ in 0..3 {
                    let (rx, ry, rz) = (r.int(2), r.int(2), r.int(2));
                    let size = (rx + ry + rz) as f32 * 0.333 + 0.5;
                    for x in -rx..=rx {
                        for y in -ry..=ry {
                            for z in -rz..=rz {
                                if (x * x + y * y + z * z) as f32 <= size * size {
                                    w.set(add(p, x, y, z), block);
                                }
                            }
                        }
                    }
                    let (x, y, z) = (r.int(2) - 1, -r.int(2), r.int(2) - 1);
                    p = add(p, x, y, z);
                }
                true
            })
        }
        "blue_ice" => make(blue_ice),
        "chorus_plant" => make(|w, r, p| {
            if !w.is_air(p) || !w.tag(below(p), "supports_chorus_plant") {
                return false;
            }
            connect_chorus(w, p);
            grow_chorus(w, r, p, p, 0);
            true
        }),
        "spike" => {
            let (block, on, free) = (state_of(&j["state"])?, test("can_place_on")?, test("can_replace")?);
            make(move |w, r, p| ice_spike(block, &on, &free, w, r, p))
        }
        "lake" => Some(std::sync::Arc::new(Lake {
            fluid: pick("fluid")?,
            barrier: pick("barrier")?,
            allowed: test("can_place_feature")?,
            opens: test("can_replace_with_air_or_fluid")?,
            walls: test("can_replace_with_barrier")?,
        })),
        "monster_room" => make(dungeon),
        "iceberg" => {
            let block = state_of(&j["state"])?;
            make(move |w, r, p| iceberg(block, w, r, p))
        }
        "delta_feature" => {
            let (fluid, rim, size, rim_size) = (state_of(&j["contents"])?, state_of(&j["rim"])?, int("size")?, int("rim_size")?);
            make(move |w, r, p| delta(fluid, rim, &size, &rim_size, w, r, p))
        }
        "huge_fungus" => {
            let f = Fungus {
                base: state_of(&j["valid_base_block"])?,
                stem: state_of(&j["stem_state"])?,
                hat: state_of(&j["hat_state"])?,
                decor: state_of(&j["decor_state"])?,
                free: test("replaceable_blocks")?,
            };
            Some(std::sync::Arc::new(f))
        }
        t @ ("huge_brown_mushroom" | "huge_red_mushroom") => {
            let red = t == "huge_red_mushroom";
            let (cap, stem, on) = (pick("cap_provider")?, pick("stem_provider")?, test("can_place_on")?);
            let radius = j["foliage_radius"].as_i64().unwrap_or(2) as i32;
            make(move |w, r, p| mushroom(red, radius, &cap, &stem, &on, w, r, p))
        }
        _ => None,
    }
}

fn blue_ice(w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let water = info(state::WATER).block;
    if p.1 > w.heights.sea - 1
        || !w.is(p, water) && !w.is(below(p), water)
        || !(1..6).any(|d| w.get(step(p, d, 1)) == state::PACKED_ICE)
    {
        return false;
    }
    w.set(p, state::BLUE_ICE);
    for _ in 0..200 {
        let y = r.int(5) - r.int(6);
        let n = if y < 2 { 3 + y / 2 } else { 3 };
        if n < 1 {
            continue;
        }
        let x = r.int(n) - r.int(n);
        let q = add(p, x, y, r.int(n) - r.int(n));
        let old = w.get(q);
        let icy = info(old).is(flag::AIR) || info(old).block == water || old == state::PACKED_ICE || old == state::ICE;
        if icy && (0..6).any(|d| w.get(step(q, d, 1)) == state::BLUE_ICE) {
            w.set(q, state::BLUE_ICE);
        }
    }
    true
}

fn connect_chorus(w: &mut Region, p: BlockPos) {
    let (plant, flower) = (info(state::CHORUS_PLANT).block, info(state::CHORUS_FLOWER).block);
    let s = (0..6).fold(state::CHORUS_PLANT, |s, d| {
        let n = w.get(step(p, d, 1));
        let b = info(n).block;
        let on = b == plant || b == flower || d == DOWN && block_in_tag(n, "supports_chorus_plant");
        with(s, NAMES[d], if on { "true" } else { "false" })
    });
    w.set(p, s);
}

fn grow_chorus(w: &mut Region, r: &mut Rng, p: BlockPos, start: BlockPos, depth: i32) {
    let open = |w: &Region, p: BlockPos, except: Option<Dir>| HORIZONTAL.iter().all(|d| Some(*d) == except || w.is_air(step(p, *d, 1)));
    let height = r.int(4) + 1 + (depth == 0) as i32;
    for i in 1..=height {
        let q = add(p, 0, i, 0);
        if !open(w, q, None) {
            return;
        }
        connect_chorus(w, q);
        connect_chorus(w, below(q));
    }
    let top = add(p, 0, height, 0);
    let mut branched = false;
    if depth < 4 {
        for _ in 0..r.int(4) + (depth == 0) as i32 {
            let d = random_horizontal(r);
            let q = step(top, d, 1);
            if (q.0 - start.0).abs() < 8
                && (q.2 - start.2).abs() < 8
                && w.is_air(q)
                && w.is_air(below(q))
                && open(w, q, Some(d ^ 1))
            {
                branched = true;
                connect_chorus(w, q);
                connect_chorus(w, top);
                grow_chorus(w, r, q, start, depth + 1);
            }
        }
    }
    if !branched {
        w.set(top, with(state::CHORUS_FLOWER, "age", "5"));
    }
}

fn ice_spike(block: State, on: &Test, free: &Test, w: &mut Region, r: &mut Rng, mut p: BlockPos) -> bool {
    while w.is_air(p) && p.1 > w.min + 2 {
        p.1 -= 1;
    }
    if !on.check(w, p) {
        return false;
    }
    p.1 += r.int(4);
    let height = r.int(4) + 7;
    let width = height / 4 + r.int(2);
    if width > 1 && r.int(60) == 0 {
        p.1 += 10 + r.int(30);
    }
    let put = |w: &mut Region, q: BlockPos| {
        if w.is_air(q) || free.check(w, q) {
            w.set(q, block);
        }
    };
    for y in 0..height {
        let scale = (1.0 - y as f32 / height as f32) * width as f32;
        let n = scale.ceil() as i32;
        for x in -n..=n {
            for z in -n..=n {
                let (dx, dz) = (x.abs() as f32 - 0.25, z.abs() as f32 - 0.25);
                if (x != 0 || z != 0) && dx * dx + dz * dz > scale * scale {
                    continue;
                }
                if (x.abs() == n || z.abs() == n) && r.float() > 0.75 {
                    continue;
                }
                put(w, add(p, x, y, z));
                if y != 0 && n > 1 {
                    put(w, add(p, x, -y, z));
                }
            }
        }
    }
    let n = (width - 1).clamp(0, 1);
    for x in -n..=n {
        for z in -n..=n {
            let mut q = add(p, x, -1, z);
            let mut run = if x.abs() == 1 && z.abs() == 1 { r.int(5) } else { 50 };
            while q.1 > 50 {
                if !w.is_air(q) && !free.check(w, q) && w.get(q) != block {
                    break;
                }
                w.set(q, block);
                q.1 -= 1;
                run -= 1;
                if run <= 0 {
                    q.1 -= r.int(5) + 1;
                    run = r.int(5);
                }
            }
        }
    }
    true
}

struct Lake {
    fluid: Pick,
    barrier: Pick,
    allowed: Test,
    opens: Test,
    walls: Test,
}

impl crate::features::Feature for Lake {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        if p.1 <= w.min + 4 {
            return false;
        }
        let p = add(p, -8, -4, -8);
        let mut grid = vec![false; 2048];
        let at = |x: i32, y: i32, z: i32| ((x * 16 + z) * 8 + y) as usize;
        for _ in 0..r.int(4) + 4 {
            let mut size = |n: f64, least: f64| r.double() * n + least;
            let (sx, sy, sz) = (size(6.0, 3.0), size(4.0, 2.0), size(6.0, 3.0));
            let cx = r.double() * (16.0 - sx - 2.0) + 1.0 + sx / 2.0;
            let cy = r.double() * (8.0 - sy - 4.0) + 2.0 + sy / 2.0;
            let cz = r.double() * (16.0 - sz - 2.0) + 1.0 + sz / 2.0;
            for x in 1..15 {
                for z in 1..15 {
                    for y in 1..7 {
                        let d = |v: i32, c: f64, s: f64| ((v as f64 - c) / (s / 2.0)).powi(2);
                        if d(x, cx, sx) + d(y, cy, sy) + d(z, cz, sz) < 1.0 {
                            grid[at(x, y, z)] = true;
                        }
                    }
                }
            }
        }
        let cells = || (0..16).flat_map(|x| (0..16).flat_map(move |z| (0..8).map(move |y| (x, y, z))));
        let shell = |x: i32, y: i32, z: i32| {
            !grid[at(x, y, z)]
                && STEP.iter().any(|s| {
                    let (x, y, z) = (x + s.0, y + s.1, z + s.2);
                    (0..16).contains(&x) && (0..16).contains(&z) && (0..8).contains(&y) && grid[at(x, y, z)]
                })
        };
        let fluid = self.fluid.get(w, r, p);
        for (x, y, z) in cells().filter(|c| shell(c.0, c.1, c.2)) {
            let q = add(p, x, y, z);
            let s = w.get(q);
            let liquid = matches!(gourd_data::block_of(s).name, "water" | "lava");
            if y >= 4 && liquid || y < 4 && !info(s).is(flag::SOLID) && s != fluid || !self.allowed.check(w, q) {
                return false;
            }
        }
        for (x, y, z) in cells().filter(|c| grid[at(c.0, c.1, c.2)]) {
            let q = add(p, x, y, z);
            if self.opens.check(w, q) {
                w.set(q, if y >= 4 { state::CAVE_AIR } else { fluid });
            }
        }
        let barrier = self.barrier.get(w, r, p);
        if !info(barrier).is(flag::AIR) {
            for (x, y, z) in cells().filter(|c| shell(c.0, c.1, c.2)) {
                let q = add(p, x, y, z);
                if (y < 4 || r.int(2) != 0) && info(w.get(q)).is(flag::SOLID) && self.walls.check(w, q) {
                    w.set(q, barrier);
                }
            }
        }
        if info(fluid).fluid_kind() == 1 {
            for i in 0..256 {
                let q = add(p, i >> 4, 4, i & 15);
                if w.cold(q) && w.water_source(q) && self.opens.check(w, q) {
                    w.set(q, state::ICE);
                }
            }
        }
        true
    }
}

fn dungeon(w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let solid = |w: &Region, q: BlockPos| info(w.get(q)).is(flag::SOLID);
    let rx = r.int(2) + 2;
    let rz = r.int(2) + 2;
    let mut holes = 0;
    for x in -rx - 1..=rx + 1 {
        for y in -1..=4 {
            for z in -rz - 1..=rz + 1 {
                let q = add(p, x, y, z);
                if (y == -1 || y == 4) && !solid(w, q) {
                    return false;
                }
                if y == 0 && (x.abs() == rx + 1 || z.abs() == rz + 1) && w.is_air(q) && w.is_air(above(q)) {
                    holes += 1;
                }
            }
        }
    }
    if !(1..=5).contains(&holes) {
        return false;
    }
    let (chest, spawner) = (info(state::CHEST).block, info(state::SPAWNER).block);
    let put = |w: &mut Region, q: BlockPos, s: State| !w.tag(q, "features_cannot_replace") && w.set(q, s);
    for x in -rx - 1..=rx + 1 {
        for y in (-1..=3).rev() {
            for z in -rz - 1..=rz + 1 {
                let q = add(p, x, y, z);
                let old = info(w.get(q));
                if x.abs() == rx + 1 || y == -1 || z.abs() == rz + 1 {
                    if q.1 >= w.min && !solid(w, below(q)) {
                        w.set(q, state::CAVE_AIR);
                    } else if old.is(flag::SOLID) && old.block != chest {
                        let mossy = y == -1 && r.int(4) != 0;
                        put(w, q, if mossy { state::MOSSY_COBBLESTONE } else { state::COBBLESTONE });
                    }
                } else if old.block != chest && old.block != spawner {
                    put(w, q, state::CAVE_AIR);
                }
            }
        }
    }
    for _ in 0..2 {
        for _ in 0..3 {
            let x = p.0 + r.int(rx * 2 + 1) - rx;
            let q = (x, p.1, p.2 + r.int(rz * 2 + 1) - rz);
            if !w.is_air(q) {
                continue;
            }
            let walls: Vec<Dir> = HORIZONTAL.into_iter().filter(|d| solid(w, step(q, *d, 1))).collect();
            if let [wall] = walls[..] {
                if put(w, q, with(state::CHEST, "facing", NAMES[wall ^ 1])) {
                    let mut be = BlockEntity::new(block_entity::CHEST, 27);
                    let seed = r.long();
                    be.nbt = Nbt::Compound(vec![
                        ("LootTable".into(), Nbt::String("minecraft:chests/simple_dungeon".into())),
                        ("LootTableSeed".into(), Nbt::Long(seed)),
                    ]);
                    w.set_entity(q, be);
                }
                break;
            }
        }
    }
    if put(w, p, state::SPAWNER) {
        let mob = ["skeleton", "zombie", "zombie", "spider"][r.int(4) as usize];
        let mut be = BlockEntity::new(block_entity::MOB_SPAWNER, 0);
        let entity = Nbt::Compound(vec![("id".into(), Nbt::String(format!("minecraft:{mob}")))]);
        let short = |k: &str, v: i16| (k.to_string(), Nbt::Short(v));
        be.nbt = Nbt::Compound(vec![
            ("SpawnData".into(), Nbt::Compound(vec![("entity".into(), entity)])),
            ("SpawnPotentials".into(), Nbt::List(vec![])),
            short("Delay", 20),
            short("MinSpawnDelay", 200),
            short("MaxSpawnDelay", 800),
            short("SpawnCount", 4),
            short("MaxNearbyEntities", 6),
            short("RequiredPlayerRange", 16),
            short("SpawnRange", 4),
        ]);
        w.set_entity(p, be);
    }
    true
}

/// Sizes of an iceberg that all its parts need.
struct Berg {
    p: BlockPos,
    block: State,
    snow: bool,
    angle: f64,
    ellipse: bool,
    a: i32,
    c: i32,
    width: i32,
}

/// Below zero inside the ellipse.
fn in_ellipse(x: i32, z: i32, center: (i32, i32), a: i32, c: i32, angle: f64) -> f64 {
    let (x, z) = ((x - center.0) as f64, (z - center.1) as f64);
    ((x * angle.cos() - z * angle.sin()) / a as f64).powi(2) + ((x * angle.sin() + z * angle.cos()) / c as f64).powi(2) - 1.0
}
fn radius_round(r: &mut Rng, y: i32, height: i32, width: i32) -> i32 {
    let k = 3.5 - r.float();
    let mut scale = (1.0 - (y * y) as f32 / (height as f32 * k)) * width as f32;
    if height > 15 + r.int(5) {
        let y = if y < 3 + r.int(6) { y / 2 } else { y };
        scale = (1.0 - y as f32 / (height as f32 * k * 0.4)) * width as f32;
    }
    (scale / 2.0).ceil() as i32
}
fn radius_steep(r: &mut Rng, y: i32, height: i32, width: i32) -> i32 {
    let k = 1.0 + r.float() / 2.0;
    ((1.0 - y as f32 / (height as f32 * k)) * width as f32 / 2.0).ceil() as i32
}
fn bergy(s: State) -> bool {
    s == state::PACKED_ICE || s == state::SNOW_BLOCK || s == state::BLUE_ICE
}

impl Berg {
    #[allow(clippy::too_many_arguments)]
    fn block(&self, w: &mut Region, r: &mut Rng, height: i32, (x, y, z): BlockPos, radius: i32, a: i32) {
        let dist = if self.ellipse {
            let c = if y > 0 && height - y <= 3 { self.c - 4 + height - y } else { self.c };
            in_ellipse(x, z, (0, 0), a, c, self.angle)
        } else {
            let off = 10.0 * r.float().clamp(0.2, 0.8) / radius as f32;
            off as f64 + (x * x + z * z) as f64 - (radius * radius) as f64
        };
        if dist >= 0.0 {
            return;
        }
        let edge = if self.ellipse { -0.5 } else { (-6 - r.int(3)) as f64 };
        if dist > edge && r.double() > 0.9 {
            return;
        }
        let p = add(self.p, x, y, z);
        let old = w.get(p);
        let water = info(old).block == info(state::WATER).block;
        if !info(old).is(flag::AIR) && !water && old != state::SNOW_BLOCK && old != state::ICE {
            return;
        }
        let chance = !self.ellipse || r.double() > 0.05;
        let part = if self.ellipse { 3 } else { 2 };
        let snowy = self.snow && !water && (height - y) as f64 <= r.int((height / part).max(1)) as f64 + height as f64 * 0.6 && chance;
        w.set(p, if snowy { state::SNOW_BLOCK } else { self.block });
    }
    fn smooth(&self, w: &mut Region, height: i32, a: i32) {
        for x in -a..=a {
            for z in -a..=a {
                for y in 0..=height {
                    let p = add(self.p, x, y, z);
                    let s = w.get(p);
                    let ice = bergy(s);
                    if !ice && info(s).block != info(state::SNOW).block {
                        continue;
                    }
                    if w.is_air(below(p)) {
                        w.set(p, state::AIR);
                        w.set(above(p), state::AIR);
                    } else if ice && HORIZONTAL.iter().filter(|d| !bergy(w.get(step(p, **d, 1)))).count() >= 3 {
                        w.set(p, state::AIR);
                    }
                }
            }
        }
    }
    fn cut(&self, w: &mut Region, r: &mut Rng, height: i32, long: i32) {
        let width = self.width;
        let sx = if r.bool() { -1 } else { 1 };
        let sz = if r.bool() { -1 } else { 1 };
        let offset = |r: &mut Rng| {
            let n = r.int((width / 2 - 2).max(1));
            if r.bool() { width / 2 + 1 - r.int((width - width / 2 - 1).max(1)) } else { n }
        };
        let (mut x, mut z) = (offset(r), offset(r));
        if self.ellipse {
            x = r.int((long - 5).max(1));
            z = x;
        }
        let center = (sx * x, sz * z);
        let angle = if self.ellipse { self.angle + std::f64::consts::FRAC_PI_2 } else { r.double() * 2.0 * std::f64::consts::PI };
        for y in 0..height - 3 {
            let radius = radius_round(r, y, height, width);
            self.carve(w, radius, y, angle, center, long);
        }
        let mut y = -1;
        while y > -height + r.int(5) {
            let radius = radius_steep(r, -y, height, width);
            self.carve(w, radius, y, angle, center, long);
            y -= 1;
        }
    }
    fn carve(&self, w: &mut Region, radius: i32, y: i32, angle: f64, center: (i32, i32), long: i32) {
        let a = radius + 1 + long / 3;
        let c = (radius - 3).min(3) + self.c / 2 - 1;
        for x in -a..a {
            for z in -a..a {
                let p = add(self.p, x, y, z);
                if in_ellipse(x, z, center, a, c, angle) < 0.0 && bergy(w.get(p)) {
                    if y < 0 {
                        w.set(p, state::WATER);
                    } else {
                        w.set(p, state::AIR);
                        if w.is(above(p), info(state::SNOW).block) {
                            w.set(above(p), state::AIR);
                        }
                    }
                }
            }
        }
    }
}

fn iceberg(block: State, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let snow = r.double() > 0.7;
    let angle = r.double() * 2.0 * std::f64::consts::PI;
    let long = 11 - r.int(5);
    let c = 3 + r.int(3);
    let ellipse = r.double() > 0.7;
    let mut over = if ellipse { r.int(6) + 6 } else { r.int(15) + 3 };
    if !ellipse && r.double() > 0.9 {
        over += r.int(19) + 7;
    }
    let under = (over + r.int(11)).min(18);
    let width = (over + r.int(7) - r.int(5)).min(11);
    let a = if ellipse { long } else { 11 };
    let b = Berg { p: (p.0, w.heights.sea, p.2), block, snow, angle, ellipse, a, c, width };
    for x in -a..a {
        for z in -a..a {
            for y in 0..over {
                let radius = if ellipse {
                    ((1.0 - (y * y) as f32 / over as f32) * width as f32 / 2.0).ceil() as i32
                } else {
                    radius_round(r, y, over, width)
                };
                if ellipse || x < radius {
                    b.block(w, r, over, (x, y, z), radius, b.a);
                }
            }
        }
    }
    b.smooth(w, over, if ellipse { long } else { width / 2 });
    for x in -a..a {
        for z in -a..a {
            for y in (1 - under..=-1).rev() {
                let a = if ellipse { (a as f32 * (1.0 - (y * y) as f32 / (under as f32 * 8.0))).ceil() as i32 } else { a };
                let radius = radius_steep(r, -y, under, width);
                if x < radius {
                    b.block(w, r, under, (x, y, z), radius, a);
                }
            }
        }
    }
    if r.double() > if ellipse { 0.1 } else { 0.7 } {
        b.cut(w, r, over, long);
    }
    true
}

fn delta(fluid: State, rim: State, size: &IntP, rim_size: &IntP, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let has_rim = r.double() < 0.9;
    let rx = if has_rim { rim_size.get(r) } else { 0 };
    let rz = if has_rim { rim_size.get(r) } else { 0 };
    let has_rim = rx != 0 && rz != 0;
    let (sx, sz) = (size.get(r), size.get(r));
    let clear = |w: &Region, q: BlockPos| {
        let s = w.get(q);
        info(s).block != info(fluid).block
            && !matches!(
                gourd_data::block_of(s).name,
                "bedrock" | "nether_bricks" | "nether_brick_fence" | "nether_brick_stairs" | "nether_wart" | "chest" | "spawner"
            )
            && (0..6).all(|d| w.is_air(step(q, d, 1)) == (d == UP))
    };
    let mut spots: Vec<BlockPos> = vec![];
    for x in -sx..=sx {
        for z in -sz..=sz {
            if x.abs() + z.abs() <= sx.max(sz) {
                spots.push((x, 0, z));
            }
        }
    }
    // from the middle outwards, as every spot changes what its neighbours see
    spots.sort_by_key(|(x, _, z)| (x.abs() + z.abs(), *x, *z < 0));
    let mut any = false;
    for (x, _, z) in spots {
        let q = add(p, x, 0, z);
        if clear(w, q) {
            if has_rim {
                any = true;
                w.set(q, rim);
            }
            let q = add(q, rx, 0, rz);
            if clear(w, q) {
                any = true;
                w.set(q, fluid);
            }
        }
    }
    any
}

struct Fungus {
    base: State,
    stem: State,
    hat: State,
    decor: State,
    free: Test,
}

impl crate::features::Feature for Fungus {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        if !w.is(below(p), info(self.base).block) {
            return false;
        }
        let mut height = r.range(4, 13);
        if r.int(12) == 0 {
            height *= 2;
        }
        if p.1 + height + 1 >= w.heights.max - w.heights.min + 1 {
            return false;
        }
        let huge = r.float() < 0.06;
        w.set(p, state::AIR);
        let soft = |w: &Region, q: BlockPos| info(w.get(q)).is(flag::REPLACEABLE);
        let n = huge as i32;
        for x in -n..=n {
            for z in -n..=n {
                for y in 0..height {
                    let q = add(p, x, y, z);
                    if (soft(w, q) || self.free.check(w, q)) && (!(huge && x != 0 && z != 0) || r.float() < 0.1) {
                        w.set(q, self.stem);
                    }
                }
            }
        }
        let vines = self.hat == state::NETHER_WART_BLOCK;
        let hat = (r.int(1 + height / 3) + 5).min(height);
        let start = height - hat;
        for y in start..=height {
            let mut n = if y < height - r.int(3) { 2 } else { 1 };
            if hat > 8 && y < start + 4 {
                n = 3;
            }
            n += huge as i32;
            for x in -n..=n {
                for z in -n..=n {
                    let q = add(p, x, y, z);
                    if !soft(w, q) {
                        continue;
                    }
                    let (ex, ez) = (x.abs() == n, z.abs() == n);
                    let inside = !ex && !ez && y != height;
                    if y < start + 3 {
                        if inside {
                            continue;
                        }
                        if w.is(below(q), info(self.hat).block) {
                            w.set(q, self.hat);
                        } else if (r.float() as f64) < 0.15 {
                            w.set(q, self.hat);
                            if vines && r.int(11) == 0 {
                                weeping_vines(w, r, below(q));
                            }
                        }
                        continue;
                    }
                    let (decor, cap, vine) = match (inside, ex && ez) {
                        (true, _) => (0.1, 0.2, 0.1),
                        (_, true) => (0.01, 0.7, 0.083),
                        _ => (5.0e-4, 0.98, 0.07),
                    };
                    if r.float() < decor {
                        w.set(q, self.decor);
                    } else if r.float() < cap {
                        w.set(q, self.hat);
                        if r.float() < if vines { vine } else { 0.0 } {
                            weeping_vines(w, r, below(q));
                        }
                    }
                }
            }
        }
        true
    }
}

fn weeping_vines(w: &mut Region, r: &mut Rng, p: BlockPos) {
    if !w.is_air(p) {
        return;
    }
    let mut length = r.range(1, 5);
    if r.int(7) == 0 {
        length *= 2;
    }
    for i in 0..=length {
        let q = add(p, 0, -i, 0);
        if w.is_air(q) {
            if i == length || !w.is_air(below(q)) {
                let age = r.range(23, 25);
                w.set(q, with(state::WEEPING_VINES, "age", &age.to_string()));
                break;
            }
            w.set(q, state::WEEPING_VINES_PLANT);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn mushroom(red: bool, radius: i32, cap: &Pick, stem: &Pick, on: &Test, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let mut height = r.int(3) + 4;
    if r.int(12) == 0 {
        height *= 2;
    }
    if p.1 < w.min + 1 || p.1 + height + 1 > w.end - 1 || !on.check(w, below(p)) {
        return false;
    }
    let clear = |q: BlockPos| w.is_air(q) || w.tag(q, "leaves");
    for y in 0..=height {
        let n = if red || y <= 3 { 0 } else { radius };
        if !(-n..=n).all(|x| (-n..=n).all(|z| clear(add(p, x, y, z)))) {
            return false;
        }
    }
    let put = |w: &mut Region, q: BlockPos, s: State| {
        if w.is_air(q) || w.tag(q, "replaceable_by_mushrooms") {
            w.set(q, s);
        }
    };
    let sides = |s: State, on: [(&str, bool); 4]| on.iter().fold(s, |s, (k, v)| with(s, k, if *v { "true" } else { "false" }));
    if red {
        for y in height - 3..=height {
            let n = if y < height { radius } else { radius - 1 };
            let c = radius - 2;
            for x in -n..=n {
                for z in -n..=n {
                    if y < height && (x.abs() == n) == (z.abs() == n) {
                        continue;
                    }
                    let s = with(cap.get(w, r, p), "up", if y >= height - 1 { "true" } else { "false" });
                    put(w, add(p, x, y, z), sides(s, [("west", x < -c), ("east", x > c), ("north", z < -c), ("south", z > c)]));
                }
            }
        }
    } else {
        let n = radius;
        for x in -n..=n {
            for z in -n..=n {
                let (ex, ez) = (x.abs() == n, z.abs() == n);
                if ex && ez {
                    continue;
                }
                let s = cap.get(w, r, p);
                let on = [
                    ("west", x == -n || ez && x == 1 - n),
                    ("east", x == n || ez && x == n - 1),
                    ("north", z == -n || ex && z == 1 - n),
                    ("south", z == n || ex && z == n - 1),
                ];
                put(w, add(p, x, height, z), sides(s, on));
            }
        }
    }
    for y in 0..height {
        let s = stem.get(w, r, p);
        put(w, add(p, 0, y, 0), s);
    }
    true
}
