//! The wither: three heads that shoot, and walls that don't last.
use super::victims;
use crate::blocks::roll;
use crate::bossbar::Bar;
use crate::entity::{Body, EntityId, Vec3, block_pos, distance};
use crate::physics::{self, normalize};
use crate::server::Server;
use crate::survival::{Cause, heal, health};
use gourd_data::{block, block_in_tag, entity, in_tag, info, metadata as md, state};
use gourd_protocol::Nbt;
use gourd_world::{BlockPos, Dim};
use rand::random_range;

/// Ticks it needs to appear.
const BIRTH: i32 = 220;
const HEADS: [(u8, u8); 3] = [md::WITHER_BOSS_DATA_TARGET_A, md::WITHER_BOSS_DATA_TARGET_B, md::WITHER_BOSS_DATA_TARGET_C];

#[derive(Clone, Debug, Default)]
pub struct Wither {
    /// Ticks until it is born and can be hurt.
    birth: i32,
    /// Ticks until it breaks the blocks around it.
    pub(super) breaking: i32,
    targets: [Option<EntityId>; 3],
    /// When (`Body::age`) the side heads act next, and how often they had nothing to do.
    next: [u32; 2],
    pub(super) bored: [i32; 2],
    reload: i32,
    /// Where it drifts without enemies.
    wander: Option<Vec3>,
}
impl Wither {
    pub fn save(&self, n: &mut Nbt) {
        n.set("Invul", self.birth);
    }
    pub fn load(&mut self, n: &Nbt) {
        self.birth = n.i64("Invul").unwrap_or(0) as i32;
    }
}

pub(super) fn shield(s: &mut Server, id: EntityId, amount: f32, cause: Cause, direct: Option<u16>, attacker: Option<u16>) -> Option<f32> {
    let powered = s.mob(id).is_some_and(|m| m.health <= m.max / 2.0);
    let Some(super::Boss::Wither(w)) = super::boss_mut(s, id) else { return None };
    if cause.is("bypasses_invulnerability") {
        return Some(amount);
    }
    let light = |k| matches!(k, entity::ARROW | entity::SPECTRAL_ARROW | entity::TRIDENT | entity::WIND_CHARGE);
    if w.birth > 0
        || cause.is("wither_immune_to")
        || powered && direct.is_some_and(light)
        || attacker.is_some_and(|a| in_tag("entity_type", "wither_friends", a) || a == entity::WITHER)
    {
        return None;
    }
    if w.breaking <= 0 {
        w.breaking = 20;
    }
    w.bored.iter_mut().for_each(|b| *b += 3);
    Some(amount)
}

/// Is this one of the slow blue skulls that go through almost everything?
pub fn dangerous(b: &Body) -> bool {
    b.kind == entity::WITHER_SKULL && b.meta.get(md::WITHER_SKULL_DATA_DANGEROUS).and_then(|mut r| r.bool().ok()) == Some(true)
}

/// Position of a head: the middle one, right, left.
fn head(b: &Body, i: usize) -> Vec3 {
    if i == 0 {
        return [b.pos[0], b.pos[1] + 3.0, b.pos[2]];
    }
    let (sin, cos) = (b.yaw as f64 + 180.0 * (i - 1) as f64).to_radians().sin_cos();
    [b.pos[0] + cos * 1.3, b.pos[1] + 2.2, b.pos[2] + sin * 1.3]
}
fn shoot(s: &mut Server, id: EntityId, from: usize, to: Vec3, blue: bool) {
    let Some(b) = s.body(id) else { return };
    let (dim, pos, from) = (b.dim, b.pos, head(b, from));
    s.level_event(dim, block_pos(pos), 1024, 0, None);
    let dir = normalize(std::array::from_fn(|i| to[i] - from[i]));
    let skull = crate::combat::shoot(s, Some(id), entity::WITHER_SKULL, dim, from, dir.map(|c| c * 0.1), 8.0);
    if let Some(b) = skull.and_then(|i| s.body_mut(i)) {
        b.meta.set(md::WITHER_SKULL_DATA_DANGEROUS, |p| p.bool(blue));
    }
}
/// Middle of the upper half, where skulls are aimed at.
fn chest(b: &Body) -> Vec3 {
    [b.pos[0], b.pos[1] + b.ty().eye * b.scale * 0.5, b.pos[2]]
}

