//! Life of villagers besides selling: work stations, beds, restocking, opinions about players, food and children.
use super::ai::center as floor;
use super::path::{Space, View};
use super::{acts, trade};
use crate::entity::{Body, EntityId, Kind, Vec3, distance};
use crate::server::Server;
use gourd_data::{block_in_tag, entity as e, id_of, in_tag, item, name_of, prop};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::{BlockPos, Dim};
use rand::random_range;
use uuid::Uuid;

/// What a villager remembers.
#[derive(Clone, Debug, Default)]
pub struct Life {
    pub job: Option<BlockPos>,
    /// It has been at its work station: before that it is only on its way there.
    pub settled: bool,
    pub bed: Option<BlockPos>,
    /// How well it has eaten.
    pub food: i32,
    pub bag: Vec<ItemStack>,
    pub gossip: Vec<Gossip>,
    /// `Server::game_time` of the last chat, and of the last time it forgot something.
    chatted: u64,
    forgot: u64,
    pub restocks: i32,
    /// Day of the last look at the shelves.
    day: u64,
    /// Age before which it doesn't look for a job or bed again.
    search: u32,
    /// Age before which it doesn't work again.
    pub rest: u32,
    /// A work station it couldn't get to.
    unreachable: Option<BlockPos>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Gossip {
    pub about: Uuid,
    /// Index into `KINDS`.
    pub kind: usize,
    pub value: i32,
}
/// Name, weight, highest value, loss per day and per retelling.
const KINDS: [(&str, i32, i32, i32, i32); 5] = [
    ("major_negative", -5, 100, 10, 10),
    ("minor_negative", -1, 200, 20, 20),
    ("minor_positive", 1, 25, 1, 5),
    ("major_positive", 5, 20, 0, 20),
    ("trading", 1, 25, 2, 20),
];
/// Something a player did: which opinions it adds to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Deed {
    Cured,
    Traded,
    Hurt,
    Killed,
}
const DAY: u64 = 24000;
/// Food both parents need.
const MEAL: i32 = 12;
const BAG: usize = 8;

impl Life {
    pub fn remember(&mut self, about: Uuid, deed: Deed) {
        let news: &[(usize, i32)] = match deed {
            Deed::Cured => &[(3, 20), (2, 25)],
            Deed::Traded => &[(4, 2)],
            Deed::Hurt => &[(1, 25)],
            Deed::Killed => &[(0, 25)],
        };
        for &(kind, value) in news {
            let g = self.about(about, kind);
            g.value = (g.value + value).min(KINDS[kind].2);
        }
    }
    fn about(&mut self, about: Uuid, kind: usize) -> &mut Gossip {
        let i = self.gossip.iter().position(|g| g.about == about && g.kind == kind).unwrap_or_else(|| {
            self.gossip.push(Gossip { about, kind, value: 0 });
            self.gossip.len() - 1
        });
        &mut self.gossip[i]
    }
    pub fn opinion(&self, of: Uuid) -> i32 {
        self.gossip.iter().filter(|g| g.about == of).map(|g| g.value * KINDS[g.kind].1).sum()
    }
    fn forget(&mut self, now: u64) {
        if self.forgot == 0 || now < self.forgot {
            self.forgot = now;
        } else if now >= self.forgot + DAY {
            self.forgot = now;
            self.gossip.iter_mut().for_each(|g| g.value -= KINDS[g.kind].3);
            self.gossip.retain(|g| g.value >= 2);
        }
    }
    /// Hears some of what another one knows.
    fn listen(&mut self, other: &[Gossip]) {
        let weight = |g: &Gossip| g.value * KINDS[g.kind].1.abs();
        let sum: i32 = other.iter().map(weight).sum();
        if sum <= 0 {
            return;
        }
        for _ in 0..10 {
            let mut n = random_range(0..sum);
            let told = other.iter().find(|g| {
                n -= weight(g);
                n < 0
            });
            let Some(g) = told.filter(|g| g.value - KINDS[g.kind].4 >= 2) else { continue };
            let mine = self.about(g.about, g.kind);
            mine.value = mine.value.max(g.value - KINDS[g.kind].4);
        }
    }
    fn carried(&self) -> i32 {
        self.bag.iter().map(|i| nutrition(i.id) * i.count).sum()
    }
    fn fed(&self) -> bool {
        self.food + self.carried() >= MEAL
    }
    fn eat(&mut self) {
        for i in &mut self.bag {
            let each = nutrition(i.id);
            while each > 0 && !i.is_empty() && self.food < MEAL {
                i.take(1);
                self.food += each;
            }
        }
        self.bag.retain(|i| !i.is_empty());
        self.food -= MEAL;
    }
    /// Puts something into the bag; returns what doesn't fit.
    fn pack(&mut self, mut item: ItemStack) -> ItemStack {
        for i in &mut self.bag {
            if !i.stacks_with(&item) {
                continue;
            }
            let n = (i.max_stack() - i.count).clamp(0, item.count);
            i.count += n;
            item.take(n);
        }
        while !item.is_empty() && self.bag.len() < BAG {
            self.bag.push(item.take(item.max_stack()));
        }
        item
    }
    /// What it doesn't keep when it stops being a villager.
    pub fn leave(&mut self) {
        *self = Self { gossip: std::mem::take(&mut self.gossip), forgot: self.forgot, ..Self::default() };
    }

