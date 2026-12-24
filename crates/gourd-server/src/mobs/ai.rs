//! What mobs decide to do: picking targets and goals from their [`Def`], once per tick per mob.
use super::path::{self, Space, View, Walker};
use super::senses::{Senses, Snap, is_player};
use super::table::{Def, Goal, Motion, Shot, Target, def};
use super::{Act, Mob, motion};
use crate::entity::{Body, Entity, EntityId, Kind, Vec3, block_pos, distance};
use crate::physics::{self, Medium};
use crate::world::World;
use gourd_data::{entity as e, item, metadata as md, sound, state};
use gourd_world::BlockPos;
use rand::random_range;

/// Memory of a mob between ticks.
#[derive(Clone, Debug, Default)]
pub struct Ai {
    /// Index of the current goal.
    goal: Option<usize>,
    /// Meaning depends on the goal; reset when it changes.
    timer: i32,
    shots: i32,
    /// Where swimmers and flyers are heading.
    point: Option<Vec3>,
    nav: Nav,
    /// Age at which it may strike again.
    ready: u32,
    /// Is the target visible, and until which age that answer counts.
    sees: (bool, u32),
    unseen: u32,
    /// Age at which a slime jumps again.
    hop: u32,
    pub panic: i32,
    /// Where something outside the goals sends it.
    pub errand: Option<Vec3>,
    /// Ticks it stands still for: a piglin with gold, a sulfur cube with a burning fuse.
    pub busy: i32,
    /// Ticks until it picks something up again.
    pub rest: i32,
    /// Ticks a skeleton spent in powder snow.
    pub frozen: i32,
    pub(super) look: Option<Focus>,
    look_time: i32,
    silence: i32,
    /// Bees die some time after stinging.
    pub stung: u32,
    /// Door it opened and has to close.
    door: Option<BlockPos>,
}
#[derive(Clone, Debug, Default)]
struct Nav {
    path: Vec<BlockPos>,
    step: usize,
    to: Option<BlockPos>,
    /// Age of the next allowed search.
    retry: u32,
    /// Position at the last progress check and when that was.
    mark: (Vec3, u32),
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Focus {
    Entity(EntityId),
    Point(Vec3),
}

/// Outcome of thinking, input of `motion`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Wish {
    /// Horizontal direction, length up to 1.
    pub dir: Vec3,
    /// Factor on the speed attribute.
    pub speed: f64,
    pub jump: bool,
    /// Point to fly or swim to.
    pub to: Option<Vec3>,
}

/// Goals are reconsidered every this many ticks.
const RETHINK: u32 = 4;

pub(super) struct Brain<'a> {
    pub w: &'a World,
    pub s: &'a Senses,
    pub b: &'a mut Body,
    pub m: &'a mut Mob,
    pub def: &'static Def,
    pub acts: &'a mut Vec<(EntityId, Act)>,
    /// Path nodes that may still be visited this tick.
    pub budget: &'a mut usize,
    pub difficulty: i32,
    /// 0 by day to 11 at night.
    pub darkness: i32,
    pub medium: Medium,
    pub wish: Wish,
}

pub(super) fn tick(w: &World, s: &Senses, e: &mut Entity, acts: &mut Vec<(EntityId, Act)>, budget: &mut usize, (difficulty, darkness): (i32, i32)) {
    let Kind::Mob(m) = &mut e.kind else { return };
    let Some(def) = def(e.body.kind) else { return };
    let medium = physics::medium(w, &e.body);
    let mut brain = Brain { w, s, b: &mut e.body, m, def, acts, budget, difficulty, darkness, medium, wish: Wish::default() };
    if brain.despawns() {
        e.removed = true;
        return;
    }
    brain.tick();
}

