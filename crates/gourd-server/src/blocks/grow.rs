//! Plants and other things that change over time, and bone meal.
use super::family::{Family, family, supports, tagged};
use super::shape::*;
use super::{FACE_NAMES, offset, random, roll, trees};
use crate::entity::EntityId;
use crate::plugins::hooks;
use crate::server::Server;
use crate::world::World;
use gourd_data::{State, block, entity, info, prop, prop_int, prop_on, sound, state, with};
use gourd_protocol::ItemStack;
use gourd_world::{BlockPos, Dim};

fn side() -> usize {
    SIDES[roll(4) as usize]
}
fn air(w: &World, p: BlockPos) -> bool {
    is_air(w.get(p)) && w.in_height(p.1)
}
fn older(s: &mut Server, dim: Dim, p: BlockPos, st: State, by: i32) {
    grown(s, dim, p, set_int(st, "age", prop_int(st, "age") + by));
}
/// A plant gets bigger, unless a plugin minds.
fn grown(s: &mut Server, dim: Dim, p: BlockPos, new: State) -> bool {
    let ok = hooks::grow(s, dim, p, new);
    if ok {
        s.set_block(dim, p, new);
    }
    ok
}
fn last_age(st: State) -> i32 {
    gourd_data::block_of(st).props.iter().find(|q| q.name == "age").map_or(0, |q| q.values.len() as i32 - 1)
}
/// How many blocks of the same kind follow in a direction, at most `max`.
fn run(w: &World, p: BlockPos, st: State, f: usize, max: i32) -> i32 {
    let mut q = p;
    (0..max)
        .take_while(|_| {
            q = offset(q, f);
            same_block(w.get(q), st)
        })
        .count() as i32
}

/// Crops grow better on wet farmland and when neighbouring rows differ. True when it is time for the next stage.
fn crop_grows(w: &World, p: BlockPos, st: State) -> bool {
    let below = offset(p, DOWN);
    let mut speed = 1.0;
    for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
        let ground = w.get((below.0 + x, below.1, below.2 + z));
        let good = if !tagged!(ground, "grows_crops") {
            0.0
        } else if prop_int(ground, "moisture") > 0 {
            3.0
        } else {
            1.0
        };
        speed += if (x, z) == (0, 0) { good } else { good / 4.0 };
    }
    let same = |x: i32, z: i32| same_block(w.get((p.0 + x, p.1, p.2 + z)), st);
    let rows = (same(-1, 0) || same(1, 0)) && (same(0, -1) || same(0, 1));
    if rows || same(-1, -1) || same(1, -1) || same(1, 1) || same(-1, 1) {
        speed /= 2.0;
    }
    roll((25.0f32 / speed) as i32 + 1) == 0
}

pub fn random_tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    let above = offset(p, UP);
    let age = prop_int(st, "age");
    match family(st) {
        Family::Crop => {
            let slow = matches!(info(st).block, block::BEETROOTS | block::TORCHFLOWER_CROP);
            if raw_light(w, p) >= 9 && age < crop_max(st) && !(slow && roll(3) == 0) && crop_grows(w, p, st) {
                grow_crop(s, dim, p, st, 1);
            }
        }
        Family::Stem if raw_light(w, p) >= 9 && crop_grows(w, p, st) => stem(s, dim, p, st),
        Family::PitcherCrop if prop(st, "half") == Some("lower") && age < 4 && crop_grows(w, p, st) => _ = grow_pitcher(s, dim, p, st),
        Family::Sapling if s.light_at(dim, above) >= 9 && roll(7) == 0 => sapling(s, dim, p, st),
        Family::Propagule if prop_on(st, "hanging") => {
            if age < 4 {
                older(s, dim, p, st, 1);
            }
        }
        Family::Propagule if roll(7) == 0 => sapling(s, dim, p, st),
        Family::SweetBerries if age < 3 && roll(5) == 0 && raw_light(w, above) >= 9 => older(s, dim, p, st, 1),
        Family::Cocoa if age < 2 && roll(5) == 0 => older(s, dim, p, st, 1),
        Family::NetherWart if age < 3 && roll(10) == 0 => older(s, dim, p, st, 1),
        Family::BambooSapling if roll(3) == 0 && air(w, above) && raw_light(w, above) >= 9 => {
            grown(s, dim, above, with(state::BAMBOO, "leaves", "small"));
        }
        Family::Bamboo if prop_int(st, "stage") == 0 && roll(3) == 0 && air(w, above) && raw_light(w, above) >= 9 => {
            let height = run(w, p, st, DOWN, 16) + 1;
            if height < 16 {
                bamboo(s, dim, p, st, height);
            }
        }
        Family::Cactus => cactus(s, dim, p, st),
        Family::SugarCane if air(w, above) && run(w, p, st, DOWN, 3) < 2 => {
            if age == 15 {
                if grown(s, dim, above, state::SUGAR_CANE) {
                    s.set_block(dim, p, set_int(st, "age", 0));
                }
            } else {
                older(s, dim, p, st, 1);
            }
        }
        Family::ChorusFlower => chorus(s, dim, p, st),
        Family::Mushroom if roll(25) == 0 => spread_mushroom(s, dim, p, st),
        Family::Vine if s.rules.spread_vines && roll(4) == 0 => vine(s, dim, p, st),
        Family::Vines if age < 25 && random() < if is(st, block::KELP) { 0.14 } else { 0.1 } => _ = lengthen(s, dim, p, st),
        Family::Snowy => spread_grass(s, dim, p, st),
        Family::Nylium if !stays_grassy(w, p) => _ = s.set_block(dim, p, state::NETHERRACK),
        Family::Farmland => farmland(s, dim, p, st),
        Family::BuddingAmethyst if roll(5) == 0 => amethyst(s, dim, p),
        Family::TurtleEgg => turtle_egg(s, dim, p, st),
        Family::Speleothem => dripstone(s, dim, p, st),
        _ if matches!(
            info(st).block,
            block::OPEN_EYEBLOSSOM | block::CLOSED_EYEBLOSSOM | block::POTTED_OPEN_EYEBLOSSOM | block::POTTED_CLOSED_EYEBLOSSOM
        ) =>
        {
            eyeblossom(s, dim, p, st)
        }
        _ => {}
    }
}