    pub fn save(&self, b: &Body, n: &mut Nbt) {
        let gossip =
            self.gossip.iter().map(|g| compound! { "Target" => super::save::from_uuid(g.about), "Type" => KINDS[g.kind].0, "Value" => g.value });
        n.set("Gossips", gossip.collect::<Vec<Nbt>>());
        n.set("LastGossipDecay", self.forgot as i64);
        if b.kind != e::VILLAGER {
            return;
        }
        n.set("RestocksToday", self.restocks);
        n.set("FoodLevel", self.food as i8);
        n.set("Inventory", self.bag.iter().map(ItemStack::to_nbt).collect::<Vec<Nbt>>());
        let mut brain = n.get("Brain").cloned().unwrap_or(Nbt::Compound(vec![]));
        let mut memories = brain.get("memories").cloned().unwrap_or(Nbt::Compound(vec![]));
        let (job, potential) = if self.settled { (self.job, None) } else { (None, self.job) };
        for (key, at) in [("job_site", job), ("potential_job_site", potential), ("home", self.bed)] {
            let key = format!("minecraft:{key}");
            memories.remove(&key);
            if let Some((x, y, z)) = at {
                let place = compound! { "dimension" => format!("minecraft:{}", b.dim.name()), "pos" => Nbt::IntArray(vec![x, y, z]) };
                memories.set(&key, compound! { "value" => place });
            }
        }
        brain.set("memories", memories);
        n.set("Brain", brain);
    }
    pub fn load(dim: Dim, n: &Nbt) -> Self {
        let list = |k: &str| n.get(k).map_or(&[][..], Nbt::as_list);
        let gossip = |g: &Nbt| {
            let kind = KINDS.iter().position(|k| Some(k.0) == g.str("Type"))?;
            let value = (g.i64("Value")? as i32).min(KINDS[kind].2);
            Some(Gossip { about: super::save::uuid(g.get("Target")?)?, kind, value }).filter(|_| value > 0)
        };
        let place = |key: &str| {
            let v = n.get("Brain")?.get("memories")?.get(&format!("minecraft:{key}"))?.get("value")?;
            let Nbt::IntArray(p) = v.get("pos")? else { return None };
            (v.str("dimension").and_then(Dim::from_name) == Some(dim) && p.len() == 3).then(|| (p[0], p[1], p[2]))
        };
        let job = place("job_site");
        Self {
            settled: job.is_some(),
            job: job.or_else(|| place("potential_job_site")),
            bed: place("home"),
            food: n.i64("FoodLevel").unwrap_or(0).clamp(0, 127) as i32,
            bag: list("Inventory").iter().map(ItemStack::from_nbt).filter(|i| !i.is_empty()).take(BAG).collect(),
            gossip: list("Gossips").iter().filter_map(gossip).collect(),
            forgot: n.i64("LastGossipDecay").unwrap_or(0).max(0) as u64,
            restocks: n.i64("RestocksToday").unwrap_or(0) as i32,
            ..Self::default()
        }
    }
}

