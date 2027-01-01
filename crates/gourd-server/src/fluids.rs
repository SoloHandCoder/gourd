//! Water and lava: flowing, falling, forming sources and turning into stone.
use crate::blocks::family::{Family, family, tagged};
use crate::blocks::shape::*;
use crate::blocks::{offset, roll};
use crate::server::Server;
use crate::world::View;
use gourd_data::fast::HashSet;
use gourd_data::{State, block, flag, info, prop, prop_int, shape, state};
use gourd_world::{BlockPos, Dim};
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Fluid ticks processed per dimension and game tick; the rest waits.
const MAX_TICKS: usize = 65_536;

/// Waiting fluid ticks: (position, fluid kind).
#[derive(Default)]
pub struct Schedule {
    due: BTreeMap<u64, Vec<(BlockPos, u8)>>,
    waiting: HashSet<(BlockPos, u8)>,
}
impl Schedule {
    fn add(&mut self, at: u64, p: BlockPos, kind: u8) {
        if self.waiting.insert((p, kind)) {
            self.due.entry(at).or_default().push((p, kind));
        }
    }
    /// Everything waiting: due time and position.
    pub fn iter(&self) -> impl Iterator<Item = (u64, BlockPos)> + '_ {
        self.due.iter().flat_map(|(due, l)| l.iter().map(|t| (*due, t.0)))
    }
    fn take(&mut self, now: u64) -> Vec<(BlockPos, u8)> {
        let mut out = vec![];
        while out.len() < MAX_TICKS
            && let Some(e) = self.due.first_entry()
            && *e.key() <= now
        {
            out.extend(e.remove());
        }
        out.iter().for_each(|t| _ = self.waiting.remove(t));
        out
    }
}

/// How a fluid behaves in a dimension.
#[derive(Clone, Copy)]
struct Fluid {
    /// 1 water, 2 lava, as in `StateInfo::fluid_kind`
    kind: u8,
    delay: u64,
    /// Amount lost per block.
    drop: i32,
    /// How far it looks for a way down.
    slope: i32,
    /// Do two sources make a third?
    renews: bool,
}
fn fluid(kind: u8, dim: Dim) -> Fluid {
    match (kind, dim) {
        (1, _) => Fluid { kind, delay: 5, drop: 1, slope: 4, renews: true },
        (_, Dim::Nether) => Fluid { kind, delay: 10, drop: 1, slope: 4, renews: false },
        _ => Fluid { kind, delay: 30, drop: 2, slope: 2, renews: false },
    }
}
/// Contents of a cell: nothing, or an amount 1-8; 8 is a source or falling.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Flow {
    Empty,
    Source,
    Falling,
    Amount(i32),
}
impl Fluid {
    fn state(&self, f: Flow) -> State {
        let level = match f {
            Flow::Empty => return 0,
            Flow::Source => 0,
            Flow::Falling => 8,
            Flow::Amount(a) => 8 - a,
        };
        // the only property is `level`, so ids are consecutive
        (if self.kind == 1 { state::WATER } else { state::LAVA }) + level as State
    }
    fn read(&self, s: State) -> Flow {
        let i = info(s);
        match i.fluid_kind() == self.kind {
            false => Flow::Empty,
            _ if i.fluid_source() => Flow::Source,
            _ if i.fluid_falling() || i.fluid_amount() >= 8 => Flow::Falling,
            _ => Flow::Amount(i.fluid_amount() as i32),
        }
    }
}

/// Asks for a flow update of the fluid at `p`, unless it just hardens.
pub fn schedule(s: &mut Server, dim: Dim, p: BlockPos) {
    let st = s.block(dim, p);
    let kind = info(st).fluid_kind();
    if kind == 0 || family(st) == Family::Liquid && harden(s, dim, p, st) {
        return;
    }
    let at = s.game_time + fluid(kind, dim).delay;
    let w = s.world_mut(dim);
    w.fluid_ticks.add(at, p, kind);
    if st == state::WATER && bubble_source(w.get(offset(p, DOWN))).is_some() {
        s.schedule_tick(dim, p, 20);
    }
}

