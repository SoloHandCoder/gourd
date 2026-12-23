//! Which state a block gets when a player places it.
use super::family::{Family, family, tagged};
use super::shape::*;
use super::{FACE_NAMES, offset, roll};
use crate::entity::EntityId;
use crate::server::Server;
use crate::world::World;
use gourd_data::{Block, State, block, flag, info, prop, prop_int, prop_on, state, with};
use gourd_world::BlockPos;

/// A player's attempt to place a block.
pub struct Placing<'a> {
    w: &'a World,
    pub pos: BlockPos,
    /// Clicked face.
    face: usize,
    cursor: [f32; 3],
    /// `pos` is the clicked block itself, which gets replaced.
    replacing: bool,
    sneaking: bool,
    yaw: f32,
    /// Where the player looks, most directly.
    nearest: usize,
    /// All faces in that order, but starting with the block clicked on.
    looking: [usize; 6],
}

/// Blocks that merge with one more of the same item: the counting property and its maximum.
fn stacking(s: State) -> Option<(&'static str, i32)> {
    ["candles", "pickles", "eggs", "flower_amount", "segment_amount"].into_iter().find(|n| prop(s, n).is_some()).map(|n| (n, 4))
}

/// Can `block` go where `old` is? `clicked` holds the face and height of a click on `old` itself.
fn replaces(w: &World, p: BlockPos, old: State, block: &Block, sneaking: bool, clicked: Option<(usize, f32)>) -> bool {
    let same = info(old).block == block.id || gourd_data::block_of(old).item == block.item && block.item != 0;
    if same {
        if let Some((name, max)) = stacking(old) {
            return !sneaking && prop_int(old, name) < max;
        }
        return match family(old) {
            Family::Slab if prop(old, "type") != Some("double") => clicked.is_none_or(|(f, y)| {
                let half = if prop(old, "type") == Some("bottom") { (UP, y > 0.5) } else { (DOWN, y <= 0.5) };
                f == half.0 || f >= 2 && half.1
            }),
            Family::Snow => prop_int(old, "layers") < 8 && clicked.is_none_or(|(f, _)| f == UP),
            Family::Vine => [UP, NORTH, EAST, SOUTH, WEST].iter().any(|f| !prop_on(old, FACE_NAMES[*f]) && vine_supported(w, p, old, *f)),
            Family::Multiface => (0..6).any(|f| !prop_on(old, FACE_NAMES[f])),
            Family::Scaffolding => true,
            _ => is_air(old),
        };
    }
    match family(old) {
        Family::Snow => prop_int(old, "layers") == 1,
        _ => info(old).is(flag::AIR | flag::REPLACEABLE),
    }
}

/// Variant of a floor block for walls: `torch` -> `wall_torch`, `oak_hanging_sign` -> `oak_wall_hanging_sign`.
fn on_wall(b: &Block) -> Option<&'static Block> {
    let name = if let Some(wood) = b.name.strip_suffix("_hanging_sign") {
        format!("{wood}_wall_hanging_sign")
    } else {
        match b.name.rsplit_once('_') {
            Some((a, z)) => format!("{a}_wall_{z}"),
            None => format!("wall_{}", b.name),
        }
    };
    gourd_data::block_by_name(&name).filter(|w| w.item == b.item || w.item == 0)
}

fn axis(face: usize) -> &'static str {
    ["y", "z", "x"][face / 2]
}