impl Brain<'_> {
    pub fn act(&mut self, a: Act) {
        self.acts.push((self.b.id, a));
    }
    /// True once per `every` ticks, at a different time for every mob.
    pub fn each(&self, every: u32) -> bool {
        (self.b.age + self.b.id as u32).is_multiple_of(every)
    }
    fn despawns(&mut self) -> bool {
        let d = self.s.player_distance(self.b.pos);
        self.m.idle = if d < 32.0 { 0 } else { self.m.idle + 1 };
        if self.def.hostile && self.difficulty == 0 && !matches!(self.b.kind, e::ENDER_DRAGON | e::SHULKER) {
            return true;
        }
        let curing = self.m.cure.is_some() || self.b.kind == e::ZOMBIE_VILLAGER && self.m.villager.as_ref().is_some_and(|v| v.xp > 0);
        if curing
            || self.def.keeps
            || self.m.persistent
            || self.m.name.is_some()
            || self.m.tame
            || self.b.vehicle.is_some()
            || super::raid::in_raid(self.b)
            || self.b.kind == e::WANDERING_TRADER
            || !self.b.passengers.is_empty()
        {
            return false;
        }
        let far = if self.b.ty().category == "water_ambient" { 64.0 } else { 128.0 };
        d > far || self.m.idle > 600 && random_range(0..800) == 0
    }

    fn tick(&mut self) {
        if self.m.dying > 0 {
            self.m.dying += 1;
            if self.m.dying > 20 {
                self.act(Act::Vanish);
            }
            return motion::tick(self);
        }
        if self.b.marked(crate::entity::mark::NO_AI) {
            return super::sync_state(self.b, self.m);
        }
        self.age();
        // a rider at the reins, or sitting in a boat itself
        let ridden = self.b.passengers.first().is_some_and(|p| self.s.get(*p).is_some_and(is_player));
        let led = ridden && super::vehicle::steerable(self.b, self.m, self.s.get(self.b.passengers[0]));
        if !led && self.b.vehicle.is_some() {
            // it goes where the vehicle goes, but it can still fight
            if self.each(10) {
                self.choose_target();
            }
            if self.m.target.is_some() {
                self.think();
            } else if self.m.ai.goal.is_some() {
                self.leave_goal();
                self.m.ai.goal = None;
            }
            self.look();
        } else if !led {
            if self.each(10) {
                self.choose_target();
            }
            if !self.s.trading.contains(&self.b.id) {
                self.think();
            }
            self.look();
            motion::tick(self);
        }
        self.voice();
        super::sync_state(self.b, self.m);
    }

    /// Everything that just takes time.
    fn age(&mut self) {
        let m = &mut *self.m;
        if m.age != 0 {
            m.age -= m.age.signum();
            // grown up
            m.changed |= m.age == 0;
        }
        if m.love > 0 {
            m.love -= 1;
            let (every, hearts) = if self.b.kind == e::VILLAGER { (40, 12) } else { (10, 18) };
            if m.love % every == 0 {
                self.act(Act::Event(hearts));
            }
        }
        self.m.anger = (self.m.anger - 1).max(0);
        self.m.ai.rest = (self.m.ai.rest - 1).max(0);
        if self.m.ai.busy > 0 {
            self.m.ai.busy -= 1;
            if self.m.ai.busy == 0 {
                self.act(Act::Done);
            }
        }
        self.m.ai.panic = (self.m.ai.panic - 1).max(0);
        let (now_10, now_20, now_100) = (self.each(10), self.each(20), self.each(100));
        let hates_water = matches!(self.b.kind, e::ENDERMAN | e::BLAZE | e::SNOW_GOLEM | e::STRIDER);
        let soaked = hates_water && now_10 && self.wet();
        let m = &mut *self.m;
        match self.b.kind {
            e::CHICKEN if !m.baby() && self.b.passengers.is_empty() => {
                m.egg -= 1;
                if m.egg <= 0 {
                    m.egg = random_range(6000..12000);
                    self.act(Act::LayEgg);
                }
            }
            e::ZOMBIE | e::HUSK if now_20 => {
                m.air = if self.medium.water > self.b.ty().eye { m.air - 20 } else { 300 };
                if m.air < -600 {
                    let into = if self.b.kind == e::HUSK { e::ZOMBIE } else { e::DROWNED };
                    self.act(Act::Convert(into));
                }
            }
            e::BEE if m.ai.stung > 0 && self.b.age > m.ai.stung => self.act(Act::Hurt(gourd_data::damage_type::GENERIC, 1000.0)),
            e::ZOMBIE_VILLAGER if m.cure.is_some() => self.heal_villager(),
            _ if soaked => {
                self.act(Act::Hurt(gourd_data::damage_type::DROWN, 1.0));
                if self.b.kind == e::ENDERMAN {
                    self.teleport(self.b.pos, 32);
                }
            }
            e::VILLAGER if now_100 => self.act(Act::Village),
            _ if self.def.motion == Motion::Swim || self.b.kind == e::AXOLOTL => {
                m.air = if self.medium.water > 0.0 { if self.b.kind == e::AXOLOTL { 6000 } else { 300 } } else { m.air - 1 };
                if m.air <= -20 {
                    m.air = 0;
                    self.act(Act::Hurt(gourd_data::damage_type::DRY_OUT, 2.0));
                }
            }
            _ => {}
        }
        if self.def.burns && self.darkness < 4 && self.each(4) && self.b.equipment[5].is_empty() && !self.wet() {
            let p = block_pos(self.b.eye());
            if self.w.dim.has_sky() && self.sees_sky(p) && random_range(0..8) == 0 {
                self.act(Act::Burn(160));
            }
        }
    }
    /// In water or rain?
    fn wet(&self) -> bool {
        self.medium.water > 0.0 || self.s.raining && crate::weather::open_to_rain(self.w, self.b.block_pos())
    }
    /// The cure works a bit faster next to beds and iron bars.
    fn heal_villager(&mut self) {
        let mut done = 1;
        if random_range(0..100) == 0 {
            let ((x, y, z), view) = (self.b.block_pos(), View::new(self.w));
            let around = (x - 4..x + 4).flat_map(|x| (y - 4..y + 4).flat_map(move |y| (z - 4..z + 4).map(move |z| (x, y, z))));
            let homely = |p: &BlockPos| {
                let st = view.state(*p);
                gourd_data::block_in_tag(st, "beds") || gourd_data::block_of(st).id == gourd_data::block::IRON_BARS
            };
            done += around.filter(homely).take(14).filter(|_| random_range(0..10) < 3).count() as i32;
        }
        let Some((left, _)) = &mut self.m.cure else { return };
        *left -= done;
        if *left <= 0 {
            self.act(Act::Convert(e::VILLAGER));
        }
    }
    pub fn sees_sky(&self, p: BlockPos) -> bool {
        self.w.chunk_at(p).is_some_and(|c| c.light(p.0, p.1, p.2).0 == 15)
    }
    /// Combined light, 0-15.
    fn light(&self) -> i32 {
        let p = self.b.block_pos();
        let (sky, block) = self.w.chunk_at(p).map_or((15, 0), |c| c.light(p.0, p.1, p.2));
        (sky as i32 - self.darkness).max(block as i32)
    }
    // ---- targets

    pub fn target(&self) -> Option<&'_ Snap> {
        self.s.get(self.m.target?)
    }
    /// Is there a clear line to the target? Looked up every few ticks.
    fn sees_target(&mut self) -> bool {
        if self.b.age >= self.m.ai.sees.1 {
            let Some(to) = self.target().map(Snap::eyes) else { return false };
            self.m.ai.sees = (physics::clear(self.w, self.b.eye(), to), self.b.age + 5);
        }
        self.m.ai.sees.0
    }
    fn choose_target(&mut self) {
        let range = self.b.attribute("follow_range").max(16.0);
        if let Some(t) = self.m.target {
            let keep = self.s.get(t).is_some_and(|t| t.prey && distance(t.pos, self.b.pos) < range * 1.2 && !(self.difficulty == 0 && is_player(t)));
            self.m.ai.unseen = if keep && self.sees_target() { 0 } else { self.m.ai.unseen + 10 };
            // calm animals forgive
            let bored = self.m.ai.unseen > 300 || self.def.targets.contains(&Target::AngryPlayers) && self.m.anger == 0 && !self.def.hostile;
            if keep && !bored {
                return;
            }
            self.m.target = None;
            self.m.ai.ready = 0;
        }
        if self.m.sitting || self.m.baby() && !self.def.hostile {
            return;
        }
        for t in &self.def.targets {
            let found = self.find_target(*t, range);
            if let Some(id) = found {
                self.m.target = Some(id);
                self.m.ai.unseen = 0;
                self.m.ai.sees.1 = 0;
                if self.b.kind == e::ENDERMAN {
                    self.b.meta.set(md::ENDERMAN_DATA_CREEPY, |p| p.bool(true));
                    self.act(Act::Sound(sound::ENTITY_ENDERMAN_STARE, 2.5));
                }
                return;
            }
        }
        if self.b.kind == e::ENDERMAN {
            self.b.meta.set(md::ENDERMAN_DATA_CREEPY, |p| p.bool(false));
        }
    }
    fn find_target(&self, t: Target, range: f64) -> Option<EntityId> {
        let (eye, pos) = (self.b.eye(), self.b.pos);
        let visible = |s: &Snap| {
            let range = if s.sneaking { range * 0.8 } else { range };
            distance(s.pos, pos) <= range && physics::clear(self.w, eye, s.eyes())
        };
        let player = || self.s.nearest_player(pos, range, |p| p.prey && self.difficulty > 0 && visible(p)).map(|p| p.id);
        match t {
            // set as soon as it happens, see `on_hurt`
            Target::Revenge(_) => None,
            // gold calms piglins
            Target::Players if self.b.kind == e::PIGLIN => {
                if self.m.ai.busy > 0 {
                    return None;
                }
                self.s.nearest_player(pos, range, |p| p.prey && !p.gilded && self.difficulty > 0 && visible(p)).map(|p| p.id)
            }
            Target::Players => player(),
            Target::AngryPlayers if self.m.anger == 0 => None,
            Target::AngryPlayers if self.s.universal_anger && self.m.grudge.is_none() => player(),
            Target::AngryPlayers => {
                let own = |p: &Snap| Some(p.id) == self.m.grudge && p.prey && self.difficulty > 0 && visible(p);
                self.s.nearest_player(pos, range, own).map(|p| p.id)
            }
            Target::PlayersInDark => (self.light() < 12).then(player).flatten(),
            Target::Starers => {
                let stares = |p: &Snap| {
                    let to: Vec3 = std::array::from_fn(|i| eye[i] - p.eyes()[i]);
                    let d = physics::length(to);
                    !p.masked && p.look.iter().zip(to).map(|(a, b)| a * b / d).sum::<f64>() > 1.0 - 0.025 / d
                };
                self.s.nearest_player(pos, range, |p| p.prey && stares(p) && visible(p)).map(|p| p.id)
            }
            Target::Any(kinds) if self.each(20) => {
                self.s.nearest(pos, range.min(24.0), |s| kinds.contains(&s.kind) && s.prey && visible(s)).map(|s| s.id)
            }
            Target::Prey(kinds) if !self.m.tame && random_range(0..8) == 0 => {
                self.s.nearest(pos, range, |s| kinds.contains(&s.kind) && s.prey && !s.tame && visible(s)).map(|s| s.id)
            }
            // set by `on_hurt` when the owner hits something
            _ => None,
        }
    }

    // ---- goals

    fn think(&mut self) {
        let full = self.b.kind == e::SULFUR_CUBE && !self.b.gear[0].is_empty();
        if self.m.ai.busy > 0 || full {
            return;
        }
        if let Some(l) = self.b.leash.filter(|_| self.m.ai.panic == 0 && self.m.target.is_none())
            && distance(l.at, self.b.pos) > 2.5
        {
            return self.walk_to(l.at, 1.0);
        }
        if let Some(to) = self.m.ai.errand.filter(|_| self.m.ai.panic == 0 && self.m.target.is_none() && self.m.love == 0) {
            return self.walk_to(to, 1.0);
        }
        let current = self.m.ai.goal;
        if self.each(RETHINK) || current.is_some_and(|g| !self.wants(self.def.goals[g], true)) {
            let next = (0..self.def.goals.len()).find(|&i| self.wants(self.def.goals[i], current == Some(i)));
            if next != current {
                self.leave_goal();
                self.m.ai.goal = next;
            }
        }
        if let Some(g) = self.m.ai.goal {
            self.pursue(self.def.goals[g]);
        }
    }
    fn leave_goal(&mut self) {
        let ai = &mut self.m.ai;
        (ai.timer, ai.shots, ai.point) = (0, 0, None);
        ai.nav.path.clear();
        ai.nav.to = None;
        match self.b.kind {
            e::GUARDIAN | e::ELDER_GUARDIAN => self.b.meta.set(md::GUARDIAN_DATA_ID_ATTACK_TARGET, |p| p.varint(0)),
            e::GHAST => self.b.meta.set(md::GHAST_DATA_IS_CHARGING, |p| p.bool(false)),
            _ => {}
        }
    }
    /// Should this goal start, or go on if it is `running`? Goals with side effects on starting do them here.
    fn wants(&mut self, g: Goal, running: bool) -> bool {
        let pos = self.b.pos;
        let target = self.target().map(|t| distance(t.pos, pos));
        let chance = |every: u32| random_range(0..(every / RETHINK).max(1)) == 0;
        let wet = self.medium.water > 0.0;
        let travelling = running && !self.idle_nav();
        match g {
            Goal::Sit => self.m.sitting,
            Goal::Panic(_) => self.m.ai.panic > 0,
            Goal::Avoid(kinds, r, _) => !self.m.tame && self.s.nearest_of(pos, if running { r * 1.5 } else { r }, kinds).is_some(),
            Goal::AvoidPlayers(r, _) => !self.m.tame && self.s.nearest_player(pos, r, |p| p.prey && !p.sneaking && !self.is_tempting(p)).is_some(),
            Goal::FleeSun(_) => {
                travelling || target.is_none() && self.def.burns && self.darkness < 4 && self.sees_sky(self.b.block_pos()) && chance(20)
            }
            Goal::Swell => self.m.ignited || self.m.swell > 0 || target.is_some_and(|d| d < 3.0),
            Goal::Freeze => self.is_watched(),
            Goal::Leap(up) => {
                if self.b.on_ground && target.is_some_and(|d| d * d > 4.0 && d < 4.0) && random_range(0..5) == 0 {
                    let to = self.target().unwrap().pos;
                    let d = physics::normalize([to[0] - pos[0], 0.0, to[2] - pos[2]]);
                    self.b.vel = [d[0] * 0.4 + self.b.vel[0] * 0.2, up, d[2] * 0.4 + self.b.vel[2] * 0.2];
                    self.b.on_ground = false;
                }
                false
            }
            Goal::Melee(_) => target.is_some() && self.b.attribute("attack_damage") > 0.0 && self.m.ai.stung == 0,
            Goal::Shoot { shot, .. } => target.is_some() && self.has_weapon(shot),
            Goal::Beam => target.is_some_and(|d| d < 15.0) && self.sees_target(),
            Goal::Cast | Goal::Charge => target.is_some(),
            Goal::Breed(_) => self.m.love > 0 && self.partner().is_some(),
            Goal::Work(_) => self.wants_work(running),
            Goal::Home(_) => self.home().is_some_and(|h| {
                let far = distance(center(h), pos);
                far > if self.s.night { 3.0 } else { 16.0 } || running && far > 6.0
            }),
            Goal::Patrol(_) => {
                target.is_none() && self.b.nbt.i64("Patrolling") == Some(1) && (self.captain().is_some() || super::raid::is_captain(self.b))
            }
            Goal::Tempt(_) => self.m.ai.panic == 0 && self.tempter().is_some(),
            Goal::FollowParent(_) => self.m.age < 0 && self.parent().is_some_and(|d| d > if running { 3.0 } else { 5.0 }),
            Goal::FollowOwner(_, start, stop) => {
                self.m.tame && !self.m.sitting && self.owner().is_some_and(|o| distance(o.pos, pos) > if running { stop } else { start })
            }
            Goal::Buck(_) => !self.b.passengers.is_empty() && !self.m.tame,
            Goal::Graze => {
                let below = (self.b.block_pos().0, self.b.block_pos().1 - 1, self.b.block_pos().2);
                running && self.m.ai.timer > 0
                    || !running
                        && chance(if self.m.age < 0 { 50 } else { 1000 })
                        && (self.w.get(below) == state::GRASS_BLOCK || self.w.get(self.b.block_pos()) == state::SHORT_GRASS)
            }
            Goal::ToWater(_) => !wet && (travelling || chance(60)),
            Goal::Wander(_, every) => {
                // nobody watches: stay where you are
                self.m.idle < 100 && (travelling || chance(every)) && (!wet || self.def.motion != Motion::Amphibious)
            }
            Goal::Swim(_) => wet,
            Goal::Flutter(_) | Goal::Drift | Goal::Hop | Goal::Swoop => true,
        }
    }
    /// Where the leader of the patrol is.
    fn captain(&self) -> Option<Vec3> {
        self.s.nearest(self.b.pos, 32.0, |s| s.captain && s.id != self.b.id).map(|s| s.pos)
    }
    fn home(&self) -> Option<BlockPos> {
        let life = &self.m.villager.as_ref()?.life;
        life.bed.or(life.job.filter(|_| life.settled))
    }
    /// Starts working as soon as it is there.
    fn wants_work(&mut self, running: bool) -> bool {
        let Some(v) = self.m.villager.as_ref().filter(|_| self.m.age >= 0) else { return false };
        let Some(job) = v.life.job.filter(|_| self.b.age >= v.life.rest && (self.s.work_time || !v.life.settled)) else { return false };
        if !super::village::at_work(self.b.pos, job) {
            return running || !v.life.settled || random_range(0..50) == 0;
        }
        self.act(Act::Work);
        false
    }
    fn is_watched(&self) -> bool {
        match self.b.kind {
            e::ENDERMAN => self.target().is_some_and(|t| is_player(t) && distance(t.pos, self.b.pos) < 16.0 && self.looks_at_me(t, 1.0)),
            _ => self.s.near(self.b.pos, 24.0).any(|p| is_player(p) && self.looks_at_me(p, 8.0)),
        }
    }
    fn looks_at_me(&self, p: &Snap, slack: f64) -> bool {
        let to: Vec3 = std::array::from_fn(|i| self.b.eye()[i] - p.eyes()[i]);
        let d = physics::length(to);
        p.look.iter().zip(to).map(|(a, b)| a * b / d).sum::<f64>() > 1.0 - 0.025 * slack / d && physics::clear(self.w, self.b.eye(), p.eyes())
    }
    fn has_weapon(&self, shot: Shot) -> bool {
        let hand = self.b.equipment[0].id;
        match shot {
            Shot::Bow => hand == item::BOW,
            Shot::Crossbow => hand == item::CROSSBOW,
            Shot::Trident => hand == item::TRIDENT,
            _ => true,
        }
    }
    fn is_tempting(&self, p: &Snap) -> bool {
        self.def.food.is_some_and(|f| p.held.iter().any(|h| *h != 0 && gourd_data::in_tag("item", f, *h)))
    }
    fn tempter(&self) -> Option<&Snap> {
        self.s.nearest_player(self.b.pos, 10.0, |p| self.is_tempting(p))
    }
    fn partner(&self) -> Option<&Snap> {
        let kin = |k: u16| k == self.b.kind || matches!((k, self.b.kind), (e::HORSE, e::DONKEY) | (e::DONKEY, e::HORSE));
        self.s.nearest(self.b.pos, 8.0, |s| s.id != self.b.id && kin(s.kind) && s.in_love)
    }
    fn parent(&self) -> Option<f64> {
        self.s.nearest(self.b.pos, 16.0, |s| s.kind == self.b.kind && !s.baby).map(|s| distance(s.pos, self.b.pos))
    }
    fn owner(&self) -> Option<&Snap> {
        self.s.by_uuid(self.m.owner?)
    }

    fn pursue(&mut self, g: Goal) {
        let pos = self.b.pos;
        self.m.ai.timer += 1;
        let t = self.m.ai.timer;
        match g {
            // leaping happens at once, in `wants`
            Goal::Sit | Goal::Freeze | Goal::Leap(_) => {}
            Goal::Panic(speed) => {
                if self.def.motion != Motion::Walk {
                    return self.roam(speed, 8, 4);
                }
                if self.idle_nav() {
                    self.go_random(5, 4, None);
                }
                self.follow_path(speed);
            }
            Goal::Avoid(kinds, r, speed) => {
                let from = self.s.nearest_of(pos, r * 1.5, kinds).map(|s| s.pos);
                self.run_from(from, speed);
            }
            Goal::AvoidPlayers(r, speed) => {
                let from = self.s.nearest_player(pos, r, |p| p.prey).map(|s| s.pos);
                self.run_from(from, speed);
            }
            Goal::FleeSun(speed) => {
                if self.idle_nav() {
                    let shade = self.spot(10, 3, |b, p| !b.sees_sky(p));
                    self.set_course(shade);
                }
                self.follow_path(speed);
            }
            Goal::Swell => self.swell(),
            Goal::Melee(speed) => self.melee(speed),
            Goal::Shoot { shot, speed, every, range } => self.shoot(shot, speed, every, range),
            Goal::Beam => {
                let Some(id) = self.m.target else { return };
                self.look_at(Focus::Entity(id));
                if t == 10 {
                    self.b.meta.set(md::GUARDIAN_DATA_ID_ATTACK_TARGET, |p| p.varint(id));
                    self.act(Act::Event(21));
                }
                if t >= 90 {
                    self.act(Act::Beam(id));
                    self.m.target = None;
                }
            }
            Goal::Cast => {
                let Some(id) = self.m.target else { return };
                self.look_at(Focus::Entity(id));
                let spell = if t % 340 > 300 { 1 } else { (t % 100 > 80) as u8 * 2 };
                self.b.meta.set(md::SPELLCASTER_ILLAGER_DATA_SPELL_CASTING_ID, |p| p.u8(spell));
                match (t % 340, t % 100) {
                    (339, _) => self.act(Act::SummonVexes),
                    (..300, 99) => self.act(Act::Fangs(id)),
                    _ => {}
                }
            }
            Goal::Breed(speed) => {
                let Some((id, to)) = self.partner().map(|p| (p.id, p.pos)) else { return };
                self.look_at(Focus::Entity(id));
                self.walk_to(to, speed);
                // one of the two gives birth
                let wait = if self.b.kind == e::VILLAGER { 300 } else { 60 };
                if t >= wait && distance(to, pos) < 3.0 && self.b.id < id {
                    self.act(Act::Breed(id));
                    self.m.ai.timer = 0;
                }
            }
            Goal::Work(speed) => {
                let Some(job) = self.m.villager.as_ref().and_then(|v| v.life.job) else { return };
                let spot = super::village::beside(&View::new(self.w), pos, job);
                self.look_at(Focus::Point([job.0 as f64 + 0.5, job.1 as f64 + 0.5, job.2 as f64 + 0.5]));
                match spot {
                    Some(p) if t < 1200 => self.walk_to(center(p), speed),
                    _ => {
                        let age = self.b.age;
                        if let Some(v) = &mut self.m.villager {
                            v.life.rest = age + 1200;
                        }
                        self.act(Act::GiveUp);
                    }
                }
            }
            Goal::Home(speed) => {
                let Some(h) = self.home() else { return };
                let spot = super::village::beside(&View::new(self.w), pos, h).unwrap_or(h);
                self.walk_to(center(spot), speed);
            }
            Goal::Patrol(speed) => {
                if let Some(to) = self.captain().filter(|_| !super::raid::is_captain(self.b)) {
                    if distance(to, pos) > 5.0 {
                        self.walk_to(to, speed);
                    }
                    return;
                }
                let to = match self.b.nbt.get("patrol_target") {
                    Some(gourd_protocol::Nbt::IntArray(p)) if p.len() == 3 => [p[0] as f64, pos[1], p[2] as f64],
                    _ => pos,
                };
                if distance(to, pos) < 10.0 {
                    let next = [0, 1, 2].map(|i| pos[i] as i32 + if i == 1 { 0 } else { random_range(-500..500) });
                    self.b.nbt.set("patrol_target", gourd_protocol::Nbt::IntArray(next.to_vec()));
                } else if self.idle_nav() {
                    // a piece of the way
                    let d = distance(to, pos);
                    let next = [0, 2].map(|i| (pos[i] + (to[i] - pos[i]) * 10.0 / d).floor() as i32);
                    let y = self.w.chunk_at((next[0], 0, next[1])).map(|c| c.surface(next[0], next[1]));
                    self.set_course(y.map(|y| (next[0], y, next[1])));
                    if self.idle_nav() && t % 200 == 199 {
                        self.go_random(8, 4, None);
                    }
                }
                self.follow_path(speed);
            }
            Goal::Tempt(speed) => {
                let Some((id, to)) = self.tempter().map(|p| (p.id, p.pos)) else { return };
                self.look_at(Focus::Entity(id));
                if distance(to, pos) > 2.5 {
                    self.walk_to(to, speed);
                }
            }
            Goal::FollowParent(speed) => {
                if let Some(to) = self.s.nearest(pos, 16.0, |s| s.kind == self.b.kind && !s.baby).map(|s| s.pos) {
                    self.walk_to(to, speed);
                }
            }
            Goal::FollowOwner(speed, ..) => {
                let Some((id, to)) = self.owner().map(|o| (o.id, o.pos)) else { return };
                self.look_at(Focus::Entity(id));
                if distance(to, pos) > 12.0 && self.each(10) {
                    self.teleport(to, 3);
                } else {
                    self.walk_to(to, speed);
                }
            }
            Goal::Buck(speed) => {
                if self.idle_nav() {
                    self.go_random(8, 4, None);
                }
                self.follow_path(speed);
                if random_range(0..50) == 0 {
                    self.act(Act::Buck);
                }
            }
            Goal::Graze => {
                if t == 1 {
                    self.m.ai.timer = 2;
                    self.act(Act::Event(10));
                } else if t == 36 {
                    self.act(Act::EatGrass);
                } else if t >= 40 {
                    self.m.ai.timer = -1;
                }
            }
            Goal::ToWater(speed) => {
                if self.idle_nav() {
                    let view = View::new(self.w);
                    let (x, y, z) = self.b.block_pos();
                    let near = (0..60).map(|_| (x + random_range(-12..=12), y + random_range(-3..=1), z + random_range(-12..=12)));
                    let water = near.into_iter().find(|p| view.space(*p) == Space::Water);
                    self.set_course(water);
                }
                self.follow_path(speed);
            }
            Goal::Wander(speed, _) => {
                if self.idle_nav() {
                    self.go_random(10, 7, None);
                }
                self.follow_path(speed);
            }
            Goal::Swim(speed) => self.roam(speed, 10, 5),
            Goal::Flutter(speed) => self.roam(speed, 7, 5),
            Goal::Drift => self.roam(1.0, 16, 16),
            Goal::Hop => self.hop(),
            Goal::Swoop => self.swoop(),
            Goal::Charge => {
                let Some(to) = self.target().map(Snap::eyes) else { return };
                if t > 20 && random_range(0..7) == 0 || self.m.ai.point.is_none() {
                    self.m.ai.point = Some(to);
                    self.m.ai.timer = 0;
                }
                self.wish = Wish { to: self.m.ai.point, speed: 1.6, ..self.wish };
                self.touch_target();
            }
        }
    }

    fn swell(&mut self) {
        let near = self.target().is_some_and(|t| distance(t.pos, self.b.pos) < 7.0);
        let up = self.m.ignited || near && self.sees_target();
        if up && self.m.swell == 0 {
            self.act(Act::Sound(sound::ENTITY_CREEPER_PRIMED, 1.0));
        }
        self.m.swell = (self.m.swell + if up { 1 } else { -1 }).max(0);
        self.b.meta.set(md::CREEPER_DATA_SWELL_DIR, |p| p.varint(if up { 1 } else { -1 }));
        if let Some(t) = self.m.target {
            self.look_at(Focus::Entity(t));
        }
        if self.m.swell >= 30 {
            self.act(Act::Explode(if self.m.powered { 6.0 } else { 3.0 }));
        }
    }
    /// Boxes this far apart can still hit each other.
    fn in_reach(&self, t: &Snap) -> bool {
        let (half, height) = (self.b.ty().width * self.b.scale / 2.0, self.b.ty().height * self.b.scale);
        let side = half + t.half + 0.83;
        let d: Vec3 = std::array::from_fn(|i| t.pos[i] - self.b.pos[i]);
        d[0].abs() < side && d[2].abs() < side && d[1] < height && -d[1] < t.height
    }
    fn melee(&mut self, speed: f64) {
        let Some(t) = self.target().cloned() else { return };
        self.look_at(Focus::Entity(t.id));
        self.walk_to(t.pos, speed);
        if self.b.age >= self.m.ai.ready && self.in_reach(&t) && self.sees_target() {
            self.m.ai.ready = self.b.age + 20;
            self.act(Act::Hit(t.id));
        }
        // endermen don't walk far
        if self.b.kind == e::ENDERMAN && distance(t.pos, self.b.pos) > 16.0 && self.each(30) {
            self.teleport(t.pos, 8);
        }
    }
    /// Hurts the target when bodies overlap.
    fn touch_target(&mut self) -> bool {
        let Some(t) = self.target().cloned() else { return false };
        let half = self.b.ty().width * self.b.scale / 2.0 + t.half + 0.2;
        let d: Vec3 = std::array::from_fn(|i| t.pos[i] - self.b.pos[i]);
        let touches = d[0].abs() < half && d[2].abs() < half && d[1] < self.b.ty().height * self.b.scale + 0.2 && -d[1] < t.height + 0.2;
        if touches && self.b.age >= self.m.ai.ready {
            self.m.ai.ready = self.b.age + 20;
            self.act(Act::Hit(t.id));
        }
        touches
    }
    fn shoot(&mut self, shot: Shot, speed: f64, every: u32, range: f64) {
        let Some(t) = self.target().cloned() else { return };
        self.look_at(Focus::Entity(t.id));
        let (d, sees) = (distance(t.pos, self.b.pos), self.sees_target());
        if speed > 0.0 && (d > range || !sees) {
            self.m.ai.timer = self.m.ai.timer.min(0);
            return self.walk_to(t.pos, speed);
        }
        if speed == 0.0 && self.def.motion == Motion::Fly {
            self.roam(1.0, 16, 16);
        } else if shot == Shot::Bow && d < range * 0.6 {
            // circle and back off a little
            let to = physics::normalize([t.pos[0] - self.b.pos[0], 0.0, t.pos[2] - self.b.pos[2]]);
            let side = if (self.b.age / 60 + self.b.id as u32).is_multiple_of(2) { 0.5 } else { -0.5 };
            let back = if d < range * 0.25 { -0.5 } else { 0.0 };
            self.wish.dir = [to[0] * back - to[2] * side, 0.0, to[2] * back + to[0] * side];
            self.wish.speed = speed;
            if self.steps_off(self.wish.dir) {
                self.wish.dir = [0.0; 3];
            }
        }
        if shot == Shot::Fireballs && d < 2.0 {
            if self.b.age >= self.m.ai.ready {
                self.m.ai.ready = self.b.age + 20;
                self.act(Act::Hit(t.id));
            }
            return;
        }
        let every = if self.difficulty == 3 { every * 2 / 3 } else { every } as i32;
        if !sees {
            return;
        }
        match shot {
            Shot::Ghast => {
                self.b.meta.set(md::GHAST_DATA_IS_CHARGING, |p| p.bool(self.m.ai.timer > every - 20));
                if self.m.ai.timer == every - 10 {
                    self.act(Act::Sound(sound::ENTITY_GHAST_WARN, 5.0));
                }
            }
            Shot::Crossbow => {
                let field = if self.b.kind == e::PIGLIN { md::PIGLIN_DATA_IS_CHARGING_CROSSBOW } else { md::PILLAGER_IS_CHARGING_CROSSBOW };
                self.b.meta.set(field, |p| p.bool(self.m.ai.timer < every - 20));
            }
            // drawing the bow
            Shot::Bow => self.b.meta.set(md::LIVING_ENTITY_DATA_LIVING_ENTITY_FLAGS, |p| p.u8((self.m.ai.timer > every - 20) as u8)),
            Shot::Fireballs => self.b.meta.set(md::BLAZE_DATA_FLAGS_ID, |p| p.u8((self.m.ai.shots > 0 || self.m.ai.timer > -40) as u8)),
            _ => {}
        }
        if self.m.ai.timer >= every {
            self.m.ai.timer = 0;
            self.act(Act::Shoot(shot, t.id));
            self.m.ai.shots += 1;
            // three fireballs, then a break
            if shot == Shot::Fireballs && self.m.ai.shots >= 3 {
                (self.m.ai.shots, self.m.ai.timer) = (0, -100);
            }
        }
    }
    fn hop(&mut self) {
        if let Some(t) = self.target().map(|t| t.pos) {
            self.b.yaw = yaw_to(self.b.pos, t);
        } else if self.m.ai.shots <= 0 {
            self.m.ai.shots = random_range(40..100);
            self.b.yaw += random_range(-90.0..90.0);
        }
        self.b.head_yaw = self.b.yaw;
        self.m.ai.shots -= 1;
        if self.b.on_ground {
            if self.b.age >= self.m.ai.hop {
                let magma = if self.b.kind == e::MAGMA_CUBE { 4 } else { 1 };
                let wait = random_range(10..30) * magma / if self.m.target.is_some() { 3 } else { 1 };
                self.m.ai.hop = self.b.age + wait;
                self.wish = Wish { dir: forward(self.b.yaw), speed: 1.0, jump: true, to: None };
                if self.m.look.size > 1 {
                    self.act(Act::Sound(
                        if magma > 1 { sound::ENTITY_MAGMA_CUBE_JUMP } else { sound::ENTITY_SLIME_JUMP },
                        0.4 * self.m.look.size as f32,
                    ));
                }
            }
        } else {
            self.wish = Wish { dir: forward(self.b.yaw), speed: 1.0, ..Wish::default() };
        }
        if self.m.look.size > 1 || self.b.kind == e::MAGMA_CUBE {
            self.touch_target();
        }
    }
    fn swoop(&mut self) {
        let t = self.m.ai.timer;
        let around = self.target().map(|t| t.pos);
        if let Some(to) = around
            && t > 160
        {
            self.wish = Wish { to: Some([to[0], to[1] + 0.8, to[2]]), speed: 2.0, ..Wish::default() };
            if self.touch_target() || t > 260 {
                self.m.ai.timer = random_range(-80..0);
                self.act(Act::Sound(sound::ENTITY_PHANTOM_BITE, 1.0));
            }
            return;
        }
        if t % 200 == 1 || self.m.ai.point.is_none() {
            let c = around.unwrap_or(self.b.pos);
            let ground = self.w.chunk_at(block_pos(c)).map_or(64, |k| k.surface(c[0] as i32, c[2] as i32));
            self.m.ai.point = Some([c[0], around.map_or(ground as f64 + 20.0, |c| c[1] + 20.0), c[2]]);
        }
        let (c, turn) = (self.m.ai.point.unwrap(), (self.b.age as f64 + self.b.id as f64 * 37.0) * 0.05);
        self.wish = Wish { to: Some([c[0] + turn.cos() * 12.0, c[1], c[2] + turn.sin() * 12.0]), speed: 1.2, ..Wish::default() };
    }
    /// Flying and swimming around without a purpose.
    fn roam(&mut self, speed: f64, side: i32, up: i32) {
        let close = self.m.ai.point.is_none_or(|p| distance(p, self.b.pos) < 1.5);
        if close || self.m.ai.shots <= 0 {
            self.m.ai.shots = random_range(60..160);
            let view = View::new(self.w);
            let (x, y, z) = self.b.block_pos();
            let swims = !matches!(self.def.motion, Motion::Fly);
            // small flyers stay near the ground
            let low = matches!(self.b.kind, e::BEE | e::PARROT | e::ALLAY | e::VEX);
            let ok = |p: &BlockPos| match view.space(*p) {
                Space::Water => swims,
                Space::Open => !swims && (!low || (1..6).any(|d| view.space((p.0, p.1 - d, p.2)) != Space::Open)),
                _ => false,
            };
            let mut tries = (0..12).map(|_| (x + random_range(-side..=side), y + random_range(-up..=up), z + random_range(-side..=side)));
            self.m.ai.point = tries.find(ok).map(center);
            // perch for a while
            if !swims && matches!(self.b.kind, e::PARROT | e::BAT) && random_range(0..3) == 0 {
                self.m.ai.point = None;
            }
        }
        self.m.ai.shots -= 1;
        self.wish.to = self.m.ai.point;
        self.wish.speed = speed;
    }

    // ---- getting around

    fn walker(&self) -> Walker {
        let (w, h) = (self.b.ty().width * self.b.scale, self.b.ty().height * self.b.scale);
        Walker {
            width: (w - 0.01).ceil().max(1.0) as i32,
            height: (h - 0.01).ceil().max(1.0) as i32,
            drop: if self.def.no_fall_damage { 10 } else { 3 },
            swims: self.def.motion == Motion::Amphibious || self.def.breathes_water,
            doors: self.def.doors,
            lava: self.b.ty().fire_immune && matches!(self.b.kind, e::STRIDER | e::MAGMA_CUBE | e::BLAZE),
        }
    }
    /// The path is over.
    fn idle_nav(&self) -> bool {
        self.m.ai.nav.step >= self.m.ai.nav.path.len()
    }
    /// Heads for a moving or fixed place.
    fn walk_to(&mut self, to: Vec3, speed: f64) {
        if matches!(self.def.motion, Motion::Fly | Motion::Swim) || self.def.motion == Motion::Amphibious && self.medium.water > 0.0 {
            self.wish.to = Some([to[0], to[1] + 0.3, to[2]]);
            self.wish.speed = speed;
            return;
        }
        let p = block_pos(to);
        let d = distance(to, self.b.pos);
        let nav = &self.m.ai.nav;
        // far targets may move further before the path is out of date
        let slack = 1.0 + d / 8.0;
        let stale = nav.to.is_none_or(|t| distance(center(t), center(p)) > slack) || self.idle_nav();
        if stale && self.b.age >= nav.retry {
            self.set_course(Some(p));
        }
        if self.idle_nav() && d < 3.0 && (to[1] - self.b.pos[1]).abs() < 1.0 {
            self.head_for(to, speed);
        } else {
            self.follow_path(speed);
        }
    }
    /// Searches a path to a place.
    fn set_course(&mut self, to: Option<BlockPos>) {
        let Some(to) = to.filter(|_| *self.budget > 0 && self.b.age >= self.m.ai.nav.retry) else { return };
        let w = self.walker();
        let shift = (w.width - 1) as f64 / 2.0;
        let corner = |p: Vec3| block_pos([p[0] - shift, p[1] + 0.1, p[2] - shift]);
        let path = path::find(&View::new(self.w), &w, corner(self.b.pos), corner(center(to)), 0.5, self.budget);
        let nav = &mut self.m.ai.nav;
        // hopeless searches cost the most
        nav.retry = self.b.age + if path.is_empty() { random_range(40..80) } else { random_range(8..20) };
        nav.mark = (self.b.pos, self.b.age);
        (nav.path, nav.step, nav.to) = (path, 0, Some(to));
    }
    fn follow_path(&mut self, speed: f64) {
        let w = self.b.ty().width * self.b.scale;
        let near = if w > 0.75 { w / 2.0 } else { 0.75 - w / 2.0 };
        let half = self.walker().width as f64 / 2.0;
        let nav = &mut self.m.ai.nav;
        while let Some(n) = nav.path.get(nav.step) {
            let c = [n.0 as f64 + half, n.1 as f64, n.2 as f64 + half];
            let there = (c[0] - self.b.pos[0]).abs() < near && (c[2] - self.b.pos[2]).abs() < near && (c[1] - self.b.pos[1]).abs() < 1.0;
            if !there {
                if self.b.age - nav.mark.1 > 40 {
                    // stuck
                    if distance(nav.mark.0, self.b.pos) < 0.5 {
                        nav.path.clear();
                        nav.retry = self.b.age + 20;
                        return;
                    }
                    nav.mark = (self.b.pos, self.b.age);
                }
                let n = *n;
                self.doors(n);
                return self.head_for(c, speed);
            }
            nav.step += 1;
        }
        self.doors(self.b.block_pos());
    }
    fn doors(&mut self, next: BlockPos) {
        if !self.def.doors {
            return;
        }
        let here = self.b.block_pos();
        if let Some(d) = self.m.ai.door
            && d != here
            && d != next
        {
            self.m.ai.door = None;
            self.act(Act::Door(d, false));
        }
        if path::space(self.w.get(next)) == Space::Door && self.m.ai.door.is_none() {
            self.m.ai.door = Some(next);
            self.act(Act::Door(next, true));
        }
    }
    /// Walks straight to a point, jumping up steps.
    fn head_for(&mut self, to: Vec3, speed: f64) {
        let d = [to[0] - self.b.pos[0], 0.0, to[2] - self.b.pos[2]];
        let (len, w) = (physics::length(d), self.b.ty().width * self.b.scale);
        if len < 0.05 {
            return;
        }
        self.wish.dir = d.map(|c| c / len);
        self.wish.speed = speed;
        let step = self.b.attribute("step_height");
        self.wish.jump |= to[1] - self.b.pos[1] > step && len * len < w.max(1.0) + 0.5;
        self.b.yaw = turn(self.b.yaw, yaw_to(self.b.pos, to), 30.0);
    }
    fn steps_off(&self, dir: Vec3) -> bool {
        let p = block_pos(std::array::from_fn(|i| self.b.pos[i] + dir[i] * 1.5));
        (1..4).all(|d| path::space(self.w.get((p.0, p.1 - d, p.2))) == Space::Open)
    }
    /// A random place to stand within some distance that passes `ok`.
    fn spot(&self, side: i32, up: i32, ok: impl Fn(&Self, BlockPos) -> bool) -> Option<BlockPos> {
        let view = View::new(self.w);
        let (x, y, z) = self.b.block_pos();
        let firm = |p: BlockPos| {
            let below = view.space((p.0, p.1 - 1, p.2));
            matches!(below, Space::Solid | Space::Low) && matches!(view.space(p), Space::Open | Space::Low)
                || self.def.motion == Motion::Amphibious && view.space(p) == Space::Water
                || self.b.kind == e::STRIDER && below == Space::Lava
        };
        (0..10).find_map(|_| {
            let (x, z) = (x + random_range(-side..=side), z + random_range(-side..=side));
            let y = y + random_range(-up..=up);
            let p = (0..up).map(|d| (x, y - d, z)).find(|p| firm(*p))?;
            ok(self, p).then_some(p)
        })
    }
    fn go_random(&mut self, side: i32, up: i32, away: Option<Vec3>) {
        let here = self.b.pos;
        let p = self.spot(side, up, |_, p| away.is_none_or(|a| distance(center(p), a) > distance(here, a) + 1.0));
        self.set_course(p);
    }
    fn run_from(&mut self, from: Option<Vec3>, speed: f64) {
        let Some(from) = from else { return };
        if !matches!(self.def.motion, Motion::Walk | Motion::Amphibious) || self.medium.water > 0.0 && self.def.breathes_water {
            let away = physics::normalize(std::array::from_fn(|i| self.b.pos[i] - from[i]));
            self.wish.to = Some(std::array::from_fn(|i| self.b.pos[i] + away[i] * 4.0));
            self.wish.speed = speed;
            return;
        }
        if self.idle_nav() {
            self.go_random(14, 6, Some(from));
        }
        self.follow_path(speed);
    }
    /// Endermen and pets appear somewhere around a place.
    fn teleport(&mut self, around: Vec3, r: i32) -> bool {
        let view = View::new(self.w);
        let (x, y, z) = block_pos(around);
        let (width, height) = (self.b.ty().width * self.b.scale, self.b.ty().height * self.b.scale);
        for _ in 0..16 {
            let (x, z) = (x + random_range(-r..=r), z + random_range(-r..=r));
            let top = y + random_range(-r..=r).clamp(-8, 8);
            let Some(p) = (0..12).map(|d| (x, top - d, z)).find(|p| view.space((p.0, p.1 - 1, p.2)) == Space::Solid) else { continue };
            let to = [p.0 as f64 + 0.5, p.1 as f64, p.2 as f64 + 0.5];
            let half = width / 2.0;
            let a = gourd_data::Aabb { min: [to[0] - half, to[1], to[2] - half], max: [to[0] + half, to[1] + height, to[2] + half] };
            if view.space(p) == Space::Open && physics::is_free(self.w, a) {
                if self.b.kind == e::ENDERMAN {
                    self.act(Act::Event(46));
                    self.act(Act::Sound(sound::ENTITY_ENDERMAN_TELEPORT, 1.0));
                }
                self.b.pos = to;
                self.b.fall_distance = 0.0;
                self.m.ai.nav.path.clear();
                return true;
            }
        }
        false
    }

    // ---- looking around and noises

    fn look_at(&mut self, f: Focus) {
        self.m.ai.look = Some(f);
        self.m.ai.look_time = 2;
    }
    fn look(&mut self) {
        if matches!(self.def.motion, Motion::Hop | Motion::Swim) {
            return;
        }
        if self.m.ai.look_time <= 0 && self.def.motion == Motion::Walk && random_range(0..50) == 0 && !self.m.sitting {
            let player = self.s.nearest_player(self.b.pos, 6.0, |_| true).map(|p| Focus::Entity(p.id));
            let a = random_range(0.0..std::f64::consts::TAU);
            let e = self.b.eye();
            self.m.ai.look = player.or(Some(Focus::Point([e[0] + a.cos() * 4.0, e[1], e[2] + a.sin() * 4.0])));
            self.m.ai.look_time = random_range(20..60);
        }
        self.m.ai.look_time -= 1;
        let moving = self.wish.dir != [0.0; 3];
        let to = match self.m.ai.look.filter(|_| self.m.ai.look_time > 0) {
            Some(Focus::Entity(id)) => self.s.get(id).map(Snap::eyes),
            Some(Focus::Point(p)) => Some(p),
            None => None,
        };
        let Some(to) = to else {
            self.b.head_yaw = turn(self.b.head_yaw, self.b.yaw, 10.0);
            self.b.pitch = turn(self.b.pitch, 0.0, 10.0);
            return;
        };
        let eye = self.b.eye();
        let pitch = -(to[1] - eye[1]).atan2((to[0] - eye[0]).hypot(to[2] - eye[2])).to_degrees() as f32;
        self.b.pitch = turn(self.b.pitch, pitch, 40.0);
        self.b.head_yaw = turn(self.b.head_yaw, yaw_to(eye, to), 10.0);
        // the body follows when the head can't turn any further
        let off = wrap(self.b.head_yaw - self.b.yaw);
        if moving {
            self.b.head_yaw = self.b.yaw + off.clamp(-75.0, 75.0);
        } else if off.abs() > 50.0 {
            self.b.yaw = turn(self.b.yaw, self.b.head_yaw, 10.0);
        }
    }
    fn voice(&mut self) {
        self.m.ai.silence += 1;
        if let Some(s) = self.def.ambient
            && random_range(0..1000) < self.m.ai.silence
        {
            self.m.ai.silence = if self.def.hostile { -80 } else { -120 };
            self.act(Act::Sound(s, if self.b.kind == e::GHAST { 5.0 } else { 1.0 }));
        }
    }
}

/// Centre of a block's floor.
pub fn center(p: BlockPos) -> Vec3 {
    [p.0 as f64 + 0.5, p.1 as f64, p.2 as f64 + 0.5]
}
pub fn yaw_to(from: Vec3, to: Vec3) -> f32 {
    (to[2] - from[2]).atan2(to[0] - from[0]).to_degrees() as f32 - 90.0
}
pub fn forward(yaw: f32) -> Vec3 {
    let a = (yaw as f64).to_radians();
    [-a.sin(), 0.0, a.cos()]
}
fn wrap(a: f32) -> f32 {
    (a + 180.0).rem_euclid(360.0) - 180.0
}
/// Turns an angle towards another by at most `max` degrees.
pub fn turn(from: f32, to: f32, max: f32) -> f32 {
    from + wrap(to - from).clamp(-max, max)
}
impl Brain<'_> {
    /// The way is blocked: pick another point soon.
    pub fn lose_point(&mut self) {
        self.m.ai.shots = self.m.ai.shots.min(5);
    }
}