/// Lava next to water becomes stone, water next to blue ice becomes ice.
fn harden(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let w = s.world(dim);
    let ice = |f: usize| is(w.get(offset(p, f)), block::BLUE_ICE);
    if info(st).fluid_kind() == 1 {
        let freezes = SIDES.into_iter().any(ice);
        if freezes {
            s.set_block(dim, p, state::BRITTLE_ICE);
        }
        return freezes;
    }
    let to = if (1..6).any(|f| info(w.get(offset(p, f))).fluid_kind() == 1) {
        if info(st).fluid_source() { state::OBSIDIAN } else { state::COBBLESTONE }
    } else if is(w.get(offset(p, DOWN)), block::SOUL_SOIL) && (1..6).any(ice) {
        state::BASALT
    } else {
        return false;
    };
    s.set_block(dim, p, to);
    s.level_event(dim, p, 1501, 0, None);
    true
}

/// Is there room between two neighbouring blocks' shapes for a fluid to pass from `a` in direction `f` to `b`?
fn passes(a: State, b: State, f: usize) -> bool {
    /// Per shape and face: which of the 16x16 cells of that face are closed.
    static FACES: LazyLock<Vec<[[u16; 16]; 6]>> = LazyLock::new(|| {
        let shapes = (0..gourd_data::state_count()).map(|s| info(s as State).collision).max().unwrap_or(0) + 1;
        (0..shapes).map(|id| std::array::from_fn(|f| face_mask(id, f))).collect()
    });
    let (a, b) = (info(a), info(b));
    if a.is(flag::FULL_COLLISION) || b.is(flag::FULL_COLLISION) {
        return false;
    }
    let (x, y) = (&FACES[a.collision as usize][f], &FACES[b.collision as usize][opposite(f)]);
    x.iter().zip(y).any(|(x, y)| x | y != u16::MAX)
}
fn face_mask(id: u16, f: usize) -> [u16; 16] {
    // axis of the face and the two axes along it
    let (axis, u, v) = [(1, 0, 2), (2, 0, 1), (0, 1, 2)][f / 2];
    let mut mask = [0; 16];
    for b in shape(id).iter().filter(|b| if f % 2 == 1 { b.max[axis] >= 1.0 } else { b.min[axis] <= 0.0 }) {
        let inside = |a: usize, i: usize| (b.min[a]..b.max[a]).contains(&((i as f64 + 0.5) / 16.0));
        for (i, row) in mask.iter_mut().enumerate().filter(|(i, _)| inside(u, *i)) {
            let _ = i;
            *row |= (0..16).filter(|j| inside(v, *j)).fold(0, |m, j| m | 1 << j);
        }
    }
    mask
}

/// Blocks that hold water themselves instead of being washed away.
pub fn is_container(s: State) -> bool {
    prop(s, "waterlogged").is_some()
        || matches!(family(s), Family::Seagrass | Family::TallSeagrass)
        || matches!(family(s), Family::Vines | Family::VinesBody) && info(s).fluid != 0
}
/// Can water be put into this block?
pub fn takes_water(s: State) -> bool {
    prop(s, "waterlogged") == Some("false") && prop(s, "type") != Some("double")
}

