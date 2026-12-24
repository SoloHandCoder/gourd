//! The fight on the main island of the End: exit portal, gateways, the pillars, and bringing the dragon back.
use super::crystal::{self, Crystal};
use super::{dragon, top};
use crate::blocks::offset;
use crate::bossbar::Bar;
use crate::entity::{Body, EntityId, Kind, distance};
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::{block, entity, info, state};
use gourd_protocol::{Nbt, Text, compound};
use gourd_world::{BlockPos, Dim};
use uuid::Uuid;

const END: Dim = Dim::End;
/// Where the dragon appears.
const SKY: BlockPos = (0, 128, 0);
/// Chunks around the middle that belong to the fight.
const ARENA: i32 = 8;

/// `java.util.Random`, which decides where things stand in a world.
pub(super) struct JavaRandom(u64);
impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        Self((seed as u64 ^ 0x5DEECE66D) & ((1 << 48) - 1))
    }
    fn next(&mut self, bits: u32) -> i32 {
        self.0 = self.0.wrapping_mul(0x5DEECE66D).wrapping_add(0xB) & ((1 << 48) - 1);
        (self.0 >> (48 - bits)) as i32
    }
    pub fn long(&mut self) -> i64 {
        ((self.next(32) as i64) << 32).wrapping_add(self.next(32) as i64)
    }
    fn below(&mut self, n: i32) -> i32 {
        if n & (n - 1) == 0 {
            return ((n as i64 * self.next(31) as i64) >> 31) as i32;
        }
        loop {
            let v = self.next(31);
            // the last incomplete round would favour small numbers
            if v.wrapping_sub(v % n).wrapping_add(n - 1) >= 0 {
                return v % n;
            }
        }
    }
    pub fn shuffled(&mut self, n: i32) -> Vec<i32> {
        let mut v: Vec<i32> = (0..n).collect();
        for i in (2..=v.len()).rev() {
            let j = self.below(i as i32) as usize;
            v.swap(i - 1, j);
        }
        v
    }
}

/// An obsidian pillar with a crystal on top.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spike {
    pub x: i32,
    pub z: i32,
    pub radius: i32,
    pub height: i32,
    pub guarded: bool,
}
pub(super) fn spikes(seed: i64) -> Vec<Spike> {
    let sizes = JavaRandom::new(JavaRandom::new(seed).long() & 65535).shuffled(10);
    let place = |(i, n): (usize, i32)| {
        let angle = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 10.0 * i as f64);
        let (x, z) = ((42.0 * angle.cos()).floor() as i32, (42.0 * angle.sin()).floor() as i32);
        Spike { x, z, radius: 2 + n / 3, height: 76 + n * 3, guarded: n == 1 || n == 2 }
    };
    sizes.into_iter().enumerate().map(place).collect()
}

/// Steps of summoning the dragon again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Start,
    Beams,
    Pillars,
    Dragon,
}
const STAGES: [&str; 4] = ["start", "preparing_to_summon_pillars", "summoning_pillars", "summoning_dragon"];

