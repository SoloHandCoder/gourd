//! Who is where: a snapshot of players and mobs taken once per tick, so mobs can look at each other while they move.
use super::table::Kinds;
use crate::entity::{Body, EntityId, Kind, Vec3, distance};
use crate::near::Crowd;
use crate::player::GameMode;
use crate::server::Server;
use gourd_data::entity::PLAYER;
use gourd_data::fast::{HashMap, HashSet};
use gourd_world::ChunkPos;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct Snap {
    pub id: EntityId,
    pub kind: u16,
    pub uuid: Uuid,
    pub pos: Vec3,
    /// Half width and height.
    pub half: f64,
    pub height: f64,
    pub eye: f64,
    pub baby: bool,
    /// May be attacked: alive, and in survival if it is a player.
    pub prey: bool,
    pub in_love: bool,
    pub tame: bool,
    pub sneaking: bool,
    /// Look direction, players only.
    pub look: Vec3,
    /// Items in both hands, players only.
    pub held: [u16; 2],
    /// Wears a carved pumpkin.
    pub masked: bool,
    pub riding: bool,
    /// Wears gold, players only.
    pub gilded: bool,
    /// Leads a patrol.
    pub captain: bool,
}
impl Snap {
    pub fn of(b: &Body) -> Self {
        Self {
            id: b.id,
            kind: b.kind,
            uuid: b.uuid,
            pos: b.pos,
            half: b.ty().width * b.scale / 2.0,
            height: b.ty().height * b.scale,
            eye: b.ty().eye * b.scale,
            baby: false,
            prey: true,
            in_love: false,
            tame: false,
            sneaking: false,
            look: [0.0; 3],
            held: [b.equipment[0].id, b.equipment[1].id],
            masked: false,
            riding: b.vehicle.is_some(),
            gilded: false,
            captain: !b.equipment[5].is_empty() && super::raid::is_captain(b),
        }
    }
    pub fn eyes(&self) -> Vec3 {
        [self.pos[0], self.pos[1] + self.eye, self.pos[2]]
    }
}

pub struct Senses {
    all: Vec<Snap>,
    by_id: HashMap<EntityId, u32>,
    cells: HashMap<ChunkPos, Vec<u32>>,
    /// Indices into `all`.
    pub players: Vec<u32>,
    /// Mobs close enough to a player to be simulated.
    pub active: HashSet<EntityId>,
    /// Merchants with an open window.
    pub trading: Vec<EntityId>,
    pub raining: bool,
    /// Villagers work from morning to afternoon.
    pub work_time: bool,
    pub night: bool,
    pub universal_anger: bool,
    /// The rule `max_entity_cramming`.
    cramming: usize,
    crowd: Crowd,
}