fn crop_max(st: State) -> i32 {
    // a grown torchflower is a block of its own
    if is(st, block::TORCHFLOWER_CROP) { 2 } else { last_age(st) }
}
fn grow_crop(s: &mut Server, dim: Dim, p: BlockPos, st: State, by: i32) {
    let age = (prop_int(st, "age") + by).min(crop_max(st));
    let new = if is(st, block::TORCHFLOWER_CROP) && age == 2 { state::TORCHFLOWER } else { set_int(st, "age", age) };
    grown(s, dim, p, new);
}
fn stem(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if prop_int(st, "age") < 7 {
        return older(s, dim, p, st, 1);
    }
    let f = side();
    let (q, w) = (offset(p, f), s.world(dim));
    let ground = w.get(offset(q, DOWN));
    let melon = fruit_of(st) == block::MELON;
    if air(w, q) && if melon { tagged!(ground, "supports_melon_stem_fruit") } else { tagged!(ground, "supports_pumpkin_stem_fruit") } {
        if !grown(s, dim, q, if melon { state::MELON } else { state::PUMPKIN }) {
            return;
        }
        let attached = if melon { state::ATTACHED_MELON_STEM } else { state::ATTACHED_PUMPKIN_STEM };
        s.set_block(dim, p, set_facing(attached, f));
    }
}
/// Pitcher crops become two blocks high at age 3.
fn grow_pitcher(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let (w, age, above) = (s.world(dim), prop_int(st, "age") + 1, offset(p, UP));
    if age > 4 || age >= 3 && !(air(w, above) || same_block(w.get(above), st)) || raw_light(w, p) < 8 {
        return false;
    }
    let new = set_int(st, "age", age);
    if !hooks::grow(s, dim, p, new) {
        return false;
    }
    if age >= 3 {
        // both at once, so neither finds the other missing
        s.world_mut(dim).set_raw(above, with(new, "half", "upper"));
    }
    s.set_block(dim, p, new);
    true
}
fn sapling(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if prop(st, "stage") == Some("0") {
        s.set_block(dim, p, set_int(st, "stage", 1));
    } else {
        trees::grow(s, dim, p, st);
    }
}
fn bamboo(s: &mut Server, dim: Dim, p: BlockPos, st: State, height: i32) {
    if !hooks::grow(s, dim, offset(p, UP), st) {
        return;
    }
    let (w, below, two) = (s.world(dim), offset(p, DOWN), offset(offset(p, DOWN), DOWN));
    let (b, t) = (w.get(below), w.get(two));
    let (stalk, deep) = (is(b, block::BAMBOO), is(t, block::BAMBOO));
    let leafy = stalk && prop(b, "leaves") != Some("none");
    if leafy && deep {
        s.set_block(dim, below, with(b, "leaves", "small"));
        s.set_block(dim, two, with(t, "leaves", "none"));
    }
    let done = height >= 11 && random() < 0.25 || height == 15;
    let new = with(state::BAMBOO, "leaves", if leafy { "large" } else { "small" });
    let new = set_int(new, "age", (prop_int(st, "age") == 1 || deep) as i32);
    s.set_block(dim, offset(p, UP), set_int(new, "stage", done as i32));
}
fn cactus(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let (w, above, age) = (s.world(dim), offset(p, UP), prop_int(st, "age"));
    if !air(w, above) {
        return;
    }
    let height = run(w, p, st, DOWN, 3) + 1;
    if height >= 3 && age == 15 {
        return;
    }
    if age == 8 && can_survive(w, above, state::CACTUS) {
        if random() <= if height >= 3 { 0.25 } else { 0.1 } {
            grown(s, dim, above, state::CACTUS_FLOWER);
        }
    } else if age == 15 {
        if !grown(s, dim, above, state::CACTUS) {
            return;
        }
        s.set_block(dim, p, set_int(st, "age", 0));
        if !can_survive(s.world(dim), above, state::CACTUS) {
            s.schedule_tick(dim, above, 1);
        }
        return;
    }
    if age < 15 {
        older(s, dim, p, st, 1);
    }
}

fn chorus(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let (w, above, age) = (s.world(dim), offset(p, UP), prop_int(st, "age"));
    if !air(w, above) || age >= 5 {
        return;
    }
    let alone = |w: &World, q: BlockPos, except: Option<usize>| SIDES.iter().all(|f| Some(*f) == except || is_air(w.get(offset(q, *f))));
    let below = w.get(offset(p, DOWN));
    let (mut up, mut rooted) = (is_air(below) || tagged!(below, "supports_chorus_flower"), false);
    if family(below) == Family::ChorusPlant {
        let height = 1 + run(w, offset(p, DOWN), below, DOWN, 4);
        rooted = height < 5 && tagged!(w.get((p.0, p.1 - height - 1, p.2)), "supports_chorus_flower");
        up = height < 2 || height <= roll(if rooted { 5 } else { 4 });
    }
    let bloom = |s: &mut Server, q: BlockPos, age: i32| {
        s.set_block(dim, q, set_int(state::CHORUS_FLOWER, "age", age));
        s.level_event(dim, q, 1033, 0, None);
    };
    let mut grown = false;
    if up && alone(w, above, None) && air(w, offset(above, UP)) {
        s.set_block(dim, p, chorus_plant(s.world(dim), p));
        return bloom(s, above, age);
    }
    if age < 4 {
        for _ in 0..roll(4) + rooted as i32 {
            let f = side();
            let (q, w) = (offset(p, f), s.world(dim));
            if air(w, q) && is_air(w.get(offset(q, DOWN))) && alone(w, q, Some(opposite(f))) {
                if !grown {
                    // the stem first, or the new flower would have nothing to hold on to
                    s.set_block(dim, p, chorus_plant(s.world(dim), p));
                }
                bloom(s, q, age + 1);
                grown = true;
            }
        }
    }
    if !grown {
        s.set_block(dim, p, set_int(st, "age", 5));
        s.level_event(dim, p, 1034, 0, None);
    }
}
/// A chorus plant connected to what is around it.
pub fn chorus_plant(w: &World, p: BlockPos) -> State {
    (0..6).fold(state::CHORUS_PLANT, |s, f| {
        let n = w.get(offset(p, f));
        let on = matches!(family(n), Family::ChorusPlant | Family::ChorusFlower) || f == DOWN && tagged!(n, "supports_chorus_plant");
        set_bool(s, FACE_NAMES[f], on)
    })
}