#[derive(Debug)]
pub struct Fight {
    /// The island has not been looked at yet.
    scan: bool,
    killed: bool,
    pub(super) previously: bool,
    stage: Option<(Stage, i32)>,
    /// The crystals that summon the dragon.
    summoners: Vec<Uuid>,
    dragon: Option<Uuid>,
    podium: Option<BlockPos>,
    /// Positions of future gateways, the next one last.
    gateways: Vec<i32>,
    bar: Option<Uuid>,
    /// Crystals left on the pillars.
    pub(super) crystals: usize,
    /// Ticks without a dragon.
    missing: u32,
    loaded: bool,
}
impl Default for Fight {
    fn default() -> Self {
        Self {
            scan: true,
            killed: false,
            previously: false,
            stage: None,
            summoners: vec![],
            dragon: None,
            podium: None,
            gateways: vec![],
            bar: None,
            crystals: 0,
            missing: 1200,
            loaded: false,
        }
    }
}
impl Fight {
    pub fn load(saved: Option<Nbt>, seed: i64) -> Self {
        let Some(n) = saved else { return Self { gateways: JavaRandom::new(seed).shuffled(20), ..Self::default() } };
        let flag = |k: &str, default: bool| n.i64(k).map_or(default, |v| v != 0);
        let stage = n.str("respawn_stage").and_then(|s| STAGES.iter().position(|n| *n == s));
        let stage = stage.map(|i| ([Stage::Start, Stage::Beams, Stage::Pillars, Stage::Dragon][i], n.i64("respawn_time").unwrap_or(0) as i32));
        Self {
            scan: flag("needs_state_scanning", true),
            killed: flag("dragon_killed", false),
            previously: flag("previously_killed", false),
            stage,
            summoners: n.get("respawn_crystals").map_or(&[][..], Nbt::as_list).iter().filter_map(Nbt::as_uuid).collect(),
            dragon: n.get("dragon_uuid").and_then(Nbt::as_uuid),
            podium: match n.get("exit_portal_location") {
                Some(Nbt::IntArray(p)) if p.len() == 3 => Some((p[0], p[1], p[2])),
                _ => None,
            },
            gateways: match n.get("gateways") {
                Some(Nbt::IntArray(a)) => a.clone(),
                Some(l) => l.as_list().iter().filter_map(|v| v.as_f64()).map(|v| v as i32).collect(),
                None => JavaRandom::new(seed).shuffled(20),
            },
            missing: 0,
            ..Self::default()
        }
    }
    pub fn save(&self) -> Nbt {
        let mut n = compound! {
            "needs_state_scanning" => self.scan,
            "dragon_killed" => self.killed,
            "previously_killed" => self.previously,
            "gateways" => self.gateways.iter().map(|g| Nbt::Int(*g)).collect::<Vec<_>>(),
            "respawn_time" => self.stage.map_or(0, |s| s.1),
        };
        if let Some((stage, _)) = self.stage {
            n.set("respawn_stage", STAGES[stage as usize]);
            n.set("respawn_crystals", self.summoners.iter().map(|u| Nbt::from(*u)).collect::<Vec<_>>());
        }
        if let Some(u) = self.dragon {
            n.set("dragon_uuid", u);
        }
        if let Some((x, y, z)) = self.podium {
            n.set("exit_portal_location", vec![x, y, z]);
        }
        n
    }
    pub(super) fn is_dragon(&self, b: &Body) -> bool {
        b.dim == END && self.dragon == Some(b.uuid)
    }
}

fn center() -> crate::entity::Vec3 {
    [0.0, SKY.1 as f64, 0.0]
}
/// The top of the exit portal, where the dragon sits.
pub(super) fn perch(s: &Server, dim: Dim) -> BlockPos {
    (0, top(s, dim, 0, 0), 0)
}
fn find(s: &Server, id: Uuid) -> Option<EntityId> {
    s.world(END).entities.values().find(|e| e.body.uuid == id && !e.removed).map(|e| e.body.id)
}

pub(super) fn tick(s: &mut Server) {
    let every = s.tick % 20 == 0;
    if every {
        show_bar(s);
    }
    if !s.players.values().any(|p| p.body.dim == END && !p.dead && distance(p.body.pos, center()) < 192.0) {
        return;
    }
    if every {
        let loaded = s.hold_chunks(END, (0, 0), ARENA, 100);
        s.bosses.fight.loaded = loaded;
    }
    if !s.bosses.fight.loaded {
        return;
    }
    if s.bosses.fight.scan {
        look_around(s);
        s.bosses.fight.scan = false;
    }
    if let Some((stage, time)) = s.bosses.fight.stage {
        summon(s, stage, time);
    }
    let f = &s.bosses.fight;
    if f.killed || f.stage.is_some() {
        return;
    }
    if f.dragon.is_some_and(|d| find(s, d).is_some()) {
        s.bosses.fight.missing = 0;
    } else {
        let f = &mut s.bosses.fight;
        f.missing += 1;
        if f.dragon.is_none() || f.missing > 1200 {
            let other = s.world(END).entities.values().find(|e| e.body.kind == entity::ENDER_DRAGON && !e.removed).map(|e| e.body.uuid);
            match other {
                Some(u) => s.bosses.fight.dragon = Some(u),
                None => _ = spawn_dragon(s),
            }
        }
    }
    if s.tick % 100 == 0 || s.bosses.fight.bar.is_none() {
        count_crystals(s);
    }
}