impl Senses {
    pub fn new(s: &mut Server, world: usize, reach: i32) -> Self {
        let w = &mut s.worlds[world];
        let mut out = Self {
            all: vec![],
            by_id: HashMap::default(),
            cells: HashMap::default(),
            players: vec![],
            active: HashSet::default(),
            trading: vec![],
            work_time: (2000..9000).contains(&(s.day_time % 24000)),
            night: s.day_time % 24000 >= 12000,
            universal_anger: s.rules.universal_anger,
            raining: s.weather.raining() && w.dim == gourd_world::Dim::Overworld,
            cramming: s.rules.max_entity_cramming.max(0) as usize,
            crowd: Crowd::default(),
        };
        for p in s.players.values().filter(|p| p.body.dim == w.dim && p.gamemode != GameMode::Spectator && !p.dead) {
            out.players.push(out.all.len() as u32);
            out.all.push(Snap {
                prey: p.can_be_hurt() && p.vitals.health > 0.0,
                sneaking: p.sneaking,
                look: p.body.look(),
                masked: p.body.equipment[5].id == gourd_data::item::CARVED_PUMPKIN,
                gilded: p.body.equipment[2..6].iter().any(|i| gourd_data::in_tag("item", "piglin_safe_armor", i.id)),
                ..Snap::of(&p.body)
            });
        }
        if out.players.is_empty() {
            return out;
        }
        out.trading = s.players.values().filter_map(|p| Some(crate::containers::merchant(p)?.0)).collect();
        w.near.update(out.players().map(|p| chunk(p.pos)), reach);
        out.crowd = Crowd::new(out.players().map(|p| p.pos));
        for e in w.entities.values() {
            let Kind::Mob(m) = &e.kind else { continue };
            let c = e.body.chunk();
            if e.removed || !w.near.contains(c) || !w.chunks.contains_key(&c) {
                continue;
            }
            out.active.insert(e.body.id);
            if m.alive() {
                out.all.push(Snap { baby: m.baby(), in_love: m.love > 0, tame: m.tame, ..Snap::of(&e.body) });
            }
        }
        for (i, s) in out.all.iter().enumerate() {
            out.by_id.insert(s.id, i as u32);
            out.cells.entry(chunk(s.pos)).or_default().push(i as u32);
        }
        out
    }
    /// The crowd that crushes somebody right now. To be asked every other tick: it hurts one time in two.
    pub fn crammed(&self, b: &Body) -> Option<Vec<EntityId>> {
        let (half, height) = (b.ty().width * b.scale / 2.0, b.ty().height * b.scale);
        let touches = |s: &&Snap| {
            let gap = (s.pos[0] - b.pos[0]).abs().max((s.pos[2] - b.pos[2]).abs());
            s.id != b.id && !s.riding && gap < half + s.half && b.pos[1] < s.pos[1] + s.height && s.pos[1] < b.pos[1] + height
        };
        if self.cramming == 0 || rand::random() {
            return None;
        }
        let crowd: Vec<_> = self.near(b.pos, half + 1.5).filter(touches).map(|s| s.id).collect();
        (crowd.len() >= self.cramming).then_some(crowd)
    }
    pub fn get(&self, id: EntityId) -> Option<&Snap> {
        self.by_id.get(&id).map(|i| &self.all[*i as usize])
    }
    pub fn by_uuid(&self, id: Uuid) -> Option<&Snap> {
        self.players().find(|p| p.uuid == id)
    }
    pub fn players(&self) -> impl Iterator<Item = &Snap> {
        self.players.iter().map(|i| &self.all[*i as usize])
    }
    /// Everyone within `r` blocks.
    pub fn near(&self, pos: Vec3, r: f64) -> impl Iterator<Item = &Snap> {
        let (a, b) = (chunk([pos[0] - r, 0.0, pos[2] - r]), chunk([pos[0] + r, 0.0, pos[2] + r]));
        (a.0..=b.0)
            .flat_map(move |x| (a.1..=b.1).map(move |z| (x, z)))
            .filter_map(|c| self.cells.get(&c))
            .flatten()
            .map(|i| &self.all[*i as usize])
            .filter(move |s| distance(s.pos, pos) <= r)
    }
    pub fn nearest(&self, pos: Vec3, r: f64, f: impl Fn(&Snap) -> bool) -> Option<&Snap> {
        self.near(pos, r).filter(|s| f(s)).min_by(|a, b| distance(a.pos, pos).total_cmp(&distance(b.pos, pos)))
    }
    pub fn nearest_of(&self, pos: Vec3, r: f64, kinds: Kinds) -> Option<&Snap> {
        self.nearest(pos, r, |s| kinds.contains(&s.kind) && s.prey)
    }
    /// Distance to the closest player of any game mode.
    pub fn player_distance(&self, pos: Vec3) -> f64 {
        self.crowd.distance(pos)
    }
    pub fn nearest_player(&self, pos: Vec3, r: f64, f: impl Fn(&Snap) -> bool) -> Option<&Snap> {
        self.players().filter(|s| distance(s.pos, pos) <= r && f(s)).min_by(|a, b| distance(a.pos, pos).total_cmp(&distance(b.pos, pos)))
    }
}

fn chunk(p: Vec3) -> ChunkPos {
    (p[0].floor() as i32 >> 4, p[2].floor() as i32 >> 4)
}
pub fn is_player(s: &Snap) -> bool {
    s.kind == PLAYER
}