fn spread_mushroom(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    let mut near = 0;
    for (x, y, z) in (-4..=4).flat_map(|x| (-1..=1).flat_map(move |y| (-4..=4).map(move |z| (x, y, z)))) {
        near += same_block(w.get((p.0 + x, p.1 + y, p.2 + z)), st) as i32;
        if near >= 5 {
            return;
        }
    }
    let step = |q: BlockPos| (q.0 + roll(3) - 1, q.1 + roll(2) - roll(2), q.2 + roll(3) - 1);
    let fits = |q: BlockPos| air(w, q) && can_survive(w, q, st);
    let (mut from, mut to) = (p, step(p));
    for _ in 0..4 {
        if fits(to) {
            from = to;
        }
        to = step(from);
    }
    if fits(to) {
        s.set_block(dim, to, st);
    }
}
const NO_VINE: State = state::VINE;
fn vine_on(p: State, f: usize) -> State {
    set_bool(p, FACE_NAMES[f], true)
}
fn vine_sides(s: State) -> bool {
    SIDES.iter().any(|f| prop_on(s, FACE_NAMES[*f]))
}
fn vine(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    let has = |f: usize| prop_on(st, FACE_NAMES[f]);
    let f = roll(6) as usize;
    let holds = |q: BlockPos, f: usize| clingable(w.get(offset(q, f)), opposite(f));
    let crowded = || {
        let near = (-4..=4).flat_map(|x| (-1..=1).flat_map(move |y| (-4..=4).map(move |z| (x, y, z))));
        near.filter(|(x, y, z)| same_block(w.get((p.0 + x, p.1 + y, p.2 + z)), st)).count() > 5
    };
    let put = |s: &mut Server, q: BlockPos, st: State| _ = s.set_block(dim, q, st);
    if f >= 2 && !has(f) {
        if crowded() {
            return;
        }
        let q = offset(p, f);
        if !air(w, q) {
            if holds(p, f) {
                put(s, p, vine_on(st, f));
            }
            return;
        }
        let turns = [clockwise(f), counter_clockwise(f)];
        if let Some(t) = turns.into_iter().find(|t| has(*t) && holds(q, *t)) {
            put(s, q, vine_on(NO_VINE, t));
        } else if let Some(t) = turns.into_iter().find(|t| has(*t) && air(w, offset(q, *t)) && holds(offset(p, *t), f)) {
            // around the corner
            put(s, offset(q, t), vine_on(NO_VINE, opposite(f)));
        } else if random() < 0.05 && holds(q, UP) {
            put(s, q, vine_on(NO_VINE, UP));
        }
        return;
    }
    let above = offset(p, UP);
    if f == UP && w.in_height(above.1) {
        if vine_supported(w, p, st, UP) {
            return put(s, p, vine_on(st, UP));
        }
        if air(w, above) {
            if crowded() {
                return;
            }
            let new = SIDES
                .iter()
                .fold(set_bool(st, "up", false), |v, &d| if roll(2) == 0 || !holds(above, d) { set_bool(v, FACE_NAMES[d], false) } else { v });
            if vine_sides(new) {
                put(s, above, new);
            }
            return;
        }
    }
    let below = offset(p, DOWN);
    let b = w.get(below);
    if w.in_height(below.1) && (is_air(b) || same_block(b, st)) {
        let base = if is_air(b) { NO_VINE } else { b };
        let new = SIDES.iter().fold(base, |v, &d| if has(d) && roll(2) == 0 { vine_on(v, d) } else { v });
        if new != base && vine_sides(new) {
            put(s, below, new);
        }
    }
}

/// Adds one block to a growing column. False if there is no room.
fn lengthen(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let (q, w) = (offset(p, growth(st)), s.world(dim));
    let room = if is(st, block::KELP) { is(w.get(q), block::WATER) } else { is_air(w.get(q)) };
    if room && w.in_height(q.1) {
        let new = set_int(with(st, "berries", "false"), "age", (prop_int(st, "age") + 1).min(25));
        s.set_block(dim, q, if is(st, block::CAVE_VINES) { set_bool(new, "berries", random() < 0.11) } else { new });
    }
    room
}