/// Finds out what happened here before the fight was known: worlds of other servers.
fn look_around(s: &mut Server) {
    let open = s.world(END).chunks.iter().filter(|(c, _)| c.0.abs() <= ARENA && c.1.abs() <= ARENA);
    let open = open.flat_map(|(_, c)| c.block_entities.values()).any(|b| b.kind == gourd_data::block_entity::END_PORTAL);
    s.bosses.fight.previously = open;
    if !open && find_podium(s).is_none() {
        build_podium(s, false);
    }
    let dragon = s.world(END).entities.values().find(|e| e.body.kind == entity::ENDER_DRAGON && !e.removed).map(|e| e.body.uuid);
    let f = &mut s.bosses.fight;
    f.dragon = dragon;
    f.killed = dragon.is_none() && open;
}
fn spawn_dragon(s: &mut Server) -> Option<EntityId> {
    let id = crate::mobs::spawn_with(s, END, [SKY.0 as f64, SKY.1 as f64, SKY.2 as f64], entity::ENDER_DRAGON, |_, m| m.persistent = true);
    let uuid = id.and_then(|id| s.body(id)).map(|b| b.uuid);
    let f = &mut s.bosses.fight;
    (f.dragon, f.killed, f.missing) = (uuid, false, 0);
    id
}
fn count_crystals(s: &mut Server) {
    let pillars = spikes(s.seed);
    let on =
        |b: &&Body| pillars.iter().any(|p| (b.pos[0].floor() as i32 - p.x).abs() <= p.radius && (b.pos[2].floor() as i32 - p.z).abs() <= p.radius);
    let n = crystal::all(s, END).filter(on).count();
    s.bosses.fight.crystals = n;
}

fn show_bar(s: &mut Server) {
    let f = &s.bosses.fight;
    let near = |p: &&crate::player::Player| p.body.dim == END && !p.dead && distance(p.body.pos, center()) < 192.0;
    let players = s.players.values().filter(near).map(|p| p.profile.uuid).collect();
    let visible = !f.killed && f.stage.is_none();
    let bar = match f.bar {
        Some(b) => b,
        None if f.scan || !visible => return,
        None => {
            let mut bar = Bar::new(Text::translate("entity.minecraft.ender_dragon", []));
            bar.look.color = 0;
            (bar.look.boss_music, bar.look.fog) = (true, true);
            let id = s.bossbars.add(bar);
            s.bosses.fight.bar = Some(id);
            id
        }
    };
    if let Some(b) = s.bossbars.get_mut(bar) {
        (b.players, b.visible) = (players, visible);
    }
}
/// The dragon tells about its health.
pub(super) fn update(s: &mut Server, id: EntityId, health: f32, max: f32) {
    let ours = s.body(id).is_some_and(|b| s.bosses.fight.is_dragon(b));
    if ours && let Some(b) = s.bosses.fight.bar.and_then(|b| s.bossbars.get_mut(b)) {
        b.look.progress = (health / max).clamp(0.0, 1.0);
    }
}
pub(super) fn killed(s: &mut Server, id: EntityId) {
    if !s.body(id).is_some_and(|b| s.bosses.fight.is_dragon(b)) {
        return;
    }
    update(s, id, 0.0, 1.0);
    s.bosses.fight.killed = true;
    show_bar(s);
    build_podium(s, true);
    if let Some(n) = s.bosses.fight.gateways.pop() {
        let angle = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 20.0 * n as f64);
        let p = ((96.0 * angle.cos()).floor() as i32, 75, (96.0 * angle.sin()).floor() as i32);
        s.level_event(END, p, 3000, 0, None);
        crate::portals::place_gateway(s, END, p, None);
    }
    if !s.bosses.fight.previously {
        let egg = perch(s, END);
        s.set_block(END, egg, state::DRAGON_EGG);
    }
    s.bosses.fight.previously = true;
}

// ---- exit portal ----