impl Fluid {
    fn may_enter(&self, from: State, f: usize, to: State) -> bool {
        let open = is_air(to) || tagged!(to, "washed_away_by_fluids") || is_container(to);
        open && self.read(to) != Flow::Source && passes(from, to, f)
    }
    fn holds(&self, to: State, flow: Flow) -> bool {
        !is_container(to) || self.kind == 1 && flow == Flow::Source && takes_water(to)
    }
    /// What should be at `p`, judging from its neighbours.
    fn settle(&self, w: &View, p: BlockPos, st: State) -> Flow {
        let (mut most, mut sources) = (0, 0);
        for f in SIDES {
            let n = w.get(offset(p, f));
            let flow = self.read(n);
            if flow == Flow::Empty || !passes(st, n, f) {
                continue;
            }
            match flow {
                Flow::Amount(a) => most = most.max(a),
                _ => most = 8,
            }
            sources += (flow == Flow::Source) as i32;
        }
        if self.renews && sources >= 2 {
            let below = w.get(offset(p, DOWN));
            if info(below).is(flag::SOLID) || self.read(below) == Flow::Source {
                return Flow::Source;
            }
        }
        let above = w.get(offset(p, UP));
        if self.read(above) != Flow::Empty && passes(st, above, UP) {
            return Flow::Falling;
        }
        if most > self.drop { Flow::Amount(most - self.drop) } else { Flow::Empty }
    }
    /// Would the fluid fall down at `p`?
    fn is_hole(&self, w: &View, p: BlockPos, st: State) -> bool {
        let below = w.get(offset(p, DOWN));
        passes(st, below, DOWN)
            && (self.read(below) != Flow::Empty
                || (is_air(below) || tagged!(below, "washed_away_by_fluids") || is_container(below)) && !is_container(below))
    }
    /// Steps to the nearest hole, going on from `p` which was entered from `from`.
    fn slope(&self, w: &View, p: BlockPos, st: State, from: usize, step: i32) -> i32 {
        let mut best = 1000;
        for f in SIDES.into_iter().filter(|f| *f != from) {
            let q = offset(p, f);
            let n = w.get(q);
            if !self.may_enter(st, f, n) || is_container(n) {
                continue;
            }
            if self.is_hole(w, q, n) {
                return step;
            }
            if step < self.slope {
                best = best.min(self.slope(w, q, n, opposite(f), step + 1));
            }
        }
        best
    }
    /// Sides it flows to: the ones closest to a hole.
    fn sides(&self, w: &View, p: BlockPos, st: State) -> Vec<(usize, Flow)> {
        let mut out = vec![];
        let mut lowest = 1000;
        for f in SIDES {
            let q = offset(p, f);
            let n = w.get(q);
            if !self.may_enter(st, f, n) {
                continue;
            }
            let flow = self.settle(w, q, n);
            if !self.holds(n, flow) {
                continue;
            }
            let distance = if self.is_hole(w, q, n) { 0 } else { self.slope(w, q, n, opposite(f), 1) };
            if distance < lowest {
                out.clear();
            }
            if distance <= lowest {
                if self.replaces(w, q, n, false) {
                    out.push((f, flow));
                }
                lowest = distance;
            }
        }
        out
    }
    /// Does this fluid take the place of the one in `to`?
    fn replaces(&self, w: &View, p: BlockPos, to: State, down: bool) -> bool {
        match info(to).fluid_kind() {
            0 => true,
            1 => down && self.kind != 1,
            _ => self.kind == 1 && (info(to).fluid_amount() >= 4 || info(w.get(offset(p, UP))).fluid_kind() == 2),
        }
    }
    fn spread(&self, s: &mut Server, dim: Dim, p: BlockPos, st: State) {
        let w = &s.world(dim).view();
        let below = offset(p, DOWN);
        let b = w.get(below);
        if self.may_enter(st, DOWN, b) {
            let flow = self.settle(w, below, b);
            if self.replaces(w, below, b, true) && self.holds(b, flow) {
                let sources = SIDES.iter().filter(|&&f| self.read(w.get(offset(p, f))) == Flow::Source).count();
                self.enter(s, dim, below, b, DOWN, flow);
                if sources >= 3 {
                    self.spread_sides(s, dim, p, st);
                }
                return;
            }
        }
        if self.read(st) == Flow::Source || !self.is_hole(&s.world(dim).view(), p, st) {
            self.spread_sides(s, dim, p, st);
        }
    }
    fn spread_sides(&self, s: &mut Server, dim: Dim, p: BlockPos, st: State) {
        if let Flow::Amount(a) = self.read(st)
            && a <= self.drop
        {
            return;
        }
        for (f, flow) in self.sides(&s.world(dim).view(), p, st) {
            let q = offset(p, f);
            let n = s.block(dim, q);
            self.enter(s, dim, q, n, f, flow);
        }
    }
    fn enter(&self, s: &mut Server, dim: Dim, p: BlockPos, to: State, f: usize, flow: Flow) {
        if self.kind == 2 && f == DOWN && info(to).fluid_kind() == 1 {
            if family(to) == Family::Liquid {
                s.set_block(dim, p, state::STONE);
            }
            return s.level_event(dim, p, 1501, 0, None);
        }
        if is_container(to) {
            s.set_block(dim, p, set_bool(to, "waterlogged", true));
            return;
        }
        if !is_air(to) && family(to) != Family::Liquid {
            if self.kind == 2 {
                s.level_event(dim, p, 1501, 0, None);
            }
            s.destroy_block(dim, p, true);
        }
        s.set_block(dim, p, self.state(flow));
    }
    fn tick(&self, s: &mut Server, dim: Dim, p: BlockPos) {
        let mut st = s.block(dim, p);
        let old = self.read(st);
        if old == Flow::Empty {
            return;
        }
        if old != Flow::Source {
            let new = self.settle(&s.world(dim).view(), p, st);
            if new != old {
                if family(st) != Family::Liquid {
                    return;
                }
                // lava rises slowly
                let rises = matches!((old, new), (Flow::Amount(a), Flow::Amount(b)) if b > a);
                let slow = self.kind == 2 && rises && roll(4) != 0;
                let at = s.game_time + self.delay * if slow { 4 } else { 1 };
                if new != Flow::Empty {
                    s.world_mut(dim).fluid_ticks.add(at, p, self.kind);
                }
                s.set_block(dim, p, self.state(new));
                st = s.block(dim, p);
                if self.read(st) != new || new == Flow::Empty {
                    return;
                }
            }
        }
        self.spread(s, dim, p, st);
    }
}

