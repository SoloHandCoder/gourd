//! Sculk: sensors that turn vibrations into power, shriekers that call the warden, and catalysts that spread it all.
use super::vibration::{self, Listener, Vibration, emit, frequency};
use super::{center, entity, entity_mut};
use crate::blocks::offset;
use crate::entity::{EntityId, Vec3, block_pos, distance};
use crate::player::GameMode;
use crate::redstone::{power_changed, schedule};
use crate::server::Server;
use crate::world::World;
use gourd_data::{
    State, block, block_in_tag, block_of, effect, entity as e, flag, game_event as g, info, particle, prop, prop_int, prop_on, sound, state, with,
};
use gourd_protocol::{Nbt, compound};
use gourd_world::{BlockPos, Dim};
use rand::random_range;
use rand::seq::SliceRandom;

const CALIBRATED: &str = "CalibratedSculkSensorBlock";

pub(super) fn is_sensor(st: State) -> bool {
    matches!(block_of(st).class, "SculkSensorBlock" | CALIBRATED)
}
/// Reacts to being stepped on.
pub(super) fn is_plate(st: State) -> bool {
    is_sensor(st) || info(st).block == block::SCULK_SHRIEKER
}
pub(super) fn range(st: State) -> f64 {
    if block_of(st).class == CALIBRATED { 16.0 } else { 8.0 }
}
fn idle(st: State) -> bool {
    prop(st, "sculk_sensor_phase") == Some("inactive")
}

/// Does this block care about an event right now?
pub(super) fn hears(s: &Server, dim: Dim, p: BlockPos, st: State, event: u16, pos: Vec3, source: Option<EntityId>) -> bool {
    if !is_sensor(st) {
        return event == g::SCULK_SENSOR_TENDRILS_CLICKING && !prop_on(st, "shrieking") && player_behind(s, source).is_some();
    }
    let itself = block_pos(pos) == p && matches!(event, g::BLOCK_DESTROY | g::BLOCK_PLACE);
    if itself || !idle(st) || !gourd_data::in_tag("game_event", "vibrations", event) {
        return false;
    }
    // power from behind chooses one frequency
    let wanted = if block_of(st).class == CALIBRATED { behind(s.world(dim), p, st) } else { 0 };
    wanted == 0 || wanted == frequency(event)
}
fn behind(w: &World, p: BlockPos, st: State) -> u8 {
    let facing = prop(st, "facing").and_then(|f| crate::blocks::FACE_NAMES.iter().position(|n| *n == f)).unwrap_or(2);
    crate::redstone::power_from(w, p, crate::redstone::opposite(facing))
}
/// The player who caused something, also from a saddle or with an arrow.
fn player_behind(s: &Server, source: Option<EntityId>) -> Option<EntityId> {
    let id = source?;
    if s.players.contains_key(&id) {
        return Some(id);
    }
    let e = s.entity(id)?;
    let owner = if let crate::entity::Kind::Projectile(p) = &e.kind { p.owner } else { None };
    owner.or(e.body.passengers.first().copied()).filter(|o| s.players.contains_key(o))
}

/// A vibration arrived.
pub(super) fn felt(s: &mut Server, dim: Dim, p: BlockPos, v: Vibration) {
    let st = s.block(dim, p);
    if is_sensor(st) {
        if idle(st) {
            let power = (15 - (15.0 / range(st) * v.distance) as i32).max(1);
            activate(s, dim, p, st, power, frequency(v.event), v.source);
        }
    } else if let Some(player) = player_behind(s, v.source) {
        try_shriek(s, dim, p, st, player);
    }
}
/// An entity walks over the block.
pub(super) fn trodden(s: &mut Server, dim: Dim, p: BlockPos, st: State, by: EntityId, pos: Vec3) {
    if is_sensor(st) {
        if idle(st) && s.body(by).is_some_and(|b| b.kind != e::WARDEN) {
            vibration::force(s, dim, p, g::STEP, pos, by);
        }
    } else if s.players.contains_key(&by) {
        try_shriek(s, dim, p, st, by);
    }
}