/// The exit portal is where four blocks of bedrock stand on top of each other.
fn find_podium(s: &mut Server) -> Option<BlockPos> {
    if s.bosses.fight.podium.is_none() {
        let c = s.world(END).chunk_at((0, 0, 0))?;
        let bedrock = |y: i32| info(c.get(0, y, 0)).block == block::BEDROCK;
        let y = c.height(0, 0, |st| info(st).block == block::BEDROCK) - 1;
        s.bosses.fight.podium = (y > 3 && (0..4).all(|i| bedrock(y - i))).then_some((0, y - 3, 0));
    }
    s.bosses.fight.podium
}
fn build_podium(s: &mut Server, open: bool) {
    let (x, y, z) = match find_podium(s) {
        Some(p) => p,
        None => {
            let mut y = top(s, END, 0, 0) - 1;
            while y > 63 && info(s.block(END, (0, y, 0))).block == block::BEDROCK {
                y -= 1;
            }
            (0, y.max(1), 0)
        }
    };
    s.bosses.fight.podium = Some((x, y, z));
    for (dx, dz) in (-4..=4i32).flat_map(|x| (-4..=4i32).map(move |z| (x, z))) {
        for dy in -1..=32i32 {
            let far = dx * dx + dy * dy + dz * dz;
            let inner = far < 7;
            if far > 12 {
                continue;
            }
            let st = match (dy.signum(), inner) {
                (-1, true) | (0, false) => state::BEDROCK,
                (-1, false) => state::END_STONE,
                (0, true) if open => state::END_PORTAL,
                _ => state::AIR,
            };
            s.set_quietly(END, (x + dx, y + dy, z + dz), st);
        }
    }
    (0..4).for_each(|i| s.set_quietly(END, (x, y + i, z), state::BEDROCK));
    for (face, name) in [(2, "north"), (3, "south"), (4, "west"), (5, "east")] {
        s.set_quietly(END, offset((x, y + 2, z), face), gourd_data::with(state::WALL_TORCH, "facing", name));
    }
}

// ---- summoning ----

/// Four crystals around the exit portal bring the dragon back.
pub fn try_respawn(s: &mut Server) {
    let f = &s.bosses.fight;
    if !f.killed || f.stage.is_some() || f.scan {
        return;
    }
    let Some((x, y, z)) = find_podium(s) else { return build_podium(s, true) };
    let spots = [(x, y + 1, z - 3), (x, y + 1, z + 3), (x - 3, y + 1, z), (x + 3, y + 1, z)];
    let there = spots.map(|p| crystal::all(s, END).find(|b| b.block_pos() == p).map(|b| b.uuid));
    let Some(list) = there.into_iter().collect::<Option<Vec<_>>>() else { return };
    // the old portal closes
    for (dx, dz) in (-3..=3).flat_map(|x| (-3..=3).map(move |z| (x, z))) {
        for dy in -1..4 {
            let p = (x + dx, y + dy, z + dz);
            if matches!(info(s.block(END, p)).block, block::BEDROCK | block::END_PORTAL) {
                s.set_quietly(END, p, state::END_STONE);
            }
        }
    }
    build_podium(s, false);
    let f = &mut s.bosses.fight;
    (f.summoners, f.stage) = (list, Some((Stage::Start, 0)));
    show_bar(s);
}
fn point(s: &mut Server, list: &[EntityId], to: Option<BlockPos>) {
    list.iter().for_each(|id| crystal::change(s, *id, |c| c.beam = to));
}