impl<'a> Placing<'a> {
    /// Finds the position, or `None` if nothing can be placed there.
    pub fn new(s: &'a Server, id: EntityId, block: &Block, clicked: BlockPos, face: usize, cursor: [f32; 3]) -> Option<Self> {
        let p = s.players.get(&id)?;
        let w = s.world(p.body.dim);
        let look = p.body.look();
        let mut axes =
            [(look[1], DOWN, UP), (look[2], NORTH, SOUTH), (look[0], WEST, EAST)].map(|(v, neg, pos)| (v.abs(), if v > 0.0 { pos } else { neg }));
        axes.sort_by(|a, b| b.0.total_cmp(&a.0));
        let [a, b, c] = axes.map(|a| a.1);
        let mut looking = [a, b, c, opposite(c), opposite(b), opposite(a)];
        let mut at = Self { w, pos: clicked, face, cursor, replacing: true, sneaking: p.sneaking, yaw: p.body.yaw, nearest: a, looking };
        let old = w.get(clicked);
        if block.id == block::SCAFFOLDING && is(old, block::SCAFFOLDING) {
            at.pos = at.extend_scaffolding()?;
        } else if !replaces(w, clicked, old, block, p.sneaking, Some((face, cursor[1]))) {
            // the clicked block is a better support than whatever the player looks at
            let first = looking.iter().position(|f| *f == opposite(face)).unwrap_or(0);
            looking[..=first].rotate_right(1);
            at = Self { pos: offset(clicked, face), replacing: false, looking, ..at };
            if !replaces(w, at.pos, w.get(at.pos), block, p.sneaking, None) {
                return None;
            }
        }
        (w.in_height(at.pos.1) && w.loaded(at.pos)).then_some(at)
    }
    /// Scaffolding on scaffolding goes to the end of the tower or bridge.
    fn extend_scaffolding(&self) -> Option<BlockPos> {
        let dir = match (self.sneaking, self.face) {
            (true, f) => f,
            (_, UP) => self.heading(),
            _ => UP,
        };
        let mut p = self.pos;
        for steps in 0.. {
            p = offset(p, dir);
            let s = self.w.get(p);
            if !is(s, block::SCAFFOLDING) {
                return info(s).is(flag::AIR | flag::REPLACEABLE).then_some(p);
            }
            if !self.w.in_height(p.1) || dir != UP && steps >= 6 {
                return None;
            }
        }
        None
    }
    /// Horizontal direction the player faces.
    fn heading(&self) -> usize {
        [SOUTH, WEST, NORTH, EAST][(self.yaw as f64 / 90.0 + 0.5).floor() as i64 as usize & 3]
    }
    fn sixteenth(&self, turn: f32) -> i32 {
        ((((self.yaw + turn) as f64) * 16.0 / 360.0 + 0.5).floor() as i64 & 15) as i32
    }
    fn walls(&self) -> impl Iterator<Item = usize> + '_ {
        self.looking.into_iter().filter(|f| *f >= 2)
    }
    fn survives(&self, s: State) -> Option<State> {
        can_survive(self.w, self.pos, s).then_some(s)
    }
    fn beside(&self, f: usize) -> State {
        self.w.get(offset(self.pos, f))
    }
    /// For blocks on walls: `facing` away from the first wall that holds.
    fn against_wall(&self, b: State) -> Option<State> {
        self.walls().find_map(|f| self.survives(set_facing(b, opposite(f))))
    }

    /// The state for `block`. `powered` tells whether redstone power arrives at the position.
    pub fn state(&self, block: &Block, powered: bool) -> Option<State> {
        let old = self.w.get(self.pos);
        let wet = water_source(old);
        let s = self.oriented(block, old, wet, powered)?;
        // slabs that became whole and blocks that only live in water decide for themselves
        let s = if info(s).block != info(old).block && prop(s, "type") != Some("double") { set_bool(s, "waterlogged", wet) } else { s };
        // farmland and paths turn to dirt when covered at once, everything else needs its support
        match family(s) {
            Family::Farmland | Family::Path if !can_survive(self.w, self.pos, s) => Some(state::DIRT),
            Family::Leaves => Some(update_leaves(self.w, self.pos, set_bool(s, "persistent", true))),
            _ => self.survives(s),
        }
    }

    fn oriented(&self, b: &Block, old: State, wet: bool, powered: bool) -> Option<State> {
        use Family::*;
        let (w, p, s) = (self.w, self.pos, b.default);
        let ahead = self.heading();
        let back = opposite(ahead);
        let same = info(old).block == b.id;
        if same && let Some((name, max)) = stacking(old) {
            return Some(set_int(old, name, (prop_int(old, name) + 1).min(max)));
        }
        let upper_half = self.face == DOWN || self.face != UP && self.cursor[1] > 0.5;
        let above = offset(p, UP);
        let above_free = || w.in_height(above.1) && info(w.get(above)).is(flag::AIR | flag::REPLACEABLE);
        Some(match family(s) {
            Slab if same => set_bool(with(old, "type", "double"), "waterlogged", false),
            Slab => with(s, "type", if upper_half { "top" } else { "bottom" }),
            Stairs => {
                let s = with(set_facing(s, ahead), "half", if upper_half { "top" } else { "bottom" });
                with(s, "shape", stairs_shape(w, p, s))
            }
            Trapdoor => {
                let (f, top) = match self.face {
                    f if !self.replacing && f >= 2 => (f, self.cursor[1] > 0.5),
                    f => (back, f != UP),
                };
                let s = with(set_facing(s, f), "half", if top { "top" } else { "bottom" });
                set_bool(set_bool(s, "open", powered), "powered", powered)
            }
            Door if above_free() => {
                let s = with(set_facing(s, ahead), "hinge", if self.hinge_right(ahead) { "right" } else { "left" });
                set_bool(set_bool(s, "open", powered), "powered", powered)
            }
            Door => return None,
            Gate => {
                let sides = [clockwise(ahead), counter_clockwise(ahead)];
                let s = set_bool(set_facing(s, ahead), "in_wall", sides.iter().any(|f| tagged!(self.beside(*f), "walls")));
                set_bool(set_bool(s, "open", powered), "powered", powered)
            }
            Fence | Bars | Wall => connect_all(w, p, s),
            Chest => self.chest(s, back),
            Bed => {
                let head = offset(p, ahead);
                if !info(w.get(head)).is(flag::AIR | flag::REPLACEABLE) || !w.loaded(head) {
                    return None;
                }
                set_facing(s, ahead)
            }
            DoublePlant | SmallDripleaf | TallSeagrass => {
                if !above_free() {
                    return None;
                }
                set_facing(s, back)
            }
            BigDripleaf => {
                let below = self.beside(DOWN);
                let on_leaf = matches!(family(below), BigDripleaf | BigDripleafStem);
                set_facing(s, if on_leaf { facing(below) } else { back })
            }
            Propagule => set_int(s, "age", 4),
            BambooSapling | Bamboo => {
                let (below, up) = (self.beside(DOWN), self.beside(UP));
                if info(old).fluid != 0 {
                    return None;
                }
                match family(below) {
                    BambooSapling => state::BAMBOO,
                    Bamboo => set_int(state::BAMBOO, "age", (prop_int(below, "age") > 0) as i32),
                    _ if family(up) == Bamboo => set_int(state::BAMBOO, "age", prop_int(up, "age")),
                    _ => state::BAMBOO_SAPLING,
                }
            }
            Seagrass if !wet => return None,
            Vines | VinesBody => {
                let (head, _) = column_blocks(s);
                if head == block::KELP && !wet {
                    return None;
                }
                let grows_on = self.beside(growth(s));
                let (h, body) = column_blocks(s);
                if is(grows_on, h) || is(grows_on, body) {
                    gourd_data::block(body).default
                } else {
                    set_int(gourd_data::block(head).default, "age", roll(25))
                }
            }
            HangingMoss => set_bool(s, "tip", !same_block(self.beside(DOWN), s)),
            Vine | Multiface => {
                let base = if same { old } else { s };
                let holds = |f: usize| {
                    let clings = if family(s) == Vine { vine_supported(w, p, base, f) } else { clingable(self.beside(f), opposite(f)) };
                    !prop_on(base, FACE_NAMES[f]) && clings
                };
                set_bool(base, FACE_NAMES[self.looking.into_iter().find(|f| holds(*f))?], true)
            }
            MossyCarpet => moss_sides(w, p, s, true),
            Snow if same => set_int(old, "layers", (prop_int(old, "layers") + 1).min(8)),
            Snowy => set_bool(s, "snowy", tagged!(self.beside(UP), "snow")),
            HugeMushroom => (0..6).fold(s, |s, f| set_bool(s, FACE_NAMES[f], !same_block(self.beside(f), s))),
            ChorusPlant => super::grow::chorus_plant(w, p),
            Cocoa => return self.walls().find_map(|f| self.survives(set_facing(s, f))),
            ConcretePowder if touches_water(w, p) => hardened(s),
            Scaffolding => scaffolding_state(w, p, s),
            Speleothem => {
                let down = self.looking.iter().position(|f| *f == DOWN) > self.looking.iter().position(|f| *f == UP);
                let tips = if down { [DOWN, UP] } else { [UP, DOWN] };
                let tip = tips.into_iter().find(|t| speleothem_fits(w, p, s, *t))?;
                let s = with(s, "vertical_direction", FACE_NAMES[tip]);
                with(s, "thickness", speleothem_thickness(w, p, s, tip, !self.sneaking))
            }
            Fire | SoulFire => super::fire::state_at(w, p),
            Rail => with(s, "shape", if ahead >= 4 { "east_west" } else { "north_south" }),
            Diode => set_facing(s, back),
            Switch => {
                return self.looking.into_iter().find_map(|f| {
                    let (part, dir) = match f {
                        DOWN => ("floor", ahead),
                        UP => ("ceiling", ahead),
                        f => ("wall", opposite(f)),
                    };
                    self.survives(set_facing(with(s, "face", part), dir))
                });
            }
            Bell => return self.bell(s, ahead),
            Lantern => {
                let hang = self.looking.into_iter().filter(|f| *f < 2).map(|f| set_bool(s, "hanging", f == UP));
                return hang.into_iter().find_map(|s| self.survives(s));
            }
            Torch | Standing | HangingSign | Coral | Floor if on_wall(b).is_some() => return self.floor_or_wall(b, wet),
            Attached if matches!(b.class, "AmethystClusterBlock" | "IceCrystalBlock") => set_facing(s, self.face),
            Attached if b.class == "LadderBlock" => {
                // a ladder on the front of a ladder would face into it
                let clicked = self.beside(opposite(self.face));
                if !self.replacing && is(clicked, info(s).block) && facing(clicked) == self.face {
                    return None;
                }
                return self.against_wall(s);
            }
            Attached | CoralWall | WallSign => return self.against_wall(s),
            _ => self.plain(b, s, powered),
        })
    }

    /// Blocks without a family of their own: orientation follows from class and properties.
    fn plain(&self, b: &Block, s: State, powered: bool) -> State {
        let (ahead, back) = (self.heading(), opposite(self.heading()));
        let looking = self.nearest;
        let s = set_bool(s, "powered", powered);
        let s = match b.class {
            // these start switched off and notice power on their own
            "ObserverBlock" => set_bool(set_facing(s, looking), "powered", false),
            "CommandBlock" => set_facing(s, opposite(looking)),
            "NoteBlock" | "WeatheringLightningRodBlock" | "LightningRodBlock" | "LecternBlock" => set_bool(s, "powered", false),
            "RedstoneLampBlock" => set_bool(s, "lit", powered),
            "CopperBulbBlock" | "WeatheringCopperBulbBlock" => set_bool(set_bool(s, "powered", powered), "lit", powered),
            _ => s,
        };
        match b.class {
            "ObserverBlock" | "CommandBlock" => s,
            "NoteBlock" => s,
            "SkullBlock" | "WitherSkullBlock" | "PlayerHeadBlock" => self.floor_or_wall(b, false).unwrap_or(s),
            "HopperBlock" => set_facing(set_bool(s, "enabled", !powered), if self.face < 2 { DOWN } else { opposite(self.face) }),
            "AnvilBlock" => set_facing(s, clockwise(ahead)),
            "DecoratedPotBlock" | "CalibratedSculkSensorBlock" => set_facing(s, ahead),
            "EndRodBlock" | "LightningRodBlock" | "WeatheringLightningRodBlock" => {
                let opposing = b.class == "EndRodBlock" && {
                    let on = self.beside(opposite(self.face));
                    is(on, b.id) && facing(on) == self.face
                };
                set_facing(s, if opposing { opposite(self.face) } else { self.face })
            }
            "ShulkerBoxBlock" => set_facing(s, self.face),
            "GrindstoneBlock" => {
                let (part, dir) = match self.looking[0] {
                    DOWN => ("floor", ahead),
                    UP => ("ceiling", ahead),
                    f => ("wall", opposite(f)),
                };
                set_facing(with(s, "face", part), dir)
            }
            "CampfireBlock" => {
                let s = set_facing(s, ahead);
                let s = set_bool(s, "signal_fire", is(self.beside(DOWN), block::HAY_BLOCK));
                if water_source(self.w.get(self.pos)) { set_bool(s, "lit", false) } else { s }
            }
            "JigsawBlock" => {
                let top = if self.face < 2 { back } else { UP };
                with(s, "orientation", &format!("{}_{}", FACE_NAMES[self.face], FACE_NAMES[top]))
            }
            "CrafterBlock" => {
                let front = opposite(looking);
                let top = match front {
                    DOWN => back,
                    UP => ahead,
                    _ => UP,
                };
                set_bool(with(s, "orientation", &format!("{}_{}", FACE_NAMES[front], FACE_NAMES[top])), "triggered", powered)
            }
            _ if prop(s, "axis").is_some() => with(s, "axis", axis(self.face)),
            _ if prop(s, "rotation").is_some() => set_int(s, "rotation", self.sixteenth(180.0)),
            // blocks that can point up and down face the player, others only turn sideways
            _ if prop(s, "facing").is_some() => {
                let vertical = b.props.iter().any(|p| p.name == "facing" && p.values.contains(&"up"));
                set_facing(s, if vertical { opposite(looking) } else { back })
            }
            _ => s,
        }
    }

    fn floor_or_wall(&self, b: &Block, wet: bool) -> Option<State> {
        let wall = on_wall(b)?.default;
        let hangs = family(b.default) == Family::HangingSign;
        self.looking.into_iter().filter(|f| *f != if hangs { DOWN } else { UP }).find_map(|f| {
            let s = if f >= 2 {
                self.on_side(wall, f)?
            } else {
                match b.class {
                    "CeilingHangingSignBlock" => self.hanging_sign(b.default),
                    "SkullBlock" | "WitherSkullBlock" | "PlayerHeadBlock" => set_int(b.default, "rotation", self.sixteenth(0.0)),
                    _ => set_int(b.default, "rotation", self.sixteenth(180.0)),
                }
            };
            self.survives(set_bool(s, "waterlogged", wet))
        })
    }
    /// A wall variant on the wall in direction `f`.
    fn on_side(&self, wall: State, f: usize) -> Option<State> {
        if !tagged!(wall, "wall_hanging_signs") {
            return Some(set_facing(wall, opposite(f)));
        }
        // these stick out between two walls instead of facing one
        let holds = |side: usize| {
            let n = self.beside(side);
            if tagged!(n, "wall_hanging_signs") { same_axis(facing(n), f) } else { info(n).face_sturdy(opposite(side)) }
        };
        (!same_axis(f, self.face) && (holds(clockwise(f)) || holds(counter_clockwise(f)))).then(|| set_facing(wall, opposite(f)))
    }
    fn hanging_sign(&self, s: State) -> State {
        let above = self.beside(UP);
        let heading = self.heading();
        let mut middle = !info(above).face_sturdy(DOWN) || self.sneaking;
        if tagged!(above, "all_hanging_signs") && !self.sneaking {
            let aligned = match prop(above, "rotation") {
                Some(_) => prop_int(above, "rotation") % 4 == 0 && (prop_int(above, "rotation") % 8 == 0) == (heading < 4),
                None => same_axis(facing(above), heading),
            };
            middle &= !aligned;
        }
        let quarter = match opposite(heading) {
            SOUTH => 0,
            WEST => 4,
            NORTH => 8,
            _ => 12,
        };
        set_int(set_bool(s, "attached", middle), "rotation", if middle { self.sixteenth(180.0) } else { quarter })
    }
    fn bell(&self, s: State, ahead: usize) -> Option<State> {
        if self.face < 2 {
            let (ceiling, floor) = (with(s, "attachment", "ceiling"), with(s, "attachment", "floor"));
            return self.survives(set_facing(if self.face == DOWN { ceiling } else { floor }, ahead));
        }
        let holds = |f: usize| info(self.beside(f)).face_sturdy(opposite(f));
        let double = holds(self.face) && holds(opposite(self.face));
        let wall = with(set_facing(s, opposite(self.face)), "attachment", if double { "double_wall" } else { "single_wall" });
        self.survives(wall).or_else(|| {
            let floor = info(self.beside(DOWN)).face_sturdy(UP);
            self.survives(with(wall, "attachment", if floor { "floor" } else { "ceiling" }))
        })
    }
    fn chest(&self, s: State, back: usize) -> State {
        // a single chest beside this one that looks the same way
        let partner = |f: usize| {
            let n = self.beside(f);
            (chests_join(s, n) && prop(n, "type") == Some("single")).then(|| facing(n))
        };
        let mut front = back;
        let mut kind = "single";
        if self.sneaking && self.face >= 2 {
            if let Some(f) = partner(opposite(self.face)).filter(|f| !same_axis(*f, self.face)) {
                front = f;
                kind = if counter_clockwise(f) == opposite(self.face) { "right" } else { "left" };
            }
        } else if !self.sneaking {
            if partner(clockwise(back)) == Some(back) {
                kind = "left";
            } else if partner(counter_clockwise(back)) == Some(back) {
                kind = "right";
            }
        }
        let s = with(set_facing(s, front), "type", kind);
        if kind == "single" || !tagged!(s, "copper_chests") {
            return s;
        }
        // both halves of a copper chest get the look of the younger one
        let n = self.beside(chest_partner(s));
        let plain = |b: State| gourd_data::block_of(b).name.trim_start_matches("waxed_");
        let age = |b: State| ["exposed", "weathered", "oxidized"].iter().position(|a| plain(b).starts_with(a)).map_or(0, |i| i + 1);
        if age(n) < age(s) { with_properties_of(gourd_data::block_of(n).default, s) } else { s }
    }
    fn hinge_right(&self, ahead: usize) -> bool {
        let (left, right) = (counter_clockwise(ahead), clockwise(ahead));
        let cell = |f: usize, up: bool| {
            let p = offset(self.pos, f);
            self.w.get(if up { offset(p, UP) } else { p })
        };
        let solid = |f: usize| [false, true].iter().filter(|u| info(cell(f, **u)).is(flag::FULL_COLLISION)).count() as i32;
        let door = |f: usize| family(cell(f, false)) == Family::Door && prop(cell(f, false), "half") == Some("lower");
        let balance = solid(right) - solid(left);
        if door(left) && !door(right) || balance > 0 {
            return true;
        }
        if door(right) && !door(left) || balance < 0 {
            return false;
        }
        // the half of the block that was clicked, seen from the player
        let (x, z) = (self.cursor[0], self.cursor[2]);
        match ahead {
            NORTH => x > 0.5,
            SOUTH => x < 0.5,
            WEST => z < 0.5,
            _ => z > 0.5,
        }
    }
}