impl Wither {
    pub(super) fn tick(&mut self, s: &mut Server, id: EntityId) {
        if s.difficulty() == 0 {
            return super::remove(s, id);
        }
        let Some(b) = s.body(id) else { return };
        let (dim, age, pos) = (b.dim, b.age, b.pos);
        self.show_bar(s, id);
        let dying = s.mob_mut(id).map_or(0, |m| {
            m.dying += (m.dying > 0) as u32;
            m.dying
        });
        if dying > 20 {
            s.entity_event(id, 60);
            return super::remove(s, id);
        }
        if dying == 0 && s.body(id).is_some_and(|b| b.marked(crate::entity::mark::NO_AI)) {
            return;
        }
        if dying == 0 && self.birth > 0 {
            self.birth -= 1;
            if self.birth == 0 {
                let eye = s.body(id).map_or(pos, Body::eye);
                crate::combat::explode(s, dim, eye, 7.0, false, Some(id));
                s.global_event(dim, block_pos(pos), 1023);
            }
            if age % 10 == 0 {
                heal(s, id, 10.0);
            }
        } else if dying == 0 {
            self.choose(s, id, dim, age);
            self.shoot(s, id, dim, age);
            self.smash(s, dim, pos);
            if age % 20 == 0 {
                heal(s, id, 1.0);
            }
            if roll(160) == 0 {
                s.sound(dim, pos, gourd_data::sound::ENTITY_WITHER_AMBIENT, 5, 1.0, crate::survival::pitch(), None);
            }
        }
        self.fly(s, id, dim);
        let (birth, targets, h) = (self.birth, self.targets, health(s, id).unwrap_or(0.0));
        if let Some(b) = s.body_mut(id) {
            b.meta.set(md::WITHER_BOSS_DATA_ID_INV, |p| p.varint(birth));
            for (field, t) in HEADS.iter().zip(targets) {
                b.meta.set(*field, |p| p.varint(t.unwrap_or(0)));
            }
            b.meta.set(md::LIVING_ENTITY_DATA_HEALTH_ID, |p| p.f32(h));
        }
    }

    fn show_bar(&self, s: &mut Server, id: EntityId) {
        let (Some(b), Some(m)) = (s.body(id), s.mob(id)) else { return };
        let players = b.seen_by.iter().filter_map(|p| s.players.get(p)).map(|p| p.profile.uuid).collect();
        let progress = if self.birth > 0 { 1.0 - self.birth as f32 / BIRTH as f32 } else { m.health / m.max };
        let name = crate::survival::display_name(s, id);
        let bar = *s.bosses.bars.entry(id).or_insert_with(|| {
            let mut bar = Bar::new(name.clone());
            (bar.look.color, bar.look.darken_sky) = (5, true);
            s.bossbars.add(bar)
        });
        if let Some(b) = s.bossbars.get_mut(bar) {
            (b.players, b.look.progress, b.look.name) = (players, progress.clamp(0.0, 1.0), name);
        }
    }