/// Is there light and air enough above for grass, mycelium or nylium?
fn stays_grassy(w: &World, p: BlockPos) -> bool {
    let above = w.get(offset(p, UP));
    let i = info(above);
    if is(above, block::SNOW) && prop_int(above, "layers") == 1 {
        return true;
    }
    if i.fluid_amount() >= 8 {
        return false;
    }
    // light is blocked by full cubes and by shapes closed towards the ground
    let closed = i.is(gourd_data::flag::SHAPE_OCCLUDES_LIGHT) && i.is(gourd_data::flag::CAN_OCCLUDE) && i.face_sturdy(DOWN);
    i.dampening < 15 && !closed
}
fn spread_grass(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if !stays_grassy(s.world(dim), p) {
        s.set_block(dim, p, state::DIRT);
        return;
    }
    if s.light_at(dim, offset(p, UP)) < 9 {
        return;
    }
    for _ in 0..4 {
        let q = (p.0 + roll(3) - 1, p.1 + roll(5) - 3, p.2 + roll(3) - 1);
        let w = s.world(dim);
        if is(w.get(q), block::DIRT) && stays_grassy(w, q) {
            let above = w.get(offset(q, UP));
            if info(above).fluid_kind() != 1 {
                s.set_block(dim, q, set_bool(gourd_data::block_of(st).default, "snowy", tagged!(above, "snow")));
            }
        }
    }
}
fn farmland(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    let wet = (0..=1).any(|y| (-4..=4).any(|x| (-4..=4).any(|z| info(w.get((p.0 + x, p.1 + y, p.2 + z))).fluid_kind() == 1)));
    let moisture = prop_int(st, "moisture");
    let above = w.get(offset(p, UP));
    match moisture {
        7 if wet => {}
        _ if wet => _ = s.set_block(dim, p, set_int(st, "moisture", 7)),
        0 if !tagged!(above, "maintains_farmland") => _ = s.set_block(dim, p, state::DIRT),
        0 => {}
        m => _ = s.set_block(dim, p, set_int(st, "moisture", m - 1)),
    }
}
/// Something fell on farmland from `height` blocks.
pub fn trample(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos, height: f64) {
    if family(s.block(dim, p)) == Family::Farmland && (random() as f64) < height - 0.5 && hooks::step_on(s, id, dim, p) {
        s.set_block(dim, p, state::DIRT);
    }
}
fn amethyst(s: &mut Server, dim: Dim, p: BlockPos) {
    let f = roll(6) as usize;
    let q = offset(p, f);
    let old = s.block(dim, q);
    let next = match info(old).block {
        _ if is_air(old) || old == state::WATER => state::SMALL_AMETHYST_BUD,
        _ if facing(old) != f => return,
        block::SMALL_AMETHYST_BUD => state::MEDIUM_AMETHYST_BUD,
        block::MEDIUM_AMETHYST_BUD => state::LARGE_AMETHYST_BUD,
        block::LARGE_AMETHYST_BUD => state::AMETHYST_CLUSTER,
        _ => return,
    };
    s.set_block(dim, q, set_bool(set_facing(next, f), "waterlogged", water_source(old)));
}
fn turtle_egg(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let dawn = (21062..=21905).contains(&(s.day_time % 24000));
    if !tagged!(s.block(dim, offset(p, DOWN)), "sand") || !dawn && roll(500) != 0 {
        return;
    }
    let hatch = prop_int(st, "hatch");
    let pitch = 0.9 + random() * 0.2;
    if hatch < 2 {
        s.set_block(dim, p, set_int(st, "hatch", hatch + 1));
        return s.block_sound(dim, p, sound::ENTITY_TURTLE_EGG_CRACK, 0.7, pitch, None);
    }
    s.set_block(dim, p, 0);
    s.block_sound(dim, p, sound::ENTITY_TURTLE_EGG_HATCH, 0.7, pitch, None);
    for i in 0..prop_int(st, "eggs") {
        s.level_event(dim, p, 2001, st as i32, None);
        crate::mobs::spawn_mob(s, dim, [p.0 as f64 + 0.3 + i as f64 * 0.2, p.1 as f64, p.2 as f64 + 0.3], entity::TURTLE);
    }
}
/// Scheduled ticks of frogspawn and sniffer eggs.
pub fn hatch(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let at = super::center(p);
    if family(st) == Family::Frogspawn {
        s.destroy_block(dim, p, false);
        s.block_sound(dim, p, sound::BLOCK_FROGSPAWN_HATCH, 1.0, 1.0, None);
        for _ in 0..2 + roll(4) {
            crate::mobs::spawn_mob(
                s,
                dim,
                [p.0 as f64 + 0.2 + random() as f64 * 0.6, p.1 as f64 - 0.5, p.2 as f64 + 0.2 + random() as f64 * 0.6],
                entity::TADPOLE,
            );
        }
    } else if prop_int(st, "hatch") < 2 {
        s.block_sound(dim, p, sound::BLOCK_SNIFFER_EGG_CRACK, 0.7, 0.9 + random() * 0.2, None);
        s.set_block(dim, p, set_int(st, "hatch", prop_int(st, "hatch") + 1));
        s.schedule_tick(dim, p, 8000 + roll(300) as u64);
    } else {
        s.block_sound(dim, p, sound::BLOCK_SNIFFER_EGG_HATCH, 0.7, 0.9 + random() * 0.2, None);
        s.destroy_block(dim, p, false);
        crate::mobs::spawn_mob(s, dim, at, entity::SNIFFER);
    }
}
fn eyeblossom(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    // open at night; other dimensions leave them as they are
    let open = (12600..=23401).contains(&(s.day_time % 24000));
    let (to, sound) = match (info(st).block, open) {
        (block::CLOSED_EYEBLOSSOM, true) => (state::OPEN_EYEBLOSSOM, sound::BLOCK_EYEBLOSSOM_OPEN_LONG),
        (block::POTTED_CLOSED_EYEBLOSSOM, true) => (state::POTTED_OPEN_EYEBLOSSOM, sound::BLOCK_EYEBLOSSOM_OPEN_LONG),
        (block::OPEN_EYEBLOSSOM, false) => (state::CLOSED_EYEBLOSSOM, sound::BLOCK_EYEBLOSSOM_CLOSE_LONG),
        (block::POTTED_OPEN_EYEBLOSSOM, false) => (state::POTTED_CLOSED_EYEBLOSSOM, sound::BLOCK_EYEBLOSSOM_CLOSE_LONG),
        _ => return,
    };
    if dim == Dim::Overworld {
        s.set_block(dim, p, to);
        s.block_sound(dim, p, sound, 1.0, 1.0, None);
    }
}