fn nutrition(id: u16) -> i32 {
    if id == 0 { 0 } else { gourd_data::item_components(id)["villager_food"]["nutrition"].as_i64().unwrap_or(0) as i32 }
}
fn life(s: &mut Server, id: EntityId) -> Option<&mut Life> {
    Some(&mut s.mob_mut(id)?.villager.as_mut()?.life)
}
/// Middle of a block, from which reach is measured.
fn middle(p: BlockPos) -> Vec3 {
    [p.0 as f64 + 0.5, p.1 as f64 + 0.5, p.2 as f64 + 0.5]
}
/// Close enough to work.
pub fn at_work(pos: Vec3, job: BlockPos) -> bool {
    distance(middle(job), pos) < 1.9
}
/// Where to stand to use a work station.
pub fn beside(v: &View, from: Vec3, (x, y, z): BlockPos) -> Option<BlockPos> {
    let sides = [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().flat_map(|(dx, dz)| [(x + dx, y, z + dz), (x + dx, y - 1, z + dz)]);
    let stands = |p: &BlockPos| {
        let free = |p| matches!(v.space(p), Space::Open | Space::Low);
        free(*p) && free((p.0, p.1 + 1, p.2)) && matches!(v.space((p.0, p.1 - 1, p.2)), Space::Solid | Space::Low)
    };
    sides.filter(stands).min_by(|a, b| distance(floor(*a), from).total_cmp(&distance(floor(*b), from)))
}

/// Everything around that no villager has claimed, nearest first.
fn vacant(s: &Server, dim: Dim, at: BlockPos, fits: impl Fn(gourd_data::State) -> bool, claim: fn(&Life) -> Option<BlockPos>) -> Vec<BlockPos> {
    const SIDE: i32 = 24;
    let w = s.world(dim);
    let view = View::new(w);
    let (x, y, z) = at;
    let mut found: Vec<BlockPos> = (x - SIDE..=x + SIDE)
        .flat_map(|x| (z - SIDE..=z + SIDE).flat_map(move |z| (y - 6..=y + 6).map(move |y| (x, y, z))))
        .filter(|p| fits(view.state(*p)))
        .collect();
    if !found.is_empty() {
        let taken: Vec<BlockPos> = villagers(s, dim).filter_map(|(_, v)| claim(&v.life)).collect();
        found.retain(|p| !taken.contains(p));
        let far = |p: &BlockPos| distance(floor(*p), floor(at));
        found.sort_by(|a, b| far(a).total_cmp(&far(b)));
    }
    found
}
fn villagers(s: &Server, dim: Dim) -> impl Iterator<Item = (&Body, &trade::Villager)> {
    let all = s.world(dim).entities.values().filter(|x| x.body.kind == e::VILLAGER && !x.removed);
    all.filter_map(|x| Some((&x.body, x.mob().filter(|m| m.alive())?.villager.as_deref()?)))
}
fn bed(st: gourd_data::State) -> bool {
    block_in_tag(st, "beds") && prop(st, "part") == Some("head")
}

/// What a villager thinks about every few seconds.
pub fn think(s: &mut Server, id: EntityId) {
    let now = s.game_time;
    let Some(entity) = s.entity_mut(id).filter(|x| x.body.kind == e::VILLAGER) else { return };
    let (dim, pos, at, age) = (entity.body.dim, entity.body.pos, entity.body.block_pos(), entity.body.age);
    let Some(m) = entity.mob_mut() else { return };
    let grown = !m.baby();
    let Some(v) = &mut m.villager else { return };
    v.life.forget(now);
    keep_claims(s, id, dim);
    let Some(v) = s.mob(id).and_then(|m| m.villager.as_ref()) else { return };
    let nitwit = Some(v.profession) == id_of("villager_profession", "nitwit");
    let (jobless, homeless) = (grown && !nitwit && v.life.job.is_none(), v.life.bed.is_none());
    if (jobless || homeless) && age >= v.life.search {
        let own = v.profession;
        let not = v.life.unreachable;
        let wanted = |st| trade::profession_of(st).is_some_and(|p| own == trade::NONE || p == own);
        let job = if jobless { vacant(s, dim, at, wanted, |l| l.job).into_iter().find(|p| Some(*p) != not) } else { None };
        let home = if homeless { vacant(s, dim, at, bed, |l| l.bed).first().copied() } else { None };
        if let Some(l) = life(s, id) {
            l.job = l.job.or(job);
            l.bed = home.or(l.bed);
            l.search = age + if job.is_some() || home.is_some() { 100 } else { random_range(200..600) };
            l.unreachable = None;
        }
    }
    if grown {
        meet(s, id, dim, pos);
        judge(s, id, dim, pos);
        court(s, id, dim, pos);
    }
}
/// Work stations and beds may be gone, or belong to someone else who was away.
fn keep_claims(s: &mut Server, id: EntityId, dim: Dim) {
    let Some(v) = s.mob(id).and_then(|m| m.villager.as_ref()) else { return };
    let (job, home, own, settled) = (v.life.job, v.life.bed, v.profession, v.life.settled);
    let w = s.world(dim);
    let theirs = |claim: fn(&Life) -> Option<BlockPos>, p| villagers(s, dim).any(|(b, v)| b.id < id && claim(&v.life) == Some(p));
    let unknown = |p: BlockPos| w.chunk_at(p).is_none();
    let works = |p| trade::profession_of(w.get(p)).is_some_and(|q| q == own || own == trade::NONE);
    let job_ok = job.is_none_or(|p| (unknown(p) || works(p)) && !theirs(|l| l.job, p));
    let home_ok = home.is_none_or(|p| (unknown(p) || bed(w.get(p))) && !theirs(|l| l.bed, p));
    let Some(m) = s.mob_mut(id) else { return };
    let Some(v) = &mut m.villager else { return };
    if !home_ok {
        v.life.bed = None;
    }
    if !job_ok {
        (v.life.job, v.life.settled) = (None, false);
    }
    // whoever never sold anything is free to learn something else
    let fired = v.life.job.is_none() && v.xp == 0 && v.level <= 1 && name_of("villager_profession", v.profession) != "nitwit";
    if fired && v.profession != trade::NONE && (settled || !job_ok) {
        v.profession = trade::NONE;
        v.offers.clear();
        m.changed = true;
    }
}

/// It stands at its work station.
pub fn work(s: &mut Server, id: EntityId) {
    let (now, today) = (s.game_time, s.day_time / DAY);
    let Some(x) = s.entity(id) else { return };
    let (dim, pos, age) = (x.body.dim, x.body.pos, x.body.age);
    let Some(job) = x.mob().and_then(|m| m.villager.as_ref()).and_then(|v| v.life.job) else { return };
    let Some(p) = trade::profession_of(s.block(dim, job)) else { return };
    let Some(m) = s.mob_mut(id) else { return };
    let Some(v) = &mut m.villager else { return };
    v.life.rest = age + 300;
    if !v.life.settled {
        v.life.settled = true;
        if v.profession == trade::NONE {
            v.profession = p;
            v.offers.clear();
            m.changed = true;
        }
        return acts::event(s, id, 14);
    }
    let name = name_of("villager_profession", v.profession);
    let farmer = name == "farmer";
    if v.wants_restock(now, today) {
        v.renew(now);
    }
    if farmer {
        bake(&mut v.life);
    }
    if let Some(sound) = id_of("sound_event", &format!("entity.villager.work_{name}")) {
        s.sound(dim, pos, sound, 6, 1.0, random_range(0.8..1.2), None);
    }
}
/// Farmers make bread of their wheat.
fn bake(l: &mut Life) {
    let count = |l: &Life, id| l.bag.iter().filter(|i| i.id == id).map(|i| i.count).sum::<i32>();
    let loaves = (count(l, item::WHEAT) / 3).min(3);
    if loaves == 0 || count(l, item::BREAD) > 36 {
        return;
    }
    let mut wheat = loaves * 3;
    for i in l.bag.iter_mut().filter(|i| i.id == item::WHEAT) {
        wheat -= i.take(wheat).count;
    }
    l.bag.retain(|i| !i.is_empty());
    let rest = l.pack(ItemStack::new(item::BREAD, loaves));
    debug_assert!(rest.is_empty() || l.bag.len() == BAG);
}
/// There is no way to the work station.
pub fn give_up(s: &mut Server, id: EntityId) {
    if let Some(l) = life(s, id).filter(|l| !l.settled) {
        l.unreachable = l.job.take();
    }
}

/// Two villagers next to each other talk and share food.
fn meet(s: &mut Server, id: EntityId, dim: Dim, pos: Vec3) {
    let now = s.game_time;
    let near = villagers(s, dim).filter(|(b, v)| b.id != id && distance(b.pos, pos) < 4.0 && (now < v.life.chatted || now >= v.life.chatted + 1200));
    let Some((other, to, theirs)) = near.map(|(b, v)| (b.id, b.pos, v.life.clone())).next() else { return };
    let farmer = |s: &Server| s.mob(id).and_then(|m| m.villager.as_ref()).is_some_and(|v| name_of("villager_profession", v.profession) == "farmer");
    let farmer = farmer(s);
    let Some(l) = life(s, id).filter(|l| now < l.chatted || now >= l.chatted + 1200) else { return };
    l.listen(&theirs.gossip);
    l.chatted = now;
    let mut thrown = None;
    if l.carried() >= MEAL * 2 && (farmer || theirs.carried() < MEAL) {
        let plenty = |i: &&mut ItemStack| nutrition(i.id) > 0 && (i.count > i.max_stack() / 2 || i.count > 24);
        thrown = l.bag.iter_mut().find(plenty).map(|i| i.take(if i.count > i.max_stack() / 2 { i.count / 2 } else { i.count - 24 }));
    }
    if let Some(o) = life(s, other) {
        o.chatted = now;
    }
    if let Some(i) = thrown {
        let d = crate::physics::normalize([to[0] - pos[0], 0.0, to[2] - pos[2]]);
        s.drop_item(dim, [pos[0], pos[1] + 1.3, pos[2]], [d[0] * 0.3, 0.1, d[2] * 0.3], i, 10);
    }
}
/// Iron golems go after players the villagers can't stand.
fn judge(s: &mut Server, id: EntityId, dim: Dim, pos: Vec3) {
    let Some(l) = s.mob(id).and_then(|m| m.villager.as_ref()).map(|v| &v.life).filter(|l| !l.gossip.is_empty()) else { return };
    let bad = |p: &&crate::player::Player| {
        p.body.dim == dim && !p.dead && p.can_be_hurt() && distance(p.body.pos, pos) < 16.0 && l.opinion(p.profile.uuid) <= -100
    };
    let Some(foe) = s.players.values().find(bad).map(|p| p.body.id) else { return };
    for x in s.world_mut(dim).entities.values_mut() {
        if x.body.kind == e::IRON_GOLEM && distance(x.body.pos, pos) < 10.0 && x.body.nbt.i64("PlayerCreated").unwrap_or(0) == 0 {
            x.mob_mut().filter(|m| m.target.is_none()).into_iter().for_each(|m| acts::anger(m, foe));
        }
    }
}

/// Two well fed villagers with a free bed around fall in love.
fn court(s: &mut Server, id: EntityId, dim: Dim, pos: Vec3) {
    let willing = |s: &Server, id| s.mob(id).is_some_and(|m| m.age == 0 && m.love == 0 && m.villager.as_ref().is_some_and(|v| v.life.fed()));
    if !willing(s, id) {
        return;
    }
    let other = villagers(s, dim).map(|(b, _)| b).find(|b| b.id != id && distance(b.pos, pos) < 8.0 && willing(s, b.id)).map(|b| b.id);
    let at = crate::entity::block_pos(pos);
    let Some(other) = other else { return };
    if vacant(s, dim, at, bed, |l| l.bed).is_empty() {
        return;
    }
    for id in [id, other] {
        if let Some(m) = s.mob_mut(id) {
            m.love = 600;
        }
    }
}
/// The end of it: a child, if there still is a bed for it.
pub fn birth(s: &mut Server, a: EntityId, b: EntityId) {
    let parent = |s: &Server, id| {
        let x = s.entity(id)?;
        let m = x.mob().filter(|m| m.alive() && m.age == 0 && m.love > 0)?;
        let v = m.villager.as_ref().filter(|v| v.life.fed())?;
        Some((x.body.dim, x.body.pos, v.home))
    };
    let (one, two) = (parent(s, a), parent(s, b));
    for id in [a, b] {
        if let Some(m) = s.mob_mut(id) {
            m.love = 0;
        }
    }
    let (Some((dim, pos, home)), Some((.., other))) = (one, two) else { return };
    let cradle = vacant(s, dim, crate::entity::block_pos(pos), bed, |l| l.bed).first().copied();
    for id in [a, b] {
        if let Some(l) = life(s, id) {
            l.eat();
        }
        if cradle.is_none() {
            acts::event(s, id, 13);
        }
    }
    if cradle.is_none() {
        return;
    }
    for id in [a, b] {
        if let Some(m) = s.mob_mut(id) {
            m.age = 6000;
        }
    }
    let child = super::spawn_with(s, dim, pos, e::VILLAGER, |_, m| {
        m.make_baby();
        if let Some(v) = &mut m.villager {
            v.home = match random_range(0..4) {
                0 => home,
                1 => other,
                _ => v.home,
            };
            v.life.bed = cradle;
        }
    });
    if let Some(c) = child {
        acts::event(s, c, 12);
    }
}

/// Villagers pick up food and seeds.
pub fn tick(s: &mut Server) {
    if !s.tick.is_multiple_of(10) || !s.rules.mob_griefing {
        return;
    }
    for i in 0..s.worlds.len() {
        let dim = s.worlds[i].dim;
        let wanted = |id: u16| nutrition(id) > 0 || in_tag("item", "villager_picks_up", id) || [item::WHEAT, item::BONE_MEAL].contains(&id);
        let lying = s.worlds[i].entities.values().filter(|x| !x.removed);
        let lying = lying.filter_map(|x| {
            if let Kind::Item(it) = &x.kind { (it.delay == 0 && wanted(it.item.id)).then_some((x.body.id, x.body.pos, it.item.id)) } else { None }
        });
        let items: Vec<(EntityId, Vec3, u16)> = lying.collect();
        if items.is_empty() {
            continue;
        }
        let mut found = vec![];
        for (b, v) in villagers(s, dim) {
            let near = |p: Vec3| (p[0] - b.pos[0]).abs() < 1.5 && (p[2] - b.pos[2]).abs() < 1.5 && (-0.3..2.0).contains(&(p[1] - b.pos[1]));
            let farmer = name_of("villager_profession", v.profession) == "farmer";
            let mine = |id: u16| farmer || ![item::WHEAT, item::BONE_MEAL].contains(&id) || in_tag("item", "villager_picks_up", id);
            found.extend(items.iter().filter(|x| near(x.1) && mine(x.2)).map(|x| (b.id, x.0)));
        }
        for (who, what) in found {
            let Some(x) = s.world(dim).entities.get(&what).filter(|x| !x.removed) else { continue };
            let Kind::Item(it) = &x.kind else { continue };
            let item = it.item.clone();
            let before = item.count;
            let Some(l) = life(s, who) else { continue };
            let rest = l.pack(item);
            if rest.count == before {
                continue;
            }
            crate::items::taken_by(s, dim, what, who, rest);
        }
    }
}

/// Tells villagers who see it what somebody did.
pub fn witness(s: &mut Server, dim: Dim, pos: Vec3, about: Uuid, deed: Deed) {
    let seen: Vec<EntityId> = {
        let w = s.world(dim);
        let eye = [pos[0], pos[1] + 1.0, pos[2]];
        villagers(s, dim).filter(|(b, _)| distance(b.pos, pos) < 16.0 && crate::physics::clear(w, b.eye(), eye)).map(|(b, _)| b.id).collect()
    };
    for id in seen {
        if let Some(l) = life(s, id) {
            l.remember(about, deed);
        }
    }
}
/// The villager itself remembers.
pub fn remember(s: &mut Server, id: EntityId, about: Uuid, deed: Deed) {
    if let Some(l) = life(s, id) {
        l.remember(about, deed);
    }
}

impl trade::Villager {
    /// Is it time to put new goods on the shelves? At most twice a day.
    fn wants_restock(&mut self, now: u64, today: u64) -> bool {
        let new_day = now > self.restocked + DAY / 2 || now < self.restocked || self.life.day > 0 && today > self.life.day;
        self.life.day = today;
        if new_day {
            self.restocked = now;
            let missed = 2 - self.life.restocks;
            if missed > 0 {
                self.offers.iter_mut().for_each(|o| o.uses = 0);
            }
            for _ in 0..missed {
                self.offers.iter_mut().for_each(trade::Offer::settle);
            }
            self.life.restocks = 0;
        }
        let allowed = self.life.restocks == 0 || self.life.restocks < 2 && now > self.restocked + 2400;
        allowed && self.offers.iter().any(|o| o.uses > 0)
    }
    fn renew(&mut self, now: u64) {
        self.offers.iter_mut().for_each(trade::Offer::settle);
        self.restocked = now;
        self.life.restocks += 1;
    }
}

/// Work stations and beds that somebody uses.
fn places(s: &Server, dim: Dim) -> impl Iterator<Item = BlockPos> {
    villagers(s, dim).flat_map(|(_, v)| [v.life.job.filter(|_| v.life.settled), v.life.bed]).flatten()
}
/// Beds that somebody sleeps in.
pub fn beds(s: &Server, dim: Dim) -> impl Iterator<Item = BlockPos> {
    villagers(s, dim).filter_map(|(_, v)| v.life.bed)
}
/// Is this at most so many chunk sections away from a village?
pub fn near(s: &Server, dim: Dim, (x, y, z): BlockPos, sections: i32) -> bool {
    let off = |a: i32, b: i32| ((a >> 4) - (b >> 4)).abs();
    places(s, dim).any(|p| off(p.0, x).max(off(p.1, y)).max(off(p.2, z)) <= sections)
}
/// Middle of what villagers use within 64 blocks.
pub fn center(s: &Server, dim: Dim, at: BlockPos) -> Option<BlockPos> {
    let all: Vec<BlockPos> = places(s, dim).filter(|p| distance(middle(*p), middle(at)) <= 64.0).collect();
    let n = all.len() as i64;
    let mean = |f: fn(&BlockPos) -> i32| (all.iter().map(|p| f(p) as i64).sum::<i64>()).div_euclid(n) as i32;
    (n > 0).then(|| (mean(|p| p.0), mean(|p| p.1), mean(|p| p.2)))
}
/// Where villagers are.
pub fn people(s: &Server, dim: Dim, at: Vec3, r: f64) -> Vec<Vec3> {
    villagers(s, dim).map(|(b, _)| b.pos).filter(|p| distance(*p, at) < r).collect()
}
