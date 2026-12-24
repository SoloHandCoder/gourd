//! Raids on villages, patrols of pillagers, and the wandering trader.
//!
//! What belongs to one illager (`RaidId`, `Wave`, `PatrolLeader`, `patrol_target`...) is in its NBT, as vanilla saves it.
use super::{acts, spawn_with, village};
use crate::bossbar::Bar;
use crate::entity::{Body, EntityId, Vec3, distance};
use crate::level::{read_data, read_dim_data, write_data, write_dim_data};
use crate::player::GameMode;
use crate::progress::Facts;
use crate::server::Server;
use crate::survival;
use crate::world::World;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{ADVANCEMENTS, BIOMES, block_in_tag, effect, enchantment, entity as e, flag, in_tag, info, name_of, sound};
use gourd_protocol::{ItemStack, Nbt, Packet, Text, compound};
use gourd_world::{BlockPos, Dim, Storage};
use rand::{random_range, seq::IteratorRandom};
use std::sync::LazyLock;
use uuid::Uuid;

/// Ticks before each wave.
const PAUSE: i32 = 300;
const TIMEOUT: i64 = 48000;
/// Blocks around the centre that belong to a raid.
const REACH: f64 = 96.0;
/// Raiders this far away are out.
const LOST: f64 = 112.0;
const MAX_OMEN: i32 = 5;
/// Kind, and how many of them come in each wave. The first number is never used.
const WAVES: [(u16, [i32; 8]); 5] = [
    (e::VINDICATOR, [0, 0, 2, 0, 1, 4, 2, 5]),
    (e::EVOKER, [0, 0, 0, 0, 0, 1, 1, 2]),
    (e::PILLAGER, [0, 4, 3, 3, 4, 4, 4, 2]),
    (e::WITCH, [0, 0, 0, 0, 3, 0, 0, 1]),
    (e::RAVAGER, [0, 0, 0, 1, 0, 1, 0, 2]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ongoing,
    Victory,
    Loss,
    Stopped,
}
const STATUS: [&str; 4] = ["ongoing", "victory", "loss", "stopped"];

#[derive(Debug)]
pub struct Raid {
    pub id: i32,
    pub dim: Dim,
    pub center: BlockPos,
    pub status: Status,
    started: bool,
    active: bool,
    ticks: i64,
    /// Strength of the omen that brought it, 1 to 5.
    pub omen: i32,
    /// Waves that have come, and how many there will be.
    pub waves: i32,
    pub groups: i32,
    /// Ticks until the next wave.
    pub pause: i32,
    after: i32,
    celebration: i32,
    total_health: f32,
    pub heroes: Vec<Uuid>,
    /// Living raiders. Counted again once a second.
    pub members: Vec<EntityId>,
    spot: Option<BlockPos>,
    bar: Option<Uuid>,
}
#[derive(Default)]
pub struct Raids {
    pub list: Vec<Raid>,
    next: i32,
    /// Ticks until a patrol may come.
    patrol: i32,
    trader: Trader,
}
/// When the wandering trader comes: ticks left, and percent.
#[derive(Clone, Copy, Debug)]
struct Trader {
    delay: i32,
    chance: i32,
}
impl Default for Trader {
    fn default() -> Self {
        Self { delay: 24000, chance: 25 }
    }
}

fn groups(difficulty: i32) -> i32 {
    [0, 3, 5, 7][difficulty.clamp(0, 3) as usize]
}
impl Raid {
    fn new(id: i32, dim: Dim, center: BlockPos, difficulty: i32) -> Self {
        Self {
            id,
            dim,
            center,
            status: Status::Ongoing,
            started: false,
            active: true,
            ticks: 0,
            omen: 0,
            waves: 0,
            groups: groups(difficulty),
            pause: PAUSE,
            after: 0,
            celebration: 0,
            total_health: 0.0,
            heroes: vec![],
            members: vec![],
            spot: None,
            bar: None,
        }
    }
    fn more_waves(&self) -> bool {
        if self.omen > 1 { self.waves <= self.groups } else { self.waves != self.groups }
    }
    fn covers(&self, dim: Dim, pos: Vec3) -> bool {
        self.active && self.dim == dim && self.status != Status::Stopped && distance(middle(self.center), pos) < REACH
    }
    fn save(&self) -> Nbt {
        let (x, y, z) = self.center;
        compound! {
            "id" => self.id,
            "started" => self.started,
            "active" => self.active,
            "ticks_active" => self.ticks,
            "raid_omen_level" => self.omen,
            "groups_spawned" => self.waves,
            "cooldown_ticks" => self.pause,
            "post_raid_ticks" => self.after,
            "total_health" => self.total_health,
            "group_count" => self.groups,
            "status" => STATUS[self.status as usize],
            "center" => Nbt::IntArray(vec![x, y, z]),
            "heroes_of_the_village" => self.heroes.iter().map(|h| super::save::from_uuid(*h)).collect::<Vec<Nbt>>(),
        }
    }
    fn load(dim: Dim, n: &Nbt) -> Option<Self> {
        let int = |k: &str| n.i64(k).unwrap_or(0) as i32;
        let Some(Nbt::IntArray(c)) = n.get("center") else { return None };
        let status = STATUS.iter().position(|s| Some(*s) == n.str("status"))?;
        Some(Self {
            status: [Status::Ongoing, Status::Victory, Status::Loss, Status::Stopped][status],
            started: int("started") != 0,
            active: int("active") != 0,
            ticks: n.i64("ticks_active").unwrap_or(0),
            omen: int("raid_omen_level").clamp(0, MAX_OMEN),
            waves: int("groups_spawned").clamp(0, 8),
            groups: int("group_count").clamp(0, 7),
            pause: int("cooldown_ticks").clamp(0, PAUSE),
            after: int("post_raid_ticks"),
            total_health: n.f64("total_health").unwrap_or(0.0) as f32,
            heroes: n.get("heroes_of_the_village").map_or(&[][..], Nbt::as_list).iter().filter_map(super::save::uuid).collect(),
            ..Self::new(int("id"), dim, (*c.first()?, *c.get(1)?, *c.get(2)?), 0)
        })
    }
}
impl Raids {
    pub fn load(storage: &dyn Storage) -> Self {
        let mut out = Self { patrol: 12000, ..Self::default() };
        let ok = |r: anyhow::Result<Option<Nbt>>| r.inspect_err(|e| tracing::error!("could not read saved raids: {e:#}")).ok().flatten();
        for dim in Dim::ALL {
            let Some(n) = ok(read_dim_data(storage, dim, "raids")) else { continue };
            out.next = out.next.max(n.i64("next_id").unwrap_or(0) as i32);
            out.list.extend(n.get("raids").map_or(&[][..], Nbt::as_list).iter().filter_map(|r| Raid::load(dim, r)));
        }
        if let Some(n) = ok(read_data(storage, "wandering_trader")) {
            out.trader.delay = n.i64("spawn_delay").unwrap_or(24000) as i32;
            out.trader.chance = n.i64("spawn_chance").unwrap_or(25) as i32;
        }
        out
    }
    pub fn save(&self, storage: &dyn Storage, tick: u64) -> anyhow::Result<()> {
        for dim in Dim::ALL {
            let list: Vec<Nbt> = self.list.iter().filter(|r| r.dim == dim).map(Raid::save).collect();
            // vanilla has such a file for every dimension; we only touch it when there is something to say
            if !list.is_empty() || read_dim_data(storage, dim, "raids")?.is_some_and(|n| !n.get("raids").map_or(&[][..], Nbt::as_list).is_empty()) {
                write_dim_data(storage, dim, "raids", compound! { "raids" => list, "next_id" => self.next.max(1), "tick" => tick as i32 })?;
            }
        }
        write_data(storage, "wandering_trader", compound! { "spawn_delay" => self.trader.delay, "spawn_chance" => self.trader.chance })
    }
    pub fn at(&self, dim: Dim, pos: Vec3) -> Option<&Raid> {
        let near = self.list.iter().filter(|r| r.covers(dim, pos));
        near.min_by(|a, b| distance(middle(a.center), pos).total_cmp(&distance(middle(b.center), pos)))
    }
}
fn middle(p: BlockPos) -> Vec3 {
    [p.0 as f64 + 0.5, p.1 as f64 + 0.5, p.2 as f64 + 0.5]
}

/// The banner of illager captains, as the advancement for killing one describes it.
static BANNER: LazyLock<ItemStack> = LazyLock::new(|| {
    let head =
        &ADVANCEMENTS["adventure/voluntary_exile"]["criteria"]["voluntary_exile"]["conditions"]["entity"]["predicate"]["minecraft:equipment"]["head"];
    let mut components = Nbt::from_json(&head["components"]);
    components.set("minecraft:rarity", "uncommon");
    components.set("minecraft:tooltip_display", compound! { "hidden_components" => vec![Nbt::from("minecraft:banner_patterns")] });
    ItemStack::from_nbt(&compound! { "id" => head["items"].as_str().unwrap_or("minecraft:white_banner"), "count" => 1, "components" => components })
});
pub fn is_banner(i: &ItemStack) -> bool {
    i.id == BANNER.id && i.stacks_with(&BANNER)
}
/// Does this one lead a patrol or a wave?
pub fn is_captain(b: &Body) -> bool {
    b.nbt.i64("PatrolLeader").unwrap_or(0) != 0 && is_banner(&b.equipment[5])
}
/// Is this one busy with a raid?
pub fn in_raid(b: &Body) -> bool {
    b.nbt.i64("RaidId").is_some()
}
fn promote(b: &mut Body) {
    b.nbt.set("PatrolLeader", true);
    b.nbt.set("Patrolling", true);
    b.equipment[5] = BANNER.clone();
    let mut chances = b.nbt.get("drop_chances").cloned().unwrap_or(Nbt::Compound(vec![]));
    chances.set("head", 2.0f32);
    b.nbt.set("drop_chances", chances);
}
/// Illagers that appear by themselves: some lead others.
pub fn finish_spawn(b: &mut Body) {
    if !in_tag("entity_type", "raiders", b.kind) {
        return;
    }
    if !matches!(b.kind, e::WITCH | e::RAVAGER) && random_range(0.0..1.0) < 0.06 {
        promote(b);
    }
    b.nbt.set("CanJoinRaid", b.kind != e::WITCH);
}

/// Once per tick.
pub fn tick(s: &mut Server) {
    omens(s);
    for i in (0..s.raids.list.len()).rev() {
        if !s.rules.raids {
            stop(s, i);
        }
        run(s, i);
        if s.raids.list[i].status == Status::Stopped {
            let r = s.raids.list.remove(i);
            r.bar.map(|b| s.bossbars.remove(b));
            for id in raiders(s.world(r.dim), r.id) {
                release(s, id);
            }
        }
    }
    if s.config.spawn_mobs && s.rules.spawn_mobs {
        if s.rules.spawn_monsters && s.rules.spawn_patrols && s.difficulty() > 0 {
            patrols(s);
        }
        if s.rules.spawn_wandering_traders && s.tick.is_multiple_of(1200) {
            traders(s);
        }
    }
    if s.tick.is_multiple_of(20) {
        visits(s);
    }
}
fn stop(s: &mut Server, i: usize) {
    s.raids.list[i].status = Status::Stopped;
}
/// A raider goes back to an ordinary life.
fn release(s: &mut Server, id: EntityId) {
    let Some(x) = s.entity_mut(id) else { return };
    x.body.nbt.remove("RaidId");
    x.body.nbt.remove("Wave");
    if let Some(m) = x.mob_mut() {
        m.ai.errand = None;
    }
}
fn raiders(w: &World, raid: i32) -> Vec<EntityId> {
    let mine = w.entities.values().filter(|x| !x.removed && x.body.nbt.i64("RaidId") == Some(raid as i64) && x.mob().is_some_and(super::Mob::alive));
    mine.map(|x| x.body.id).collect()
}

/// A bad omen turns into the omen of a raid in a village, and that into a raid.
fn omens(s: &mut Server) {
    let level = |p: &crate::player::Player, kind| crate::effects::level(&p.body, kind);
    let some: Vec<EntityId> = s
        .players
        .values()
        .filter(|p| !p.dead && p.gamemode != GameMode::Spectator)
        .filter(|p| !p.body.living.effects.is_empty())
        .map(|p| p.body.id)
        .collect();
    for id in some {
        let Some(p) = s.players.get(&id) else { continue };
        let (dim, pos, at) = (p.body.dim, p.body.pos, p.body.block_pos());
        if let Some(l) = level(p, effect::BAD_OMEN)
            && s.tick.is_multiple_of(10)
            && s.difficulty() > 0
            && s.raids.at(dim, pos).is_none_or(|r| r.omen < MAX_OMEN)
            && village::near(s, dim, at, 4)
        {
            crate::effects::clear(s, id, Some(effect::BAD_OMEN));
            survival::add_effect(s, id, effect::RAID_OMEN, l, 600);
            if let Some(p) = s.players.get_mut(&id) {
                p.saved.set("raid_omen_position", Nbt::IntArray(vec![at.0, at.1, at.2]));
            }
            continue;
        }
        let last = p.body.living.effects.iter().any(|e| e.id == effect::RAID_OMEN && e.ticks == 1);
        if let Some(l) = level(p, effect::RAID_OMEN).filter(|_| last) {
            let saved = p.saved.get("raid_omen_position").cloned();
            if let Some(p) = s.players.get_mut(&id) {
                p.saved.remove("raid_omen_position");
            }
            crate::effects::clear(s, id, Some(effect::RAID_OMEN));
            if let Some(Nbt::IntArray(c)) = saved
                && let [x, y, z] = c[..]
            {
                begin(s, id, dim, (x, y, z), l + 1);
            }
        }
    }
}
/// Starts a raid, or makes the one going on stronger.
pub fn begin(s: &mut Server, player: EntityId, dim: Dim, at: BlockPos, omen: i32) {
    if !s.rules.raids || dim == Dim::Nether || s.difficulty() == 0 {
        return;
    }
    let center = village::center(s, dim, at).unwrap_or(at);
    let found = s.raids.at(dim, middle(center)).map(|r| r.id);
    let id = found.unwrap_or_else(|| {
        s.raids.next = s.raids.next.max(1) + 1;
        let r = Raid::new(s.raids.next, dim, center, s.difficulty());
        s.raids.list.push(r);
        s.raids.next
    });
    let Some(r) = s.raids.list.iter_mut().find(|r| r.id == id) else { return };
    r.omen = (r.omen + omen).clamp(0, MAX_OMEN);
    if r.waves == 0 {
        crate::progress::count(s, player, "raid_trigger", 1);
        crate::progress::trigger(s, player, "voluntary_exile", Facts::default());
    }
}

fn run(s: &mut Server, i: usize) {
    let now = s.tick;
    let r = &s.raids.list[i];
    let (dim, center) = (r.dim, r.center);
    if r.bar.is_none() && r.status != Status::Stopped {
        let mut bar = Bar::new(Text::translate("event.minecraft.raid", []));
        (bar.look.color, bar.look.style, bar.look.progress) = (2, 2, 0.0);
        let id = s.bossbars.add(bar);
        s.raids.list[i].bar = Some(id);
    }
    match s.raids.list[i].status {
        Status::Stopped => return,
        Status::Ongoing => {}
        Status::Victory | Status::Loss => {
            let r = &mut s.raids.list[i];
            r.celebration += 1;
            if r.celebration >= 600 {
                return stop(s, i);
            }
            if r.celebration % 20 == 1 {
                let won = r.status == Status::Victory;
                let name = if won { "event.minecraft.raid.victory.full" } else { "event.minecraft.raid.defeat.full" };
                show(s, i, Text::translate(name, []), won.then_some(0.0));
            }
            return;
        }
    }
    let active = s.world(dim).chunk_at(center).is_some();
    s.raids.list[i].active = active;
    if s.difficulty() == 0 {
        return stop(s, i);
    }
    if !active {
        if let Some(b) = s.raids.list[i].bar.and_then(|b| s.bossbars.get_mut(b)) {
            b.visible = false;
        }
        return;
    }
    s.raids.list[i].ticks += 1;
    if s.raids.list[i].ticks >= TIMEOUT {
        return stop(s, i);
    }
    if now.is_multiple_of(20) {
        if !village::near(s, dim, center, 4) {
            match village::center(s, dim, center) {
                Some(c) => s.raids.list[i].center = c,
                None if s.raids.list[i].waves > 0 => {
                    s.raids.list[i].status = Status::Loss;
                    return;
                }
                None => return stop(s, i),
            }
        }
        lead(s, i);
    }
    let r = &mut s.raids.list[i];
    let alive = r.members.len();
    if alive == 0 && r.more_waves() {
        if r.pause <= 0 {
            if r.waves > 0 {
                r.pause = PAUSE;
            }
        } else {
            let look = r.spot.is_none() && r.pause % 5 == 0;
            r.pause -= 1;
            let (pause, done) = (r.pause, (PAUSE - r.pause) as f32 / PAUSE as f32);
            if look {
                s.raids.list[i].spot = place(s, i, 8);
            }
            if pause % 20 == 0 {
                show(s, i, Text::translate("event.minecraft.raid", []), Some(done));
            }
            if pause == 0 {
                match s.raids.list[i].spot.take().or_else(|| place(s, i, 100)) {
                    Some(at) => wave(s, i, at),
                    None => return stop(s, i),
                }
            }
        }
        return;
    }
    if r.started && !r.more_waves() && alive == 0 {
        r.after += 1;
        if r.after >= 40 {
            win(s, i);
        }
    }
}
fn win(s: &mut Server, i: usize) {
    let r = &mut s.raids.list[i];
    r.status = Status::Victory;
    let (heroes, level) = (r.heroes.clone(), (r.omen - 1).max(0));
    let there = s.players.values().filter(|p| heroes.contains(&p.profile.uuid) && p.gamemode != GameMode::Spectator && !p.dead);
    for id in there.map(|p| p.body.id).collect::<Vec<_>>() {
        survival::add_effect(s, id, effect::HERO_OF_THE_VILLAGE, level, 48000);
        crate::progress::count(s, id, "raid_win", 1);
        crate::progress::trigger(s, id, "hero_of_the_village", Facts::default());
    }
}
/// Name and progress of the bar, for everyone near.
fn show(s: &mut Server, i: usize, name: Text, progress: Option<f32>) {
    let r = &s.raids.list[i];
    let near = s.players.values().filter(|p| !p.dead && r.covers(p.body.dim, p.body.pos)).map(|p| p.profile.uuid).collect();
    if let Some(b) = r.bar.and_then(|b| s.bossbars.get_mut(b)) {
        (b.visible, b.players, b.look.name) = (true, near, name);
        b.look.progress = progress.unwrap_or(b.look.progress).clamp(0.0, 1.0);
    }
}
/// Counts the raiders, sends them to the village and shows how they are.
fn lead(s: &mut Server, i: usize) {
    let r = &s.raids.list[i];
    let (dim, id, wave, center) = (r.dim, r.id, r.waves, middle(r.center));
    let w = s.world(dim);
    let mut members = raiders(w, id);
    let prey: Vec<Vec3> = village::people(s, dim, center, REACH);
    // others who happen to be around join
    if wave > 0 {
        let free = w.entities.values().filter(|x| {
            let b = &x.body;
            b.nbt.i64("CanJoinRaid") == Some(1)
                && !in_raid(b)
                && !x.removed
                && distance(b.pos, center) < REACH
                && x.mob().is_some_and(super::Mob::alive)
        });
        let free: Vec<EntityId> = free.map(|x| x.body.id).collect();
        for m in &free {
            if let Some(b) = s.body_mut(*m) {
                b.nbt.set("RaidId", id);
                b.nbt.set("Wave", wave);
            }
            s.raids.list[i].total_health += s.mob(*m).map_or(0.0, |m| m.health);
        }
        members.extend(free);
    }
    let mut health = 0.0;
    members.retain(|m| {
        let Some(x) = s.entity_mut(*m) else { return false };
        let pos = x.body.pos;
        let Some(m) = x.mob_mut() else { return false };
        if distance(pos, center) >= LOST {
            let id = x.body.id;
            release(s, id);
            return false;
        }
        health += m.health;
        // to whoever is closest, else into the village; long ways in pieces
        let to = prey.iter().min_by(|a, b| distance(**a, pos).total_cmp(&distance(**b, pos))).copied().unwrap_or(center);
        let d = distance(to, pos);
        m.ai.errand = (d > 2.0).then(|| if d > 20.0 { std::array::from_fn(|i| pos[i] + (to[i] - pos[i]) * 16.0 / d) } else { to });
        true
    });
    for m in &members {
        ground(s, *m);
    }
    let left = members.len();
    let r = &mut s.raids.list[i];
    r.members = members;
    let progress = (left > 0).then(|| health / r.total_health.max(1.0));
    let mut name = Text::translate("event.minecraft.raid", []);
    if (1..=2).contains(&left) {
        name = name.append(" - ".into()).append(Text::translate("event.minecraft.raid.raiders_remaining", [(left as i32).to_string().into()]));
    }
    show(s, i, name, progress);
}
/// Errands across hills end on the ground.
fn ground(s: &mut Server, id: EntityId) {
    let Some(x) = s.entity(id) else { return };
    let (dim, y) = (x.body.dim, x.body.pos[1]);
    let Some(to) = x.mob().and_then(|m| m.ai.errand) else { return };
    let Some(top) = s.world(dim).chunk_at(crate::entity::block_pos(to)).map(|c| c.surface(to[0].floor() as i32, to[2].floor() as i32) as f64) else {
        return;
    };
    if (top - y).abs() < 16.0
        && let Some(m) = s.mob_mut(id)
    {
        m.ai.errand = Some([to[0], if (to[1] - top).abs() < 1.0 { to[1] } else { top }, to[2]]);
    }
}

/// Where the next wave appears: closer to the village the less time is left.
fn place(s: &Server, i: usize, tries: i32) -> Option<BlockPos> {
    let r = &s.raids.list[i];
    let seconds = r.pause / 20;
    let far = 0.22 * seconds as f64 - 0.24;
    let start = random_range(0.0..std::f64::consts::TAU);
    let (w, (cx, cy, cz)) = (s.world(r.dim), r.center);
    (0..tries).find_map(|n| {
        let a = start + std::f64::consts::PI * n as f64 / 8.0;
        let off = |c: f64| (c * 32.0 * far).floor() as i32 + random_range(0..3) * far.floor() as i32;
        let (x, z) = (cx + off(a.cos()), cz + off(a.sin()));
        let y = w.chunk_at((x, 0, z))?.surface(x, z);
        let p = (x, y, z);
        let fine = (y - cy).abs() <= 96 && (seconds <= 7 || !village::near(s, r.dim, p, 4)) && standing(w, p, 3);
        (fine && w.near.contains((x >> 4, z >> 4))).then_some(p)
    })
}
/// Solid ground with free space above.
fn standing(w: &World, (x, y, z): BlockPos, height: i32) -> bool {
    let below = w.get((x, y - 1, z));
    let free = |y| {
        let st = w.get((x, y, z));
        info(st).collision == 0 && info(st).fluid_kind() == 0
    };
    info(below).is(flag::FULL_COLLISION) && !block_in_tag(below, "leaves") && (y..y + height).all(free)
}

fn wave(s: &mut Server, i: usize, at: BlockPos) {
    let difficulty = s.difficulty();
    let r = &mut s.raids.list[i];
    let bonus = r.waves == r.groups;
    let n = r.waves + 1;
    (r.waves, r.started, r.total_health) = (n, true, 0.0);
    let (dim, raid, omen, normal) = (r.dim, r.id, r.omen, if bonus { r.groups } else { n });
    let pos = [at.0 as f64 + 0.5, at.1 as f64, at.2 as f64 + 0.5];
    let mut led = false;
    let mut members = vec![];
    let recruit = |s: &mut Server, kind: u16, leads: bool| {
        spawn_with(s, dim, pos, kind, |b, m| {
            b.nbt.set("RaidId", raid);
            b.nbt.set("Wave", n);
            b.nbt.set("CanJoinRaid", true);
            m.small = false;
            if leads {
                promote(b);
            } else if kind == e::VINDICATOR && random_range(0.0..1.0) < [0.0, 0.0, 0.1, 0.25, 0.5, 0.75][omen.clamp(0, 5) as usize] {
                let sharp = if n > groups(2) {
                    5
                } else if n > groups(1) {
                    2
                } else {
                    1
                };
                crate::stats::set_enchantments(&mut b.equipment[0], &[(enchantment::SHARPNESS, sharp)]);
            }
        })
    };
    for (kind, counts) in WAVES {
        let extra = match kind {
            e::VINDICATOR | e::PILLAGER if difficulty == 1 => random_range(0..2),
            e::VINDICATOR | e::PILLAGER => difficulty - 1,
            e::WITCH if difficulty > 1 && n > 2 && n != 4 => 1,
            e::RAVAGER if difficulty > 1 && bonus => 1,
            _ => 0,
        };
        let count = counts[normal.clamp(1, 7) as usize] + if extra > 0 { random_range(0..=extra) } else { 0 };
        for k in 0..count {
            let leads = !led && !matches!(kind, e::WITCH | e::RAVAGER);
            let Some(one) = recruit(s, kind, leads) else { continue };
            led |= leads;
            members.push(one);
            let rider = match n {
                _ if kind != e::RAVAGER => None,
                _ if n == groups(2) => Some(e::PILLAGER),
                _ if n >= groups(3) => Some(if k == 0 { e::EVOKER } else { e::VINDICATOR }),
                _ => None,
            };
            if let Some(rider) = rider.and_then(|k| recruit(s, k, false)) {
                super::mount(s, rider, one);
                members.push(rider);
            }
        }
    }
    let health = members.iter().filter_map(|m| s.mob(*m)).map(|m| m.health).sum();
    let r = &mut s.raids.list[i];
    (r.members, r.total_health) = (members, health);
    show(s, i, Text::translate("event.minecraft.raid", []), Some(1.0));
    horn(s, i, middle(at));
}
/// Everyone near hears where they come from.
fn horn(s: &Server, i: usize, at: Vec3) {
    let r = &s.raids.list[i];
    for p in s.players.values().filter(|p| p.body.dim == r.dim) {
        let b = p.body.pos;
        let (dx, dz) = (at[0] - b[0], at[2] - b[2]);
        let d = dx.hypot(dz).max(0.01);
        if d <= 64.0 || r.covers(r.dim, b) {
            let from = [b[0] + dx * 13.0 / d, b[1], b[2] + dz * 13.0 / d].map(|c| (c * 8.0) as i32);
            let k = Packet::new(s2c::SOUND).varint(sound::EVENT_RAID_HORN as i32 + 1).varint(6);
            p.send(k.i32(from[0]).i32(from[1]).i32(from[2]).f32(64.0).f32(1.0).i64(rand::random()));
        }
    }
}
/// A raider died; `by` is the account of the player who did it.
pub fn died(s: &mut Server, id: EntityId, by: Option<Uuid>) {
    let Some(raid) = s.body(id).and_then(|b| b.nbt.i64("RaidId")) else { return };
    if let Some(r) = s.raids.list.iter_mut().find(|r| r.id as i64 == raid) {
        r.members.retain(|m| *m != id);
        r.heroes.extend(by.filter(|b| !r.heroes.contains(b)));
    }
}

// ---- patrols

fn patrols(s: &mut Server) {
    s.raids.patrol -= 1;
    if s.raids.patrol > 0 {
        return;
    }
    s.raids.patrol += 12000 + random_range(0..1200);
    let day = super::sky_darkness(s.day_time) < 4;
    if !day || random_range(0..5) != 0 {
        return;
    }
    let Some(p) = s.players.values().filter(|p| p.body.dim == Dim::Overworld).choose(&mut rand::rng()) else { return };
    if p.gamemode != GameMode::Spectator {
        let at = p.body.block_pos();
        patrol(s, at);
    }
}
/// A patrol appears somewhere around a place. Returns its members.
pub fn patrol(s: &mut Server, around: BlockPos) -> Vec<EntityId> {
    let dim = Dim::Overworld;
    if village::near(s, dim, around, 2) {
        return vec![];
    }
    let side = || random_range(24..48) * if rand::random() { 1 } else { -1 };
    let (mut x, mut z) = (around.0 + side(), around.2 + side());
    let w = s.world(dim);
    let biome = |x, z| Some(w.chunk_at((x, 0, z))?.biome(x, around.1, z));
    let allowed =
        |b: u16| BIOMES[name_of("worldgen/biome", b)]["attributes"]["minecraft:gameplay/can_pillager_patrol_spawn"].as_bool() != Some(false);
    if [(-10, -10), (10, -10), (-10, 10), (10, 10)].iter().any(|(dx, dz)| w.chunk_at((x + dx, 0, z + dz)).is_none())
        || !biome(x, z).is_some_and(allowed)
    {
        return vec![];
    }
    let mut members = vec![];
    for i in 0..s.difficulty() + 2 {
        let w = s.world(dim);
        let Some(c) = w.chunk_at((x, 0, z)) else { break };
        let y = c.surface(x, z);
        if standing(w, (x, y, z), 2) && c.light(x, y, z).1 <= 8 {
            let target = [random_range(-500..500), random_range(-500..500)];
            members.extend(spawn_with(s, dim, [x as f64 + 0.5, y as f64, z as f64 + 0.5], e::PILLAGER, |b, _| {
                b.nbt.set("CanJoinRaid", true);
                b.nbt.set("Patrolling", true);
                if i == 0 {
                    promote(b);
                    b.nbt.set("patrol_target", Nbt::IntArray(vec![x + target[0], y, z + target[1]]));
                }
            }));
        } else if i == 0 {
            break;
        }
        x += random_range(-4..=4);
        z += random_range(-4..=4);
    }
    members
}

// ---- the wandering trader

fn traders(s: &mut Server) {
    let t = &mut s.raids.trader;
    t.delay -= 1200;
    if t.delay > 0 {
        return;
    }
    let chance = t.chance;
    *t = Trader { delay: 24000, chance: (chance + 25).clamp(25, 75) };
    if random_range(0..100) > chance {
        return;
    }
    let Some(p) = s.players.values().filter(|p| p.body.dim == Dim::Overworld).choose(&mut rand::rng()).map(|p| p.body.block_pos()) else {
        s.raids.trader.chance = 25;
        return;
    };
    if random_range(0..10) == 0 && visit(s, p).is_some() {
        s.raids.trader.chance = 25;
    }
}
fn spot(w: &World, around: BlockPos, reach: i32) -> Option<BlockPos> {
    (0..10).find_map(|_| {
        let (x, z) = (around.0 + random_range(-reach..reach), around.2 + random_range(-reach..reach));
        let p = (x, w.chunk_at((x, 0, z))?.surface(x, z), z);
        standing(w, p, 2).then_some(p)
    })
}
/// A trader comes with two llamas.
pub fn visit(s: &mut Server, around: BlockPos) -> Option<EntityId> {
    let dim = Dim::Overworld;
    let w = s.world(dim);
    let at = spot(w, around, 48)?;
    if in_tag("worldgen/biome", "without_wandering_trader_spawns", w.chunk_at(at)?.biome(at.0, at.1, at.2)) {
        return None;
    }
    let feet = |p: BlockPos| [p.0 as f64 + 0.5, p.1 as f64, p.2 as f64 + 0.5];
    let trader = spawn_with(s, dim, feet(at), e::WANDERING_TRADER, |b, _| {
        b.nbt.set("DespawnDelay", 48000);
        b.nbt.set("wander_target", Nbt::IntArray(vec![around.0, around.1, around.2]));
    })?;
    for _ in 0..2 {
        let Some(p) = spot(s.world(dim), at, 4) else { continue };
        let llama = spawn_with(s, dim, feet(p), e::TRADER_LLAMA, |b, m| {
            m.age = m.age.max(0);
            b.nbt.set("DespawnDelay", 47999);
        });
        if let Some(l) = llama {
            crate::devices::leash::tie(s, l, trader);
        }
    }
    Some(trader)
}
/// Traders leave after two days, and hide at night.
fn visits(s: &mut Server) {
    let night = super::sky_darkness(s.day_time) >= 4;
    let busy: Vec<EntityId> = s.players.values().filter_map(|p| Some(crate::containers::merchant(p)?.0)).collect();
    for i in 0..s.worlds.len() {
        let w = &s.worlds[i];
        let some = w
            .entities
            .values()
            .filter(|x| matches!(x.body.kind, e::WANDERING_TRADER | e::TRADER_LLAMA) && !x.removed && w.near.contains(x.body.chunk()));
        // llamas first: they are gone before anybody could miss the lead
        let mut some: Vec<(bool, EntityId)> = some.map(|x| (x.body.kind == e::WANDERING_TRADER, x.body.id)).collect();
        some.sort();
        for (_, id) in some {
            let Some(x) = s.entity(id) else { continue };
            let (b, Some(m)) = (&x.body, x.mob()) else { continue };
            let left = b.nbt.i64("DespawnDelay").unwrap_or(if b.kind == e::TRADER_LLAMA { 47999 } else { 0 });
            let holder = b.leash.and_then(|l| s.body(l.holder)).map(|h| (h.kind, h.nbt.i64("DespawnDelay").unwrap_or(0)));
            let left = if b.kind == e::TRADER_LLAMA {
                let stays = m.tame || m.persistent || !b.passengers.is_empty() || holder.is_some_and(|h| h.0 != e::WANDERING_TRADER);
                match holder {
                    _ if stays => continue,
                    Some((_, theirs)) if theirs > 0 => theirs - 20,
                    _ => left - 20,
                }
            } else {
                if m.alive() {
                    potion(s, id, night);
                }
                // zero means that it stays
                if left <= 0 || busy.contains(&id) {
                    continue;
                }
                left - 20
            };
            if left <= 0 {
                crate::devices::leash::untie(s, id, false);
                if let Some(x) = s.entity_mut(id) {
                    x.removed = true;
                }
            } else if let Some(b) = s.body_mut(id) {
                b.nbt.set("DespawnDelay", left as i32);
            }
        }
    }
}
/// Invisible at night, back by day.
fn potion(s: &mut Server, id: EntityId, night: bool) {
    let Some(b) = s.body(id) else { return };
    let hidden = crate::effects::has(b, effect::INVISIBILITY);
    if night && !hidden {
        survival::add_effect(s, id, effect::INVISIBILITY, 0, 3600);
        acts::cry(s, id, sound::ENTITY_WANDERING_TRADER_DRINK_POTION, 1.0);
    } else if !night && hidden {
        crate::effects::clear(s, id, Some(effect::INVISIBILITY));
        acts::cry(s, id, sound::ENTITY_WANDERING_TRADER_DRINK_MILK, 1.0);
    }
}