/// Dripstone hanging from a dripstone block with water above grows, and fills cauldrons.
fn dripstone(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    let (roof, source) = (offset(p, UP), offset(offset(p, UP), UP));
    if !is(st, block::POINTED_DRIPSTONE) || prop(st, "vertical_direction") != Some("down") {
        if gourd_data::block_of(st).class == "IcicleBlock" && s.light_at(dim, p) > 11 && dim == Dim::Overworld {
            melt_icicle(s, dim, p, st);
        }
        return;
    }
    if same_block(w.get(roof), st) {
        return;
    }
    let tip = (p.0, p.1 - run(w, p, st, DOWN, 11), p.2);
    let luck = random();
    let fluid = info(w.get(source)).fluid_kind();
    let cauldron = (1..=11).map(|y| (tip.0, tip.1 - y, tip.2)).find(|q| !is_air(w.get(*q)));
    if let Some(q) = cauldron {
        let c = w.get(q);
        if fluid == 1 && luck < 0.17578125 {
            let filled = match info(c).block {
                block::CAULDRON => Some(set_int(state::WATER_CAULDRON, "level", 1)),
                block::WATER_CAULDRON if prop_int(c, "level") < 3 => Some(set_int(c, "level", prop_int(c, "level") + 1)),
                _ => None,
            };
            if let Some(n) = filled {
                s.set_block(dim, q, n);
                s.level_event(dim, q, 1047, 0, None);
            }
        } else if fluid == 2 && luck < 0.05859375 && is(c, block::CAULDRON) {
            s.set_block(dim, q, state::LAVA_CAULDRON);
            s.level_event(dim, q, 1046, 0, None);
        }
    }
    let w = s.world(dim);
    if fluid == 1 && luck < 0.17578125 && is(w.get(roof), block::MUD) {
        s.set_block(dim, roof, state::CLAY);
        return;
    }
    if random() >= 0.011377778 || !is(w.get(roof), block::DRIPSTONE_BLOCK) || w.get(source) != state::WATER || tip.1 < p.1 - 6 {
        return;
    }
    if roll(2) == 0 {
        return drip_grow(s, dim, tip, DOWN);
    }
    let mut q = tip;
    for _ in 0..10 {
        q = offset(q, DOWN);
        let (here, w) = (w.get(q), s.world(dim));
        if info(here).fluid != 0 {
            return;
        }
        let up = is(here, block::POINTED_DRIPSTONE) && prop(here, "vertical_direction") == Some("up");
        if up && prop(here, "thickness") == Some("tip") {
            return drip_grow(s, dim, q, UP);
        }
        if is_air(here) && info(w.get(offset(q, DOWN))).face_sturdy(UP) {
            return drip_grow(s, dim, offset(q, DOWN), UP);
        }
        if !is_air(here) {
            return;
        }
    }
}
/// Lengthens a dripstone tip, merging it with one coming the other way.
fn drip_grow(s: &mut Server, dim: Dim, tip: BlockPos, dir: usize) {
    let (q, w) = (offset(tip, dir), s.world(dim));
    let n = w.get(q);
    let new = with(state::POINTED_DRIPSTONE, "vertical_direction", FACE_NAMES[dir]);
    let meets = is(n, block::POINTED_DRIPSTONE) && prop(n, "vertical_direction") == Some(FACE_NAMES[opposite(dir)]);
    if meets {
        s.set_block(dim, q, with(n, "thickness", "tip_merge"));
        let own = s.block(dim, tip);
        s.set_block(dim, tip, with(own, "thickness", "tip_merge"));
    } else if is_air(n) || n == state::WATER {
        s.set_block(dim, q, set_bool(new, "waterlogged", water_source(n)));
    }
}
fn melt_icicle(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if prop(st, "vertical_direction") == Some("down") {
        super::falling::drop_stalactite(s, dim, p, st);
    } else {
        s.destroy_block(dim, p, true);
    }
}

// ---- bone meal ----

/// Bone meal on a block. False if it does nothing here, so none is used up.
pub fn bonemeal(s: &mut Server, dim: Dim, p: BlockPos, face: usize) -> bool {
    let st = s.block(dim, p);
    if fertilize(s, dim, p, st) {
        s.level_event(dim, p, 1505, 15, None);
        return true;
    }
    let q = offset(p, face);
    let w = s.world(dim);
    if face != DOWN && w.get(q) == state::WATER && info(w.get(p)).face_sturdy(face) {
        sea_floor(s, dim, q);
        s.level_event(dim, q, 1505, 15, None);
        return true;
    }
    false
}