fn activate(s: &mut Server, dim: Dim, p: BlockPos, st: State, power: i32, frequency: u8, source: Option<EntityId>) {
    if let Some(b) = entity_mut(s, dim, p) {
        b.nbt.set("last_vibration_frequency", frequency as i32);
    }
    s.set_block(dim, p, with(with(st, "sculk_sensor_phase", "active"), "power", &power.to_string()));
    power_changed(s, dim, offset(p, 0));
    schedule(s, dim, p, if block_of(st).class == CALIBRATED { 10 } else { 30 }, 0);
    // amethyst next to it passes the vibration on
    for face in 0..6 {
        let q = offset(p, face);
        if block_in_tag(s.block(dim, q), "vibration_resonators") {
            emit(s, dim, g::RESONATE_1 + frequency.clamp(1, 15) as u16 - 1, center(q), source);
            const TONES: [i32; 16] = [0, 0, 2, 4, 6, 7, 9, 10, 12, 14, 15, 18, 19, 21, 22, 24];
            let pitch = 2f32.powf((TONES[frequency as usize & 15] - 12) as f32 / 12.0);
            s.block_sound(dim, q, sound::BLOCK_AMETHYST_BLOCK_RESONATE, 1.0, pitch, None);
        }
    }
    emit(s, dim, g::SCULK_SENSOR_TENDRILS_CLICKING, center(p), source);
    click(s, dim, p, st, sound::BLOCK_SCULK_SENSOR_CLICKING);
}
fn click(s: &Server, dim: Dim, p: BlockPos, st: State, noise: u16) {
    if !prop_on(st, "waterlogged") {
        s.block_sound(dim, p, noise, 1.0, rand::random::<f32>() * 0.2 + 0.8, None);
    }
}
/// What a comparator reads: the kind of the last vibration.
pub fn output(nbt: Option<&Nbt>, st: State) -> u8 {
    if prop(st, "sculk_sensor_phase") != Some("active") {
        return 0;
    }
    nbt.and_then(|n| n.i64("last_vibration_frequency")).unwrap_or(0).clamp(0, 15) as u8
}

/// A scheduled tick of any sculk block.
pub fn scheduled(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let b = block_of(st);
    if is_sensor(st) {
        match prop(st, "sculk_sensor_phase") {
            Some("active") => {
                s.set_block(dim, p, with(with(st, "sculk_sensor_phase", "cooldown"), "power", "0"));
                power_changed(s, dim, offset(p, 0));
                schedule(s, dim, p, 10, 0);
            }
            Some("cooldown") => {
                s.set_block(dim, p, with(st, "sculk_sensor_phase", "inactive"));
                click(s, dim, p, st, sound::BLOCK_SCULK_SENSOR_CLICKING_STOP);
            }
            _ => {}
        }
    } else if b.id == block::SCULK_SHRIEKER {
        if prop_on(st, "shrieking") {
            s.set_block(dim, p, with(st, "shrieking", "false"));
            respond(s, dim, p, st);
        }
    } else if b.id == block::SCULK_CATALYST {
        if prop_on(st, "bloom") {
            s.set_block(dim, p, with(st, "bloom", "false"));
        }
    } else {
        return false;
    }
    true
}

// ---- shriekers ----

/// How often a player was warned, as part of the player.
#[derive(Clone, Copy, Debug, Default)]
pub struct Warnings {
    pub level: i32,
    pub cooldown: i32,
    /// Ticks since the last one.
    pub since: i32,
}
impl Warnings {
    const FORGET: i32 = 12000;
    const PAUSE: i32 = 200;
    pub fn tick(&mut self) {
        self.since += 1;
        if self.since > Self::FORGET {
            (self.level, self.since) = ((self.level - 1).max(0), 0);
        }
        self.cooldown = (self.cooldown - 1).max(0);
    }
    pub fn from_nbt(n: Option<&Nbt>) -> Self {
        let i = |k| n.and_then(|n| n.i64(k)).unwrap_or(0) as i32;
        Self { level: i("warning_level").clamp(0, 4), cooldown: i("cooldown_ticks").max(0), since: i("ticks_since_last_warning").max(0) }
    }
    pub fn to_nbt(self) -> Nbt {
        compound! { "ticks_since_last_warning" => self.since, "warning_level" => self.level, "cooldown_ticks" => self.cooldown }
    }
}