    fn enemies(s: &Server, id: EntityId, dim: Dim, pos: Vec3, range: f64) -> Vec<EntityId> {
        let enemy = |v: &EntityId| {
            s.body(*v).is_some_and(|b| {
                !in_tag("entity_type", "wither_friends", b.kind)
                    && !matches!(b.kind, entity::WITHER | entity::ARMOR_STAND | entity::ENDER_DRAGON)
                    && sees(s, id, b)
            })
        };
        victims(s, dim, pos, range, id).into_iter().map(|v| v.0).filter(enemy).collect()
    }
    fn choose(&mut self, s: &Server, id: EntityId, dim: Dim, age: u32) {
        let Some(pos) = s.body(id).map(|b| b.pos) else { return };
        let near = |t: &EntityId, range: f64| {
            let alive = health(s, *t).is_some_and(|h| h > 0.0) && s.players.get(t).is_none_or(|p| p.can_be_hurt() && !p.dead);
            alive && s.body(*t).is_some_and(|b| b.dim == dim && distance(b.pos, pos) < range)
        };
        self.targets[0] = self.targets[0].filter(|t| near(t, 60.0));
        if age % 10 == 0 {
            let revenge = s.mob(id).and_then(|m| m.last_attacker).filter(|a| near(a, 40.0));
            let gap = |i: &EntityId| s.body(*i).map_or(f64::MAX, |b| distance(b.pos, pos));
            let nearest = || Self::enemies(s, id, dim, pos, 40.0).into_iter().min_by(|a, b| gap(a).total_cmp(&gap(b)));
            self.targets[0] = revenge.or(self.targets[0]).or_else(nearest);
        }
        for t in &mut self.targets[1..] {
            *t = t.filter(|t| near(t, 30.0));
        }
    }
    fn shoot(&mut self, s: &mut Server, id: EntityId, dim: Dim, age: u32) {
        let aim = |s: &Server, t: Option<EntityId>| t.and_then(|t| s.body(t)).filter(|b| sees(s, id, b)).map(chest);
        let Some(pos) = s.body(id).map(|b| b.pos) else { return };
        self.reload -= 1;
        if self.reload <= 0
            && let Some(to) = aim(s, self.targets[0]).filter(|t| distance(*t, pos) < 20.0)
        {
            self.reload = 40;
            shoot(s, id, 0, to, roll(1000) == 0);
        }
        for i in 0..2 {
            if age < self.next[i] {
                continue;
            }
            self.next[i] = age + random_range(10..20);
            self.bored[i] += 1;
            if s.difficulty() >= 2 && self.bored[i] > 16 {
                self.bored[i] = 0;
                let to = [pos[0] + random_range(-10.0..10.0), pos[1] + random_range(-5.0..5.0), pos[2] + random_range(-10.0..10.0)];
                shoot(s, id, i + 1, to, true);
            }
            if self.targets[i + 1].is_none() {
                let list = Self::enemies(s, id, dim, pos, 20.0);
                self.targets[i + 1] = (!list.is_empty()).then(|| list[roll(list.len() as i32) as usize]);
            } else if let Some(to) = aim(s, self.targets[i + 1]) {
                shoot(s, id, i + 1, to, false);
                self.next[i] = age + random_range(40..60);
                self.bored[i] = 0;
            } else {
                self.targets[i + 1] = None;
            }
        }
    }
    /// Breaks out of whatever it is stuck in, a second after it was hurt.
    fn smash(&mut self, s: &mut Server, dim: Dim, pos: Vec3) {
        if self.breaking <= 0 {
            return;
        }
        self.breaking -= 1;
        if self.breaking > 0 || !s.rules.mob_griefing {
            return;
        }
        let (x, y, z) = block_pos(pos);
        let mut any = false;
        for p in (-1..=1).flat_map(|dx| (0..=3).flat_map(move |dy| (-1..=1).map(move |dz| (x + dx, y + dy, z + dz)))) {
            let st = s.block(dim, p);
            if !super::is_air(st) && !block_in_tag(st, "wither_immune") {
                s.destroy_block(dim, p, true);
                any = true;
            }
        }
        if any {
            s.level_event(dim, (x, y, z), 1022, 0, None);
        }
    }

    fn fly(&mut self, s: &mut Server, id: EntityId, dim: Dim) {
        let goal = self.targets[0].filter(|_| self.birth == 0).and_then(|t| s.body(t)).map(|b| b.pos);
        let powered = s.mob(id).is_some_and(|m| m.health <= m.max / 2.0);
        let Some(mut b) = s.body(id).cloned() else { return };
        let mut v = [b.vel[0], b.vel[1] * 0.6, b.vel[2]];
        if let Some(t) = goal {
            self.wander = None;
            // hovers above its enemy until it wears its armour
            if b.pos[1] < t[1] || !powered && b.pos[1] < t[1] + 5.0 {
                v[1] = v[1].max(0.0) * 0.4 + 0.3;
            }
            let d = [t[0] - b.pos[0], t[2] - b.pos[2]];
            let far = d[0].hypot(d[1]);
            if far > 3.0 {
                v[0] = v[0] * 0.4 + d[0] / far * 0.3;
                v[2] = v[2] * 0.4 + d[1] / far * 0.3;
            }
        } else if self.birth == 0 {
            if roll(100) == 0 {
                self.wander = Some([b.pos[0] + random_range(-8.0..8.0), b.pos[1] + random_range(-2.0..4.0), b.pos[2] + random_range(-8.0..8.0)]);
            }
            if let Some(w) = self.wander {
                let to = normalize(std::array::from_fn(|i| w[i] - b.pos[i]));
                (0..3).for_each(|i| v[i] += to[i] * 0.05);
                v[1] += 0.08;
                self.wander = Some(w).filter(|w| distance(*w, b.pos) > 1.5);
            }
        }
        if v[0] * v[0] + v[2] * v[2] > 0.05 {
            b.yaw = v[2].atan2(v[0]).to_degrees() as f32 - 90.0;
        }
        b.vel = v;
        physics::move_body(s.world(dim), &mut b, 0.0);
        b.vel = [b.vel[0] * 0.91, (b.vel[1] - 0.08) * 0.98, b.vel[2] * 0.91];
        if let Some(t) = self.targets[0].and_then(|t| s.body(t)) {
            let d = [t.pos[0] - b.pos[0], t.eye()[1] - b.eye()[1], t.pos[2] - b.pos[2]];
            b.head_yaw = d[2].atan2(d[0]).to_degrees() as f32 - 90.0;
            b.pitch = -d[1].atan2(d[0].hypot(d[2])).to_degrees() as f32;
        } else {
            b.head_yaw = b.yaw;
        }
        if let Some(real) = s.body_mut(id) {
            (real.pos, real.vel, real.yaw, real.head_yaw, real.pitch) = (b.pos, b.vel, b.yaw, b.head_yaw, b.pitch);
            (real.on_ground, real.fall_distance) = (b.on_ground, 0.0);
        }
    }
}
fn sees(s: &Server, id: EntityId, b: &Body) -> bool {
    s.body(id).is_some_and(|w| physics::clear(s.world(w.dim), w.eye(), b.eye()))
}