fn fertilize(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let w = s.world(dim);
    let (above, below) = (offset(p, UP), offset(p, DOWN));
    let age = prop_int(st, "age");
    let set = |s: &mut Server, q: BlockPos, st: State| {
        s.set_block(dim, q, st);
        true
    };
    match family(st) {
        Family::Crop if age < crop_max(st) => {
            let by = match info(st).block {
                block::BEETROOTS => (2 + roll(4)) / 3,
                block::TORCHFLOWER_CROP => 1,
                _ => 2 + roll(4),
            };
            grow_crop(s, dim, p, st, by);
        }
        Family::Stem if age < 7 => {
            let new = set_int(st, "age", (age + 2 + roll(4)).min(7));
            if grown(s, dim, p, new) && prop_int(new, "age") == 7 {
                random_tick(s, dim, p, new);
            }
        }
        Family::PitcherCrop => {
            let foot = if prop(st, "half") == Some("upper") { below } else { p };
            let foot_state = w.get(foot);
            return same_block(foot_state, st) && grow_pitcher(s, dim, foot, foot_state);
        }
        Family::Propagule if prop_on(st, "hanging") => {
            if age >= 4 {
                return false;
            }
            older(s, dim, p, st, 1);
        }
        Family::Sapling | Family::Propagule => {
            if !trees::can_grow(w, p, st) {
                return false;
            }
            if random() < 0.45 {
                sapling(s, dim, p, st);
            }
        }
        Family::SweetBerries if age < 3 => older(s, dim, p, st, 1),
        Family::Cocoa if age < 2 => older(s, dim, p, st, 1),
        Family::BambooSapling if air(w, above) => _ = grown(s, dim, above, with(state::BAMBOO, "leaves", "small")),
        Family::Bamboo => {
            let (up, down) = (run(w, p, st, UP, 16), run(w, p, st, DOWN, 16));
            let (mut top, mut height) = ((p.0, p.1 + up, p.2), up + down + 1);
            let mut grown = false;
            for _ in 0..1 + roll(2) {
                let (w, t) = (s.world(dim), s.block(dim, top));
                if height >= 16 || prop_int(t, "stage") == 1 || !air(w, offset(top, UP)) {
                    break;
                }
                bamboo(s, dim, top, t, height);
                (top, height, grown) = (offset(top, UP), height + 1, true);
            }
            return grown;
        }
        Family::Mushroom => {
            if random() < 0.4 {
                trees::grow_mushroom(s, dim, p, st);
            }
        }
        Family::Vines | Family::VinesBody => {
            if prop(st, "berries").is_some() {
                return !prop_on(st, "berries") && set(s, p, set_bool(st, "berries", true));
            }
            let g = growth(st);
            let (head, body) = column_blocks(st);
            let mut q = p;
            while is(w.get(q), body) {
                q = offset(q, g);
            }
            let mut grown = false;
            let mut luck = 1.0;
            while is(s.block(dim, q), head) && random() < luck {
                let tip = s.block(dim, q);
                if !lengthen(s, dim, q, tip) {
                    break;
                }
                q = offset(q, g);
                grown = true;
                // kelp grows by one, nether vines by a few
                luck = if head == block::KELP { 0.0 } else { luck * 0.826 };
            }
            return grown;
        }
        Family::HangingMoss => {
            let q = (p.0, p.1 - run(w, p, st, DOWN, 400) - 1, p.2);
            return air(w, q) && set(s, q, set_bool(st, "tip", true));
        }
        Family::BigDripleaf | Family::BigDripleafStem => {
            let mut q = p;
            while family(w.get(q)) == Family::BigDripleafStem {
                q = offset(q, UP);
            }
            let up = offset(q, UP);
            let room = is_air(w.get(up)) || w.get(up) == state::WATER;
            if family(w.get(q)) != Family::BigDripleaf || !room || !w.in_height(up.1) {
                return false;
            }
            let leaf = set_facing(set_bool(state::BIG_DRIPLEAF, "waterlogged", water_source(w.get(up))), facing(st));
            s.set_block(dim, up, leaf);
        }
        Family::SmallDripleaf => {
            let foot = if prop(st, "half") == Some("upper") { below } else { p };
            let wet = |s: &Server, q| water_source(s.block(dim, q));
            let dir = facing(st);
            let height = (0..2 + roll(4))
                .take_while(|y| *y < 2 || air(w, (p.0, foot.1 + y, p.2)) || w.get((p.0, foot.1 + y, p.2)) == state::WATER)
                .count() as i32;
            for y in 0..height {
                let q = (foot.0, foot.1 + y, foot.2);
                let kind = if y == height - 1 { state::BIG_DRIPLEAF } else { state::BIG_DRIPLEAF_STEM };
                let new = set_facing(set_bool(kind, "waterlogged", wet(s, q)), dir);
                s.world_mut(dim).set_raw(q, new);
            }
            crate::light::block_changed(s, dim, foot, st, state::BIG_DRIPLEAF_STEM);
        }
        Family::Seagrass if w.get(above) == state::WATER => {
            s.world_mut(dim).set_raw(above, with(state::TALL_SEAGRASS, "half", "upper"));
            s.set_block(dim, p, state::TALL_SEAGRASS);
        }
        Family::SeaPickle if prop_on(st, "waterlogged") && tagged!(w.get(below), "coral_blocks") => {
            for (x, z) in (-2i32..=2).flat_map(|x| (-2i32..=2).map(move |z| (x, z))).filter(|(x, z)| x.abs() + z.abs() <= 2) {
                for y in -1..=0 {
                    let (q, w) = ((p.0 + x, p.1 + y, p.2 + z), s.world(dim));
                    if q != p && roll(6) == 0 && w.get(q) == state::WATER && tagged!(w.get(offset(q, DOWN)), "coral_blocks") {
                        let new = set_bool(set_int(state::SEA_PICKLE, "pickles", 1 + roll(4)), "waterlogged", true);
                        s.set_block(dim, q, new);
                    }
                }
            }
            s.set_block(dim, p, set_int(st, "pickles", 4));
        }
        Family::DoublePlant => {
            if !gourd_data::block_of(st).class.contains("Flower") {
                return false;
            }
            drop_self(s, dim, p, st);
        }
        Family::MossyCarpet if prop_on(st, "bottom") && air(w, above) => {
            let top = moss_topper(w, above, st, 1.0);
            return top != 0 && set(s, above, top);
        }
        Family::Multiface if is(st, block::GLOW_LICHEN) => return spread_lichen(s, dim, p, st),
        Family::Leaves if is(st, block::MANGROVE_LEAVES) && air(w, below) => {
            s.set_block(dim, below, set_bool(set_int(state::MANGROVE_PROPAGULE, "age", 0), "hanging", true));
        }
        Family::Attached if gourd_data::block_of(st).class == "ShelfMushroomBlock" && age < 1 => older(s, dim, p, st, 1),
        Family::Nylium if air(w, above) => nylium_plants(s, dim, above, is(st, block::CRIMSON_NYLIUM)),
        Family::Snowy if is(st, block::GRASS_BLOCK) && air(w, above) => grass(s, dim, above),
        _ => return fertilize_kind(s, dim, p, st),
    }
    true
}
/// Plants without a behaviour of their own in [`Family`].
fn fertilize_kind(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let w = s.world(dim);
    let (above, below) = (offset(p, UP), offset(p, DOWN));
    let to = match info(st).block {
        block::SHORT_GRASS | block::FERN => {
            let tall = if is(st, block::FERN) { state::LARGE_FERN } else { state::TALL_GRASS };
            if !air(w, above) {
                return false;
            }
            place_double(s, dim, p, tall);
            return true;
        }
        block::SHORT_DRY_GRASS => (p, state::TALL_DRY_GRASS),
        block::AZALEA | block::FLOWERING_AZALEA => {
            if info(w.get(above)).fluid != 0 {
                return false;
            }
            if random() < 0.45 {
                trees::grow(s, dim, p, st);
            }
            return true;
        }
        block::CRIMSON_FUNGUS | block::WARPED_FUNGUS => {
            let ground = if is(st, block::CRIMSON_FUNGUS) { block::CRIMSON_NYLIUM } else { block::WARPED_NYLIUM };
            if !is(w.get(below), ground) {
                return false;
            }
            if random() < 0.4 {
                trees::grow_fungus(s, dim, p, st);
            }
            return true;
        }
        block::MOSS_BLOCK | block::PALE_MOSS_BLOCK if is_air(w.get(above)) => {
            moss(s, dim, p, st);
            return true;
        }
        block::ROOTED_DIRT if air(w, below) => (below, state::HANGING_ROOTS),
        block::NETHERRACK if info(w.get(above)).dampening == 0 => {
            let near = |b: u16| (-1..=1).any(|x| (-1..=1).any(|y| (-1..=1).any(|z| is(w.get((p.0 + x, p.1 + y, p.2 + z)), b))));
            let (red, blue) = (near(block::CRIMSON_NYLIUM), near(block::WARPED_NYLIUM));
            match (red, blue) {
                (false, false) => return false,
                (true, true) if roll(2) == 0 => (p, state::WARPED_NYLIUM),
                (true, _) => (p, state::CRIMSON_NYLIUM),
                _ => (p, state::WARPED_NYLIUM),
            }
        }
        _ if gourd_data::block_of(st).class == "FlowerBedBlock" => {
            let n = prop_int(st, "flower_amount");
            if n >= 4 {
                drop_self(s, dim, p, st);
                return true;
            }
            (p, set_int(st, "flower_amount", n + 1))
        }
        block::BUSH | block::FIREFLY_BUSH | block::TALL_DRY_GRASS => {
            let new = if is(st, block::TALL_DRY_GRASS) { state::SHORT_DRY_GRASS } else { st };
            let first = roll(4) as usize;
            let spot = (0..4).map(|i| offset(p, SIDES[(first + i) % 4])).find(|q| air(w, *q) && can_survive(w, *q, new));
            let Some(q) = spot else { return false };
            (q, new)
        }
        _ => return false,
    };
    s.set_block(dim, to.0, to.1);
    true
}
fn drop_self(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if let Some(item) = gourd_data::id_of("item", gourd_data::block_of(st).name) {
        pop(s, dim, p, ItemStack::new(item, 1));
    }
}
/// Drops an item from a block, with a little random motion.
pub fn pop(s: &mut Server, dim: Dim, p: BlockPos, item: ItemStack) {
    let r = |spread: f64| (random() as f64 - 0.5) * spread;
    let c = super::center(p);
    s.drop_item(dim, [c[0] + r(0.5), c[1] + r(0.5) - 0.125, c[2] + r(0.5)], [r(0.2), 0.2, r(0.2)], item, 10);
}
/// Puts a two blocks high plant.
pub fn place_double(s: &mut Server, dim: Dim, p: BlockPos, lower: State) {
    let above = offset(p, UP);
    let water = |s: &Server, q| water_source(s.block(dim, q));
    let (a, b) = (water(s, p), water(s, above));
    s.world_mut(dim).set_raw(above, set_bool(with(lower, "half", "upper"), "waterlogged", b));
    s.set_block(dim, p, set_bool(with(lower, "half", "lower"), "waterlogged", a));
}