fn summon(s: &mut Server, stage: Stage, time: i32) {
    let list: Vec<EntityId> = s.bosses.fight.summoners.iter().filter_map(|u| find(s, *u)).collect();
    if list.len() < 4 {
        return stop(s);
    }
    let mut next = Some((stage, time + 1));
    let roar = |s: &Server| s.level_event(END, SKY, 3001, 0, None);
    match stage {
        Stage::Start => {
            point(s, &list, Some(SKY));
            next = Some((Stage::Beams, 0));
        }
        Stage::Beams if time < 100 => {
            if matches!(time, 0 | 50..=52 | 95..) {
                roar(s);
            }
        }
        Stage::Beams => next = Some((Stage::Pillars, 0)),
        Stage::Pillars => match (spikes(s.seed).get(time as usize / 40), time % 40) {
            (Some(p), 0) => point(s, &list, Some((p.x, p.height + 1, p.z))),
            (Some(p), 39) => {
                for (x, y, z) in (-10..=10).flat_map(|x| (-10..=10).flat_map(move |y| (-10..=10).map(move |z| (x, y, z)))) {
                    let q = (p.x + x, p.height + y, p.z + z);
                    if s.block(END, q) != 0 {
                        s.set_quietly(END, q, 0);
                    }
                }
                crate::combat::explode(s, END, [p.x as f64 + 0.5, p.height as f64, p.z as f64 + 0.5], 5.0, false, None);
                build_spike(s, p);
            }
            (None, _) => next = Some((Stage::Dragon, 0)),
            _ => {}
        },
        Stage::Dragon if time < 100 => {
            if time == 0 {
                point(s, &list, Some(SKY));
            }
            if time < 5 || time >= 80 {
                roar(s);
            }
        }
        Stage::Dragon => {
            next = None;
            if let Some(id) = spawn_dragon(s) {
                crate::progress::summoned(s, id, 192.0);
            }
            calm_pillars(s);
            for id in list {
                let Some(pos) = s.body(id).map(|b| b.pos) else { continue };
                super::remove(s, id);
                crate::combat::blast(s, END, pos, 6.0, id);
            }
            s.bosses.fight.summoners.clear();
            count_crystals(s);
        }
    }
    s.bosses.fight.stage = next;
    if next.is_none() {
        show_bar(s);
    }
}
fn stop(s: &mut Server) {
    s.bosses.fight.stage = None;
    let list: Vec<EntityId> = std::mem::take(&mut s.bosses.fight.summoners).into_iter().filter_map(|u| find(s, u)).collect();
    point(s, &list, None);
    calm_pillars(s);
    build_podium(s, true);
}
/// Crystals on pillars become normal again.
fn calm_pillars(s: &mut Server) {
    let safe = |e: &&crate::entity::Entity| matches!(&e.kind, Kind::Crystal(c) if c.safe);
    let list: Vec<EntityId> = s.world(END).entities.values().filter(safe).map(|e| e.body.id).collect();
    list.into_iter().for_each(|id| crystal::change(s, id, |c| (c.safe, c.beam) = (false, None)));
}
fn build_spike(s: &mut Server, p: &Spike) {
    let n = p.radius;
    let mut put = |q: BlockPos, st| {
        if s.block(END, q) != st {
            s.set_quietly(END, q, st);
        }
    };
    for (x, z) in (-n..=n).flat_map(|x| (-n..=n).map(move |z| (x, z))) {
        for y in 0..=p.height + 10 {
            let rock = x * x + z * z <= n * n + 1 && y < p.height;
            if rock || y > 65 {
                put((p.x + x, y, p.z + z), if rock { state::OBSIDIAN } else { state::AIR });
            }
        }
    }
    if p.guarded {
        for (x, y, z) in (-2..=2i32).flat_map(|x| (0..=3).flat_map(move |y| (-2..=2i32).map(move |z| (x, y, z)))) {
            let (ex, ez) = (x.abs() == 2 || y == 3, z.abs() == 2 || y == 3);
            if ex || ez {
                let on = [("north", ex && z != -2), ("south", ex && z != 2), ("west", ez && x != -2), ("east", ez && x != 2)];
                let bars = on.iter().fold(state::IRON_BARS, |s, (k, v)| gourd_data::with(s, k, if *v { "true" } else { "false" }));
                put((p.x + x, p.height + y, p.z + z), bars);
            }
        }
    }
    put((p.x, p.height, p.z), state::BEDROCK);
    let old: Vec<EntityId> = crystal::all(s, END).filter(|b| b.block_pos() == (p.x, p.height + 1, p.z)).map(|b| b.id).collect();
    old.into_iter().for_each(|id| super::remove(s, id));
    let at = [p.x as f64 + 0.5, p.height as f64 + 1.0, p.z as f64 + 0.5];
    crystal::spawn(s, END, at, Crystal { beam: Some(SKY), safe: true, ..Default::default() });
}

/// A crystal of any dimension is gone.
pub(super) fn crystal_destroyed(s: &mut Server, id: EntityId, cause: Cause) {
    let Some(b) = s.body(id).filter(|b| b.dim == END) else { return };
    let uuid = b.uuid;
    if s.bosses.fight.stage.is_some() && s.bosses.fight.summoners.contains(&uuid) {
        return stop(s);
    }
    count_crystals(s);
    dragon::crystal_destroyed(s, id, cause);
}