pub fn tick(s: &mut Server) {
    for dim in Dim::ALL {
        let now = s.game_time;
        for (p, kind) in s.world_mut(dim).fluid_ticks.take(now) {
            s.contained(crate::contain::Culprit::Block(dim, p), |s| {
                // at the edge of the loaded world fluids wait instead of flowing into nothing
                if [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().all(|(x, z)| s.world(dim).loaded((p.0 + x, p.1, p.2 + z))) {
                    let renews = if kind == 1 { s.rules.water_source_conversion } else { s.rules.lava_source_conversion };
                    Fluid { renews, ..fluid(kind, dim) }.tick(s, dim, p);
                }
            });
        }
    }
}

/// Turns the water column above `p` into bubbles or back.
pub fn update_bubbles(s: &mut Server, dim: Dim, p: BlockPos) {
    let is_column = |st: State| st == state::WATER || family(st) == Family::BubbleColumn;
    let mut q = if is_column(s.block(dim, p)) { p } else { offset(p, UP) };
    let to = match bubble_source(s.block(dim, offset(q, DOWN))) {
        Some(drag) => set_bool(state::BUBBLE_COLUMN, "drag", drag),
        None => state::WATER,
    };
    while is_column(s.block(dim, q)) && s.block(dim, q) != to {
        s.set_block(dim, q, to);
        q = offset(q, UP);
    }
}

/// Depth of a flowing or still fluid as a number for tests and commands: 8 is full.
pub fn amount(s: State) -> i32 {
    if family(s) == Family::Liquid { 8 - prop_int(s, "level") % 8 } else { info(s).fluid_amount() as i32 }
}