/// Grass and flowers around a fertilized grass block.
fn grass(s: &mut Server, dim: Dim, above: BlockPos) {
    'tries: for i in 0..128 {
        let mut q = above;
        for _ in 0..i / 16 {
            q = (q.0 + roll(3) - 1, q.1 + (roll(3) - 1) * roll(3) / 2, q.2 + roll(3) - 1);
            let w = s.world(dim);
            if !is(w.get(offset(q, DOWN)), block::GRASS_BLOCK) || info(w.get(q)).is(gourd_data::flag::FULL_COLLISION) {
                continue 'tries;
            }
        }
        let here = s.block(dim, q);
        if is(here, block::SHORT_GRASS) && roll(10) == 0 {
            fertilize_kind(s, dim, q, here);
        }
        if air(s.world(dim), q) {
            let plant = match roll(8) {
                0 => [state::DANDELION, state::POPPY, state::CORNFLOWER, state::OXEYE_DAISY, state::AZURE_BLUET][roll(5) as usize],
                _ => state::SHORT_GRASS,
            };
            s.set_block(dim, q, plant);
        }
    }
}
fn nylium_plants(s: &mut Server, dim: Dim, above: BlockPos, crimson: bool) {
    for _ in 0..9 {
        let q = (above.0 + roll(3) - roll(3), above.1 + roll(1) - roll(1), above.2 + roll(3) - roll(3));
        let plant = match (crimson, roll(100)) {
            (true, 0..87) => state::CRIMSON_ROOTS,
            (true, 87..98) => state::CRIMSON_FUNGUS,
            (true, _) => state::WARPED_FUNGUS,
            (false, 0..45) => state::NETHER_SPROUTS,
            (false, 45..88) => state::WARPED_ROOTS,
            (false, 88..99) => state::WARPED_FUNGUS,
            _ => state::CRIMSON_FUNGUS,
        };
        let w = s.world(dim);
        if air(w, q) && supports(plant, w.get(offset(q, DOWN))) {
            s.set_block(dim, q, plant);
        }
    }
}
/// Moss spreading over stone and dirt, with plants on it.
fn moss(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let pale = is(st, block::PALE_MOSS_BLOCK);
    let (rx, rz) = (2 + roll(2), 2 + roll(2));
    for (x, z) in (-rx..=rx).flat_map(|x| (-rz..=rz).map(move |z| (x, z))) {
        let (ex, ez) = (x.abs() == rx, z.abs() == rz);
        if ex && ez || (ex || ez) && random() > 0.75 {
            continue;
        }
        let w = s.world(dim);
        // the surface nearest to the clicked height
        let floor = |y: i32| !is_air(w.get((p.0 + x, y, p.2 + z))) && is_air(w.get((p.0 + x, y + 1, p.2 + z)));
        let Some(y) = (0..=5).flat_map(|d| [p.1 - d, p.1 + d]).find(|y| floor(*y)) else { continue };
        let q = (p.0 + x, y, p.2 + z);
        if !tagged!(w.get(q), "moss_replaceable") && !same_block(w.get(q), st) {
            continue;
        }
        s.set_block(dim, q, st);
        if random() >= 0.6 {
            continue;
        }
        let top = offset(q, UP);
        let plant = match (pale, roll(96)) {
            (true, 0..25) => {
                s.set_block(dim, top, set_bool(state::PALE_MOSS_CARPET, "bottom", true));
                continue;
            }
            (true, 25..50) | (false, 36..86) => state::SHORT_GRASS,
            (false, 0..4) => state::FLOWERING_AZALEA,
            (false, 4..11) => state::AZALEA,
            (false, 11..36) => state::MOSS_CARPET,
            _ if air(s.world(dim), offset(top, UP)) => {
                place_double(s, dim, top, state::TALL_GRASS);
                continue;
            }
            _ => continue,
        };
        s.set_block(dim, top, plant);
    }
}
/// The part of a pale moss carpet that climbs further up at `p`, or 0. Each side appears with `luck`.
pub fn moss_topper(w: &World, p: BlockPos, carpet: State, luck: f32) -> State {
    let bare = set_bool(gourd_data::block_of(carpet).default, "bottom", false);
    let full = moss_sides(w, p, bare, true);
    let kept =
        SIDES.iter().fold(full, |v, f| if prop(v, FACE_NAMES[*f]) != Some("none") && random() >= luck { with(v, FACE_NAMES[*f], "none") } else { v });
    if moss_has_sides(kept) { kept } else { 0 }
}
fn spread_lichen(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let w = s.world(dim);
    let on = |f: usize| prop_on(st, FACE_NAMES[f]);
    let holds = |q: BlockPos, f: usize| clingable(w.get(offset(q, f)), opposite(f));
    let mut spots = vec![];
    for (from, to) in (0..6).filter(|f| on(*f)).flat_map(|a| (0..6).map(move |b| (a, b))).filter(|(a, b)| !same_axis(*a, *b)) {
        let (beside, corner) = (offset(p, to), offset(offset(p, to), from));
        let open = |q: BlockPos, f: usize| {
            let n = w.get(q);
            (is_air(n) || n == state::WATER || same_block(n, st) && !prop_on(n, FACE_NAMES[f])) && holds(q, f)
        };
        // onto the next face in the same block, straight on, or around the corner
        if !on(to) && holds(p, to) {
            spots.push((p, to));
        } else if open(beside, from) {
            spots.push((beside, from));
        } else if open(corner, opposite(to)) && !info(w.get(beside)).is(gourd_data::flag::FULL_COLLISION) {
            spots.push((corner, opposite(to)));
        }
    }
    if spots.is_empty() {
        return false;
    }
    let (q, f) = spots[roll(spots.len() as i32) as usize];
    let old = s.block(dim, q);
    let base = if same_block(old, st) { old } else { set_bool(gourd_data::block_of(st).default, "waterlogged", water_source(old)) };
    s.set_block(dim, q, set_bool(base, FACE_NAMES[f], true));
    true
}
fn sea_floor(s: &mut Server, dim: Dim, p: BlockPos) {
    'tries: for i in 0..128 {
        let mut q = p;
        for _ in 0..i / 16 {
            q = (q.0 + roll(3) - 1, q.1 + (roll(3) - 1) * roll(3) / 2, q.2 + roll(3) - 1);
            if info(s.block(dim, q)).is(gourd_data::flag::FULL_COLLISION) {
                continue 'tries;
            }
        }
        let here = s.block(dim, q);
        if here == state::WATER && can_survive(s.world(dim), q, state::SEAGRASS) {
            s.set_block(dim, q, state::SEAGRASS);
        } else if is(here, block::SEAGRASS) && roll(10) == 0 {
            fertilize(s, dim, q, here);
        }
    }
}
