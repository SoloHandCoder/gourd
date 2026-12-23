//! End crystals.
use crate::blocks::offset;
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::{Aabb, block, entity, info, item, metadata as md, state};
use gourd_protocol::Nbt;
use gourd_world::{BlockPos, Dim};

#[derive(Clone, Debug)]
pub struct Crystal {
    pub beam: Option<BlockPos>,
    /// Whether it stands on a slab of bedrock.
    pub bottom: bool,
    /// Can't be destroyed while the dragon is being summoned.
    pub safe: bool,
    /// Who blew it up.
    pub by: Option<EntityId>,
}
impl Default for Crystal {
    fn default() -> Self {
        Self { beam: None, bottom: true, safe: false, by: None }
    }
}
impl Crystal {
    fn show(&self, b: &mut Body) {
        b.meta.set(md::END_CRYSTAL_DATA_BEAM_TARGET, |p| match self.beam {
            Some(to) => p.bool(true).pos(to),
            None => p.bool(false),
        });
        b.meta.set(md::END_CRYSTAL_DATA_SHOW_BOTTOM, |p| p.bool(self.bottom));
    }
    pub fn save(&self, n: &mut Nbt) {
        n.set("ShowBottom", self.bottom);
        n.set("Invulnerable", self.safe);
        match self.beam {
            Some((x, y, z)) => n.set("beam_target", vec![x, y, z]),
            None => n.remove("beam_target"),
        }
    }
    pub fn load(b: &mut Body, n: &Nbt) -> Self {
        let beam = match n.get("beam_target") {
            Some(Nbt::IntArray(p)) if p.len() == 3 => Some((p[0], p[1], p[2])),
            _ => None,
        };
        let c = Self { beam, bottom: n.i64("ShowBottom") != Some(0), safe: n.i64("Invulnerable") == Some(1), by: None };
        c.show(b);
        c
    }
}

pub fn spawn(s: &mut Server, dim: Dim, pos: Vec3, c: Crystal) -> EntityId {
    let mut b = Body::new(entity::END_CRYSTAL, dim, pos);
    c.show(&mut b);
    s.spawn(b, Kind::Crystal(c))
}
/// Changes a crystal and shows it.
pub fn change(s: &mut Server, id: EntityId, f: impl FnOnce(&mut Crystal)) {
    if let Some(e) = s.entity_mut(id)
        && let Kind::Crystal(c) = &mut e.kind
    {
        f(c);
        c.show(&mut e.body);
    }
}
/// All crystals of a dimension with their positions.
pub fn all(s: &Server, dim: Dim) -> impl Iterator<Item = &Body> {
    s.world(dim).entities.values().filter(|e| !e.removed && matches!(e.kind, Kind::Crystal(_))).map(|e| &e.body)
}

/// Any damage makes a crystal explode. False if this is no crystal.
pub fn strike(s: &mut Server, id: EntityId, cause: Cause) -> bool {
    let dragon = cause.attacker.and_then(|a| s.body(a)).is_some_and(|b| b.kind == entity::ENDER_DRAGON);
    let Some(e) = s.entity_mut(id) else { return false };
    let Kind::Crystal(c) = &mut e.kind else { return false };
    if e.removed || dragon || c.safe && !cause.is("bypasses_invulnerability") {
        return true;
    }
    c.by = cause.attacker;
    let (dim, pos) = (e.body.dim, e.body.pos);
    e.removed = true;
    if !cause.is("is_explosion") {
        crate::combat::explode(s, dim, pos, 6.0, false, Some(id));
    }
    super::fight::crystal_destroyed(s, id, cause);
    true
}

/// Crystals in the End keep a fire burning.
pub fn tick(s: &mut Server) {
    let spots: Vec<BlockPos> = all(s, Dim::End).map(Body::block_pos).collect();
    for p in spots {
        if s.world(Dim::End).loaded(p) && s.block(Dim::End, p) == state::AIR {
            s.set_block(Dim::End, p, state::FIRE);
        }
    }
}

/// Right click with an end crystal on a block.
pub fn place(s: &mut Server, player: EntityId, hand: i32, on: BlockPos) -> bool {
    let Some(p) = s.players.get(&player) else { return false };
    let (dim, creative) = (p.body.dim, p.creative());
    let slot = p.inventory.hand_slot(hand);
    let mut held = p.inventory.slots[slot].clone();
    if held.id != item::END_CRYSTAL || !matches!(info(s.block(dim, on)).block, block::OBSIDIAN | block::BEDROCK) {
        return false;
    }
    let up = offset(on, 1);
    let [x, y, z] = [up.0 as f64, up.1 as f64, up.2 as f64];
    let room = Aabb { min: [x, y, z], max: [x + 1.0, y + 2.0, z + 1.0] };
    let bodies = s.players.values().filter(|p| !p.dead).map(|p| &p.body).chain(s.world(dim).entities.values().map(|e| &e.body));
    let taken = bodies.filter(|b| b.dim == dim).any(|b| crate::physics::overlaps(&crate::physics::body_box(b), &room));
    if s.block(dim, up) != state::AIR || taken {
        return false;
    }
    spawn(s, dim, [x + 0.5, y, z + 0.5], Crystal { bottom: false, ..Default::default() });
    if !creative {
        held.take(1);
        s.set_slot(player, slot, held);
    }
    if dim == Dim::End {
        super::fight::try_respawn(s);
    }
    true
}