// ---- building one ----

/// Is there a body of a wither below, with this as the place of one of its heads?
pub fn wants_skull(s: &Server, dim: Dim, at: BlockPos) -> bool {
    let soul = |p| block_in_tag(s.block(dim, p), "wither_summon_base_blocks");
    s.difficulty() != 0
        && at.1 >= dim.min_y() + 2
        && [(1, 0), (0, 1)].iter().any(|(dx, dz)| {
            (-1..=1).any(|shift| {
                let cell = |side: i32, down: i32| (at.0 + dx * (shift + side), at.1 - down, at.2 + dz * (shift + side));
                let feet_free = [-1, 1].iter().all(|i| super::is_air(s.block(dim, cell(*i, 2))));
                (-1..=1).all(|i| soul(cell(i, 1))) && soul(cell(0, 2)) && feet_free
            })
        })
}
/// A wither skeleton skull was put somewhere: maybe it completes a wither. True if one appeared.
pub fn skull_placed(s: &mut Server, dim: Dim, at: BlockPos) -> bool {
    let is_skull = |s: &Server, p| matches!(info(s.block(dim, p)).block, block::WITHER_SKELETON_SKULL | block::WITHER_SKELETON_WALL_SKULL);
    if !is_skull(s, at) || s.difficulty() == 0 || at.1 < dim.min_y() + 2 {
        return false;
    }
    for (dx, dz) in [(1, 0), (0, 1)] {
        for shift in -1..=1 {
            let (x, y, z) = (at.0 + dx * shift, at.1, at.2 + dz * shift);
            let cell = |side: i32, down: i32| (x + dx * side, y - down, z + dz * side);
            let soul = |p| block_in_tag(s.block(dim, p), "wither_summon_base_blocks");
            let fits = (-1..=1).all(|i| is_skull(s, cell(i, 0)) && soul(cell(i, 1)))
                && soul(cell(0, 2))
                && [-1, 1].iter().all(|i| super::is_air(s.block(dim, cell(*i, 2))));
            if !fits {
                continue;
            }
            for p in (-1..=1).flat_map(|i| (0..3).map(move |d| cell(i, d))) {
                let old = s.block(dim, p);
                if old != state::AIR {
                    s.set_block(dim, p, 0);
                    s.level_event(dim, p, 2001, old as i32, None);
                }
            }
            let bottom = cell(0, 2);
            let pos = [bottom.0 as f64 + 0.5, bottom.1 as f64 + 0.55, bottom.2 as f64 + 0.5];
            if let Some(id) = spawn(s, dim, pos, if dx == 1 { 0.0 } else { 90.0 }) {
                crate::progress::summoned(s, id, 50.0);
            }
            return true;
        }
    }
    false
}
/// A wither that is about to be born.
pub fn spawn(s: &mut Server, dim: Dim, pos: Vec3, yaw: f32) -> Option<EntityId> {
    crate::mobs::spawn_with(s, dim, pos, entity::WITHER, |b, m| {
        (b.yaw, b.head_yaw) = (yaw, yaw);
        m.health = m.max / 3.0;
        m.persistent = true;
        if let Some(super::Boss::Wither(w)) = m.boss.as_deref_mut() {
            w.birth = BIRTH;
        }
    })
}