fn can_call(s: &Server, st: State) -> bool {
    prop_on(st, "can_summon") && s.difficulty() != 0 && s.rules.spawn_wardens
}
fn try_shriek(s: &mut Server, dim: Dim, p: BlockPos, st: State, player: EntityId) {
    if prop_on(st, "shrieking") {
        return;
    }
    let calls = can_call(s, st);
    let level = if calls { warn(s, dim, p, player) } else { Some(0) };
    if let Some(b) = entity_mut(s, dim, p) {
        b.nbt.set("warning_level", level.unwrap_or(0));
    }
    if level.is_none() {
        return;
    }
    s.set_block(dim, p, with(st, "shrieking", "true"));
    schedule(s, dim, p, 90, 0);
    s.level_event(dim, p, 3007, 0, None);
    emit(s, dim, g::SHRIEK, center(p), Some(player));
}
/// Everyone around shares the highest warning. `None` while a warden is near or the last warning is too fresh.
fn warn(s: &mut Server, dim: Dim, p: BlockPos, player: EntityId) -> Option<i32> {
    let at = center(p);
    let warden = |b: &crate::entity::Body| b.kind == e::WARDEN && (0..3).all(|i| (b.pos[i] - at[i]).abs() <= 24.0);
    if s.world(dim).entities.values().any(|e| !e.removed && warden(&e.body)) {
        return None;
    }
    let near = |p: &crate::player::Player| p.body.dim == dim && !p.dead && p.gamemode != GameMode::Spectator && distance(p.body.pos, at) < 16.0;
    let mut group: Vec<&mut Warnings> = s.players.values_mut().filter(|p| near(p) || p.body.id == player).map(|p| &mut p.warnings).collect();
    if group.iter().any(|w| w.cooldown > 0) {
        return None;
    }
    let level = (group.iter().map(|w| w.level).max()? + 1).min(4);
    group.iter_mut().for_each(|w| **w = Warnings { level, cooldown: Warnings::PAUSE, since: 0 });
    Some(level)
}
fn respond(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let level = entity(s, dim, p).and_then(|b| b.nbt.i64("warning_level")).unwrap_or(0);
    if level < 1 || !can_call(s, st) {
        return;
    }
    if level < 4 || !summon(s, dim, p) {
        let noise = match level {
            1 => sound::ENTITY_WARDEN_NEARBY_CLOSE,
            2 => sound::ENTITY_WARDEN_NEARBY_CLOSER,
            3 => sound::ENTITY_WARDEN_NEARBY_CLOSEST,
            _ => sound::ENTITY_WARDEN_LISTENING_ANGRY,
        };
        let at = center(p).map(|c| c + random_range(-10..=10) as f64);
        s.sound(dim, at, noise, 5, 5.0, 1.0, None);
    }
    darken(s, dim, center(p), 40.0);
}
/// Darkness for everyone in reach of a warden or its voice.
pub fn darken(s: &mut Server, dim: Dim, at: Vec3, reach: f64) {
    let near = |p: &&crate::player::Player| p.body.dim == dim && !p.dead && p.can_be_hurt() && distance(p.body.pos, at) < reach;
    let ids: Vec<EntityId> = s.players.values().filter(near).map(|p| p.body.id).collect();
    ids.into_iter().for_each(|id| crate::survival::add_effect(s, id, effect::DARKNESS, 0, 260));
}
fn summon(s: &mut Server, dim: Dim, p: BlockPos) -> bool {
    let (wide, high) = (gourd_data::entity_type(e::WARDEN).width / 2.0, gourd_data::entity_type(e::WARDEN).height);
    for _ in 0..20 {
        let (x, z) = (p.0 + random_range(-5..=5), p.2 + random_range(-5..=5));
        let w = s.world(dim);
        let stands = |y: &i32| {
            let ground = info(w.get((x, y - 1, z)));
            let area = gourd_data::Aabb {
                min: [x as f64 + 0.5 - wide, *y as f64, z as f64 + 0.5 - wide],
                max: [x as f64 + 0.5 + wide, *y as f64 + high, z as f64 + 0.5 + wide],
            };
            ground.is(flag::FULL_COLLISION) && crate::physics::is_free(w, area)
        };
        let Some(y) = (p.1 - 6..=p.1 + 6).rev().find(stands) else { continue };
        if crate::mobs::spawn_mob(s, dim, [x as f64 + 0.5, y as f64, z as f64 + 0.5], e::WARDEN).is_some() {
            return true;
        }
    }
    false
}

// ---- wardens ----

/// Makes wardens angry at what they hear. Three disturbances are enough.
pub fn wardens(s: &mut Server, dim: Dim) {
    const LIMIT: i32 = 80;
    let ids: Vec<EntityId> = s.world(dim).devices.wardens.keys().copied().collect();
    for id in ids {
        let v = vibration::heard(s, dim, id);
        let slow = s.tick.is_multiple_of(20);
        let (at, bodies) = {
            let Some(b) = s.entity(id).filter(|e| !e.removed).map(|e| &e.body) else {
                s.world_mut(dim).devices.wardens.remove(&id);
                continue;
            };
            // it also feels what touches it
            let touching = |o: &crate::entity::Body| slow && (0..3).all(|i| (o.pos[i] - b.pos[i]).abs() < [1.2, 2.9, 1.2][i]);
            let players = s.players.values().filter(|p| p.body.dim == dim && !p.dead && p.can_be_hurt() && touching(&p.body));
            (b.pos, players.map(|p| p.body.id).collect::<Vec<_>>())
        };
        let suspect = v.and_then(|v| player_behind(s, v.source).or(v.source));
        let suspect = suspect.filter(|t| s.players.get(t).map_or_else(|| s.mob(*t).is_some(), |p| p.can_be_hurt() && !p.dead));
        if v.is_some() {
            s.entity_event(id, 61);
            s.sound(dim, at, sound::ENTITY_WARDEN_TENDRIL_CLICKS, 5, 5.0, crate::survival::pitch(), None);
        }
        if s.tick.is_multiple_of(120) {
            darken(s, dim, at, 20.0);
        }
        let Some(anger) = s.world_mut(dim).devices.wardens.get_mut(&id) else { continue };
        for t in suspect.into_iter().chain(bodies) {
            let a = anger.entry(t).or_default();
            *a = (*a + 35).min(150);
        }
        if slow {
            anger.retain(|_, a| {
                *a -= 1;
                *a > 0
            });
        }
        let worst = anger.iter().max_by_key(|(_, a)| **a).filter(|(_, a)| **a >= LIMIT).map(|(t, _)| *t);
        let level = anger.values().max().copied().unwrap_or(0);
        let Some(e) = s.entity_mut(id) else { continue };
        e.body.meta.set(gourd_data::metadata::WARDEN_CLIENT_ANGER_LEVEL, |p| p.varint(level));
        if let Some(m) = e.mob_mut().filter(|m| worst.is_some() && m.target != worst) {
            m.target = worst;
            s.sound(dim, at, sound::ENTITY_WARDEN_ROAR, 5, 3.0, 1.0, None);
        }
    }
}

// ---- catalysts ----

/// A charge looking for things to turn into sculk.
#[derive(Clone, Debug)]
pub struct Cursor {
    pos: BlockPos,
    charge: i32,
    decay: i32,
    delay: i32,
    /// Sides the vein it came from had, if it was on sculk already.
    faces: Option<Vec<usize>>,
}
const MOST_CURSORS: usize = 32;
const MOST_CHARGE: i32 = 1000;
/// Sculk growing on sculk costs this, and no nearer to the catalyst than that.
const GROWTH_COST: i32 = 10;
const NO_GROWTH: f64 = 4.0;

impl Cursor {
    fn to_nbt(&self) -> Nbt {
        let (x, y, z) = self.pos;
        let mut n = compound! { "pos" => vec![x, y, z], "charge" => self.charge, "decay_delay" => self.decay, "update_delay" => self.delay };
        if let Some(f) = &self.faces {
            n.set("facings", f.iter().map(|f| Nbt::from(crate::blocks::FACE_NAMES[*f])).collect::<Vec<_>>());
        }
        n
    }
    fn from_nbt(n: &Nbt) -> Option<Self> {
        let Some(Nbt::IntArray(at)) = n.get("pos") else { return None };
        let &[x, y, z] = &at[..] else { return None };
        let face = |f: &Nbt| crate::blocks::FACE_NAMES.iter().position(|n| Some(*n) == f.as_str());
        let int = |k, or| n.i64(k).unwrap_or(or) as i32;
        Some(Self {
            pos: (x, y, z),
            charge: int("charge", 0).clamp(0, MOST_CHARGE),
            decay: int("decay_delay", 1).clamp(0, 1),
            delay: int("update_delay", 0).max(0),
            faces: n.get("facings").map(|l| l.as_list().iter().filter_map(face).collect()),
        })
    }
}

/// Something worth `xp` died. True if a catalyst took its soul, so it leaves no experience behind.
pub fn feed(s: &mut Server, dim: Dim, pos: Vec3, xp: i32) -> bool {
    let w = s.world(dim);
    let near = w.devices.catalysts.keys().map(|p| (*p, distance(center(*p), pos))).filter(|(_, d)| *d <= 8.0);
    let Some((p, _)) = near.min_by(|a, b| a.1.total_cmp(&b.1)) else { return false };
    let start = block_pos([pos[0], pos[1] + 0.5, pos[2]]);
    let mut left = xp;
    if let Some(cursors) = s.world_mut(dim).devices.catalysts.get_mut(&p) {
        while left > 0 && cursors.len() < MOST_CURSORS {
            cursors.push(Cursor { pos: start, charge: left.min(MOST_CHARGE), decay: 1, delay: 0, faces: None });
            left -= MOST_CHARGE;
        }
    }
    let st = s.block(dim, p);
    s.set_block(dim, p, with(st, "bloom", "true"));
    schedule(s, dim, p, 8, 0);
    let c = center(p);
    super::particles(s, dim, particle::SCULK_SOUL, [c[0], c[1] + 0.65, c[2]], [0.2, 0.0, 0.2], 0.0, 2);
    s.block_sound(dim, p, sound::BLOCK_SCULK_CATALYST_BLOOM, 2.0, 0.6 + rand::random::<f32>() * 0.4, None);
    true
}
/// Block entities that listen or spread start to when they appear.
pub fn wake(s: &mut Server, dim: Dim, p: BlockPos) {
    let Some(b) = entity(s, dim, p) else { return };
    if b.kind == gourd_data::block_entity::SCULK_CATALYST {
        let cursors = b.nbt.get("cursors").map_or(vec![], |l| l.as_list().iter().filter_map(Cursor::from_nbt).take(MOST_CURSORS).collect());
        s.world_mut(dim).devices.catalysts.insert(p, cursors);
    } else {
        let l = b.nbt.get("listener").map_or_else(Listener::default, |n| Listener::from_nbt(n, s));
        s.world_mut(dim).devices.ears.blocks.insert(p, l);
    }
}
pub fn listens(kind: u16) -> bool {
    use gourd_data::block_entity as be;
    matches!(kind, be::SCULK_SENSOR | be::CALIBRATED_SCULK_SENSOR | be::SCULK_SHRIEKER | be::SCULK_CATALYST)
}

pub fn tick(s: &mut Server, dim: Dim) {
    let w = s.world_mut(dim);
    let (chunks, d) = (&w.chunks, &mut w.devices);
    let here = |p: &BlockPos| chunks.get(&(p.0 >> 4, p.2 >> 4)).and_then(|c| c.block_entities.get(p)).is_some_and(|b| listens(b.kind));
    d.ears.blocks.retain(|p, _| here(p));
    d.catalysts.retain(|p, _| here(p));
    let busy: Vec<BlockPos> = d.catalysts.iter().filter(|c| !c.1.is_empty()).map(|c| *c.0).collect();
    for p in busy {
        let Some(old) = s.world_mut(dim).devices.catalysts.get_mut(&p).map(std::mem::take) else { continue };
        let new = spread(s, dim, p, old);
        if let Some(b) = entity_mut(s, dim, p) {
            b.nbt.set("cursors", new.iter().map(Cursor::to_nbt).collect::<Vec<_>>());
        }
        s.world_mut(dim).devices.catalysts.insert(p, new);
    }
}
fn spread(s: &mut Server, dim: Dim, origin: BlockPos, old: Vec<Cursor>) -> Vec<Cursor> {
    let mut out: Vec<Cursor> = vec![];
    for mut c in old {
        let far = (c.pos.0 - origin.0).abs().max((c.pos.1 - origin.1).abs()).max((c.pos.2 - origin.2).abs());
        if far > 1024 || !s.world(dim).loaded(c.pos) {
            continue;
        }
        step(s, dim, origin, &mut c);
        if c.charge <= 0 {
            s.level_event(dim, c.pos, 3006, 0, None);
            continue;
        }
        match out.iter_mut().find(|o| o.pos == c.pos && o.charge + c.charge <= MOST_CHARGE) {
            Some(o) => (o.charge, o.delay) = (o.charge + c.charge, o.delay.min(c.delay)),
            None => out.push(c),
        }
    }
    for c in &out {
        if let Some(faces) = &c.faces {
            let count = ((c.charge as f32).ln_1p() / 2.3) as i32 + 1;
            s.level_event(dim, c.pos, 3006, count << 6 | faces.iter().fold(0, |a, f| a | 1 << f), None);
        }
    }
    out
}
fn is_sculk(st: State) -> bool {
    matches!(info(st).block, block::SCULK | block::SCULK_VEIN)
}
fn step(s: &mut Server, dim: Dim, origin: BlockPos, c: &mut Cursor) {
    if c.delay > 0 {
        c.delay -= 1;
        return;
    }
    let mut st = s.block(dim, c.pos);
    let grown = match &c.faces {
        _ if is_sculk(st) => veins(s, dim, c.pos, st, false),
        None => veins(s, dim, c.pos, st, true),
        Some(f) if f.is_empty() => veins(s, dim, c.pos, st, false),
        Some(f) => (st == 0 || is_water(st)) && regrow(s, dim, c.pos, st, &f.clone()),
    };
    if grown {
        st = s.block(dim, c.pos);
        s.block_sound(dim, c.pos, sound::BLOCK_SCULK_SPREAD, 1.0, 1.0, None);
    }
    let on = info(st).block;
    c.charge = match on {
        block::SCULK => grow(s, dim, origin, c),
        block::SCULK_VEIN if convert(s, dim, c.pos, st) => c.charge - 1,
        block::SCULK_VEIN => {
            if random_range(0..10) == 0 {
                c.charge / 2
            } else {
                c.charge
            }
        }
        _ if c.decay > 0 => c.charge,
        _ => 0,
    };
    let to = if c.charge > 0 { next(s.world(dim), c.pos) } else { None };
    if c.charge <= 0 || to.is_some() {
        thin_out(s, dim, c.pos);
    }
    if c.charge <= 0 {
        return;
    }
    c.pos = to.unwrap_or(c.pos);
    let now = s.block(dim, c.pos);
    if is_sculk(now) {
        c.faces = Some((0..6).filter(|f| has(now, *f)).collect());
    }
    c.decay = if is_sculk(st) { 1 } else { (c.decay - 1).max(0) };
    c.delay = 1;
}
/// Sensors and shriekers grow on sculk, away from the catalyst; otherwise the charge fades.
fn grow(s: &mut Server, dim: Dim, origin: BlockPos, c: &Cursor) -> i32 {
    if random_range(0..10) != 0 {
        return c.charge;
    }
    let d = distance(center(c.pos), center(origin));
    let above = offset(c.pos, 1);
    let over = s.block(dim, above);
    let crowded = || {
        let inhibits = |p| block_in_tag(s.block(dim, p), "sculk_growth_inhibitors") as i32;
        let around = (-4..=4).flat_map(|x| (0..=2).flat_map(move |y| (-4..=4).map(move |z| (x, y, z))));
        around.map(|(x, y, z)| inhibits((c.pos.0 + x, c.pos.1 + y, c.pos.2 + z))).sum::<i32>() > 2
    };
    if d >= NO_GROWTH && (over == 0 || is_water(over)) && !crowded() {
        if random_range(0..GROWTH_COST) < c.charge {
            let shrieker = random_range(0..11) == 0;
            let new = if shrieker { state::SCULK_SHRIEKER } else { state::SCULK_SENSOR };
            s.set_block(dim, above, with(new, "waterlogged", if over == 0 { "false" } else { "true" }));
            let noise = if shrieker { sound::BLOCK_SCULK_SHRIEKER_PLACE } else { sound::BLOCK_SCULK_SENSOR_PLACE };
            s.block_sound(dim, c.pos, noise, 1.0, 1.0, None);
        }
        return (c.charge - GROWTH_COST).max(0);
    }
    if random_range(0..5) != 0 {
        return c.charge;
    }
    let share = ((d - NO_GROWTH).powi(2) / (24.0 - NO_GROWTH).powi(2)).min(1.0);
    c.charge - if d < NO_GROWTH { 1 } else { ((c.charge as f64 * share * 0.5) as i32).max(1) }
}
/// A vein eats one of the blocks it is on.
fn convert(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let mut faces: Vec<usize> = (0..6).filter(|f| has(st, *f)).collect();
    faces.shuffle(&mut rand::rng());
    let Some(face) = faces.into_iter().find(|f| block_in_tag(s.block(dim, offset(p, *f)), "sculk_replaceable")) else { return false };
    let food = offset(p, face);
    s.set_block(dim, food, state::SCULK);
    s.block_sound(dim, food, sound::BLOCK_SCULK_SPREAD, 1.0, 1.0, None);
    veins(s, dim, food, state::SCULK, false);
    for f in (0..6).filter(|f| *f != crate::redstone::opposite(face)) {
        thin_out(s, dim, offset(food, f));
    }
    true
}
/// Veins let go of blocks that are sculk by now.
fn thin_out(s: &mut Server, dim: Dim, p: BlockPos) {
    let st = s.block(dim, p);
    if info(st).block != block::SCULK_VEIN {
        return;
    }
    let mut new = st;
    for f in (0..6).filter(|f| has(st, *f)) {
        if s.block(dim, offset(p, f)) == state::SCULK {
            new = with(new, crate::blocks::FACE_NAMES[f], "false");
        }
    }
    if !(0..6).any(|f| has(new, f)) {
        new = if prop_on(st, "waterlogged") { state::WATER } else { 0 };
    }
    if new != st {
        s.set_block(dim, p, new);
    }
}
fn has(st: State, face: usize) -> bool {
    info(st).block == block::SCULK_VEIN && prop_on(st, crate::blocks::FACE_NAMES[face])
}
fn is_water(st: State) -> bool {
    info(st).block == block::WATER && prop_int(st, "level") == 0
}
fn regrow(s: &mut Server, dim: Dim, p: BlockPos, st: State, faces: &[usize]) -> bool {
    let w = s.world(dim);
    let empty = with(clear_vein(), "waterlogged", if is_water(st) { "true" } else { "false" });
    let holds = |f: &&usize| info(w.get(offset(p, **f))).face_sturdy(crate::redstone::opposite(**f));
    let new = faces.iter().filter(holds).fold(empty, |v, f| with(v, crate::blocks::FACE_NAMES[*f], "true"));
    if new == empty {
        return false;
    }
    s.set_block(dim, p, new);
    true
}
fn clear_vein() -> State {
    (0..6).fold(with(state::SCULK_VEIN, "waterlogged", "false"), |v, f| with(v, crate::blocks::FACE_NAMES[f], "false"))
}
/// Lets veins grow from a block over the surfaces around it, or only inside of it.
fn veins(s: &mut Server, dim: Dim, p: BlockPos, st: State, inside: bool) -> bool {
    let vein = info(st).block == block::SCULK_VEIN;
    let mut grown = false;
    for from in (0..6).filter(|f| !vein || has(st, *f)) {
        for to in (0..6).filter(|t| t / 2 != from / 2 && !(vein && has(st, *t))) {
            // around an inner corner, along the wall, around an outer corner
            let ways = [(p, to), (offset(p, to), from), (offset(offset(p, to), from), crate::redstone::opposite(to))];
            let n = if inside { 1 } else { 3 };
            if let Some((at, face)) = ways.into_iter().take(n).enumerate().find(|(i, w)| fits(s.world(dim), p, *w, *i == 2)).map(|w| w.1) {
                let old = s.block(dim, at);
                let base = if info(old).block == block::SCULK_VEIN {
                    old
                } else {
                    with(clear_vein(), "waterlogged", if is_water(old) { "true" } else { "false" })
                };
                s.set_block(dim, at, with(base, crate::blocks::FACE_NAMES[face], "true"));
                grown = true;
            }
        }
    }
    grown
}
fn fits(w: &World, from: BlockPos, (at, face): (BlockPos, usize), corner: bool) -> bool {
    let (old, wall) = (w.get(at), w.get(offset(at, face)));
    let back = crate::redstone::opposite(face);
    let eaten = matches!(info(wall).block, block::SCULK | block::SCULK_CATALYST | block::MOVING_PISTON);
    if eaten || !info(wall).face_sturdy(back) || has(old, face) || corner && info(w.get(offset(from, back))).face_sturdy(face) {
        return false;
    }
    let dry = info(old).fluid_kind() == 0;
    (dry || is_water(old)) && !block_in_tag(old, "fire") && (old == 0 || info(old).is(flag::REPLACEABLE) || info(old).block == block::SCULK_VEIN)
}
/// Where a charge goes next: over sculk, preferably to veins that still have something to eat.
fn next(w: &World, p: BlockPos) -> Option<BlockPos> {
    let all = (0..27).map(|i| (i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1));
    let mut around: Vec<BlockPos> = all.filter(|d| *d != (0, 0, 0) && (d.0 == 0 || d.1 == 0 || d.2 == 0)).collect();
    around.shuffle(&mut rand::rng());
    let open = |face: usize| !info(w.get(offset(p, face))).face_sturdy(crate::redstone::opposite(face));
    let mut found = None;
    for d in around {
        let q = (p.0 + d.0, p.1 + d.1, p.2 + d.2);
        let st = w.get(q);
        let sides: Vec<usize> = [(d.1, 0), (d.2, 2), (d.0, 4)].into_iter().filter(|a| a.0 != 0).map(|(a, f)| f + (a > 0) as usize).collect();
        if !is_sculk(st) || sides.len() > 1 && !sides.into_iter().any(open) {
            continue;
        }
        found = Some(q);
        if (0..6).any(|f| has(st, f) && block_in_tag(w.get(offset(q, f)), "sculk_replaceable")) {
            break;
        }
    }
    found
}
