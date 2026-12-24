//! Who powers what. A direction always points from the block that asks to the block that answers.
use crate::blocks::{FACE_NAMES, offset};
use crate::world::World;
use gourd_data::{State, block, blocks, flag, info, prop, prop_int, prop_on};
use gourd_protocol::ItemStack;
use gourd_world::{BlockEntity, BlockPos};
use std::sync::LazyLock;

pub const DOWN: usize = 0;
pub const UP: usize = 1;
/// No facing.
pub const NOWHERE: usize = 6;

/// Which redstone behaviour a block has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    None,
    Wire,
    Torch,
    WallTorch,
    Repeater,
    Comparator,
    Observer,
    Lever,
    Button,
    Plate,
    /// Gives power on all sides without anything special: redstone block, daylight detector, jukebox.
    Source,
    Daylight,
    Target,
    DetectorRail,
    PoweredRail,
    Hook,
    Tripwire,
    TrappedChest,
    Lectern,
    LightningRod,
    Sculk,
    Lamp,
    Door,
    Trapdoor,
    Gate,
    Note,
    Tnt,
    Dispenser,
    Crafter,
    Hopper,
    Bulb,
    Bell,
    Skull,
    Piston,
    PistonHead,
    MovingPiston,
    Command,
}

/// Redstone facts of a state, looked up far too often to go through property names.
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    pub kind: Kind,
    /// Power it gives (a powered comparator's strength is in its block entity).
    pub power: u8,
    /// Face number of `facing`; for levers and buttons the side away from the block they hang on.
    pub facing: u8,
}

fn kind(class: &str) -> Kind {
    match class.strip_prefix("Weathering").unwrap_or(class) {
        "RedstoneWireBlock" => Kind::Wire,
        "RedstoneTorchBlock" => Kind::Torch,
        "RedstoneWallTorchBlock" => Kind::WallTorch,
        "RepeaterBlock" => Kind::Repeater,
        "ComparatorBlock" => Kind::Comparator,
        "ObserverBlock" => Kind::Observer,
        "CommandBlock" => Kind::Command,
        "LeverBlock" => Kind::Lever,
        "ButtonBlock" => Kind::Button,
        "PressurePlateBlock" | "WeightedPressurePlateBlock" => Kind::Plate,
        "PoweredBlock" | "JukeboxBlock" => Kind::Source,
        "DaylightDetectorBlock" => Kind::Daylight,
        "TargetBlock" => Kind::Target,
        "DetectorRailBlock" => Kind::DetectorRail,
        "PoweredRailBlock" => Kind::PoweredRail,
        "TripWireHookBlock" => Kind::Hook,
        "TripWireBlock" => Kind::Tripwire,
        "TrappedChestBlock" => Kind::TrappedChest,
        "LecternBlock" => Kind::Lectern,
        "LightningRodBlock" => Kind::LightningRod,
        "SculkSensorBlock" | "CalibratedSculkSensorBlock" | "SculkShriekerBlock" | "SculkCatalystBlock" => Kind::Sculk,
        "RedstoneLampBlock" => Kind::Lamp,
        "DoorBlock" | "CopperDoorBlock" => Kind::Door,
        "TrapDoorBlock" | "CopperTrapDoorBlock" => Kind::Trapdoor,
        "FenceGateBlock" => Kind::Gate,
        "NoteBlock" => Kind::Note,
        "TntBlock" => Kind::Tnt,
        "DispenserBlock" | "DropperBlock" => Kind::Dispenser,
        "CrafterBlock" => Kind::Crafter,
        "HopperBlock" => Kind::Hopper,
        "CopperBulbBlock" => Kind::Bulb,
        "BellBlock" => Kind::Bell,
        c if c.ends_with("SkullBlock") || c.starts_with("Player") && c.ends_with("HeadBlock") => Kind::Skull,
        "PistonBaseBlock" => Kind::Piston,
        "PistonHeadBlock" => Kind::PistonHead,
        "MovingPistonBlock" => Kind::MovingPiston,
        _ => Kind::None,
    }
}

pub fn face_of(name: &str) -> usize {
    FACE_NAMES.iter().position(|n| *n == name).unwrap_or(NOWHERE)
}
pub fn opposite(face: usize) -> usize {
    face ^ 1
}
/// The next horizontal face clockwise, seen from above.
pub fn clockwise(face: usize) -> usize {
    [0, 1, 5, 4, 2, 3][face]
}

static FACTS: LazyLock<Vec<Facts>> = LazyLock::new(|| {
    let mut out = Vec::with_capacity(gourd_data::state_count());
    for b in blocks() {
        let kind = kind(b.class);
        for s in b.first..b.first + b.states {
            let on = |name| if prop_on(s, name) { 15 } else { 0 };
            let power = match kind {
                Kind::Wire | Kind::Daylight | Kind::Target | Kind::Sculk => prop_int(s, "power") as u8,
                Kind::Torch | Kind::WallTorch => on("lit"),
                Kind::Plate => on("powered").max(prop_int(s, "power") as u8),
                Kind::Source if b.id == block::JUKEBOX => on("has_record"),
                Kind::Source => 15,
                Kind::Repeater
                | Kind::Comparator
                | Kind::Observer
                | Kind::Lever
                | Kind::Button
                | Kind::DetectorRail
                | Kind::Hook
                | Kind::Lectern
                | Kind::LightningRod => on("powered"),
                _ => 0,
            };
            let facing = match prop(s, "face") {
                Some("floor") => UP,
                Some("ceiling") => DOWN,
                _ => prop(s, "facing").map_or(NOWHERE, face_of),
            };
            out.push(Facts { kind, power, facing: facing as u8 });
        }
    }
    out
});
#[inline]
pub fn facts(s: State) -> Facts {
    let f = &FACTS;
    *f.get(s as usize).unwrap_or(&f[0])
}
pub fn conductor(s: State) -> bool {
    info(s).is(flag::REDSTONE_CONDUCTOR)
}

pub fn block_entity(w: &World, p: BlockPos) -> Option<&BlockEntity> {
    w.chunk_at(p)?.block_entities.get(&p)
}
/// The strength a comparator currently puts out, on or off.
pub fn comparator_output(w: &World, p: BlockPos) -> u8 {
    block_entity(w, p).and_then(|b| b.nbt.i64("OutputSignal")).unwrap_or(0).clamp(0, 15) as u8
}

/// Weak power a block itself gives.
fn emitted(w: &World, p: BlockPos, s: State, dir: usize, wires: bool) -> u8 {
    let f = facts(s);
    match f.kind {
        Kind::None => 0,
        Kind::Wire if !wires || dir == DOWN || f.power == 0 => 0,
        Kind::Wire if dir == UP || prop(s, FACE_NAMES[opposite(dir)]) != Some("none") => f.power,
        Kind::Wire => 0,
        Kind::Torch if dir == UP => 0,
        Kind::WallTorch if dir == f.facing as usize => 0,
        Kind::Repeater | Kind::Observer | Kind::Comparator if dir != f.facing as usize => 0,
        Kind::Comparator if f.power > 0 => comparator_output(w, p),
        Kind::Source if f.power > 0 && info(s).block == block::JUKEBOX && !block_entity(w, p).is_some_and(crate::devices::jukebox::playing) => 0,
        Kind::TrappedChest => w.redstone.viewers.get(&p).map_or(0, |n| (*n).min(15) as u8),
        _ => f.power,
    }
}
/// Strong power: the kind that goes through solid blocks.
pub fn direct(w: &World, p: BlockPos, dir: usize, wires: bool) -> u8 {
    let s = w.get(p);
    let f = facts(s);
    let through = match f.kind {
        Kind::Wire | Kind::Repeater | Kind::Comparator | Kind::Observer => true,
        Kind::Torch | Kind::WallTorch => dir == DOWN,
        Kind::Lever | Kind::Button | Kind::Hook | Kind::LightningRod => dir == f.facing as usize,
        Kind::Plate | Kind::DetectorRail | Kind::TrappedChest | Kind::Lectern | Kind::Sculk => dir == UP,
        _ => false,
    };
    if through { emitted(w, p, s, dir, wires) } else { 0 }
}
fn signal_with(w: &World, p: BlockPos, dir: usize, wires: bool) -> u8 {
    let s = w.get(p);
    let own = emitted(w, p, s, dir, wires);
    if own < 15 && conductor(s) { (0..6).map(|d| direct(w, offset(p, d), d, wires)).fold(own, u8::max) } else { own }
}
/// Power the block at `p` gives to a neighbour that sees it in direction `dir`, including power passed through a solid block.
pub fn signal(w: &World, p: BlockPos, dir: usize) -> u8 {
    signal_with(w, p, dir, true)
}
/// Strongest power arriving at a position.
pub fn best(w: &World, p: BlockPos) -> u8 {
    (0..6).map(|d| signal(w, offset(p, d), d)).max().unwrap_or(0)
}
/// The same, ignoring wires: what feeds a wire from outside its network.
pub fn best_without_wires(w: &World, p: BlockPos) -> u8 {
    (0..6).map(|d| signal_with(w, offset(p, d), d, false)).max().unwrap_or(0)
}
pub fn powered(w: &World, p: BlockPos) -> bool {
    (0..6).any(|d| signal(w, offset(p, d), d) > 0)
}

/// Positions of a chest and its other half.
fn chest_halves(w: &World, p: BlockPos, s: State) -> Vec<BlockPos> {
    let facing = facts(s).facing as usize;
    let side = match prop(s, "type") {
        Some("left") => clockwise(facing),
        Some("right") => opposite(clockwise(facing)),
        _ => return vec![p],
    };
    let q = offset(p, side);
    if info(w.get(q)).block == info(s).block { vec![p, q] } else { vec![p] }
}
/// 0-15 for how full some slots are; anything at all counts as at least 1.
pub fn fullness<'a>(slots: impl Iterator<Item = &'a ItemStack>) -> u8 {
    let (mut n, mut sum) = (0, 0.0);
    for i in slots {
        n += 1;
        if !i.is_empty() {
            sum += i.count as f32 / i.max_stack().min(64) as f32;
        }
    }
    if sum == 0.0 { 0 } else { (sum / n as f32 * 14.0) as u8 + 1 }
}
/// Comparator reading of a block with the `ANALOG_OUTPUT` flag. `side` is the face of the block that is read.
pub fn analog(w: &World, p: BlockPos, s: State, side: usize) -> u8 {
    let b = gourd_data::block_of(s);
    let be = block_entity(w, p);
    let filled = |i: usize| be.is_some_and(|b| b.items.get(i).is_some_and(|i| !i.is_empty())) as u8;
    let n = match b.class.strip_prefix("Weathering").unwrap_or(b.class) {
        "CakeBlock" => (7 - prop_int(s, "bites")) * 2,
        "CandleCakeBlock" => 14,
        "ComposterBlock" | "LayeredCauldronBlock" => prop_int(s, "level"),
        "LavaCauldronBlock" => 3,
        "BeehiveBlock" => prop_int(s, "honey_level"),
        "RespawnAnchorBlock" => prop_int(s, "charges") * 15 / 4,
        "EndPortalFrameBlock" => prop_on(s, "eye") as i32 * 15,
        "CopperBulbBlock" => prop_on(s, "lit") as i32 * 15,
        "CopperGolemStatueBlock" => {
            b.props.iter().find(|p| p.name == "copper_golem_pose").and_then(|p| p.values.iter().position(|v| prop(s, p.name) == Some(v))).unwrap_or(0)
                as i32
                + 1
        }
        "CommandBlock" => be.and_then(|b| b.nbt.i64("SuccessCount")).unwrap_or(0).clamp(0, 15) as i32,
        "ChiseledBookShelfBlock" => be.and_then(|b| b.nbt.i64("last_interacted_slot")).unwrap_or(-1).clamp(-1, 5) as i32 + 1,
        "LecternBlock" if prop_on(s, "has_book") => be.map_or(0, crate::containers::lectern_output),
        "LecternBlock" => 0,
        "ShelfBlock" if side == opposite(facts(s).facing as usize) => (filled(0) | filled(1) << 1 | filled(2) << 2) as i32,
        "CreakingHeartBlock" => w.devices.heart_output(p) as i32,
        "DetectorRailBlock" if prop_on(s, "powered") => {
            let (min, max) = ([p.0 as f64 + 0.2, p.1 as f64, p.2 as f64 + 0.2], [p.0 as f64 + 0.8, p.1 as f64 + 0.8, p.2 as f64 + 0.8]);
            let on = |b: &&crate::entity::Body| {
                let b = crate::physics::body_box(b);
                (0..3).all(|i| b.min[i] < max[i] && b.max[i] > min[i])
            };
            let carts = w.entities.values().filter(|e| !e.removed && !e.body.cargo.is_empty()).map(|e| &e.body);
            carts.filter(|b| b.ty().supers.contains(&"AbstractMinecart")).find(on).map_or(0, |b| fullness(b.cargo.iter()) as i32)
        }
        "ShelfBlock" | "DetectorRailBlock" => 0,
        "SculkSensorBlock" | "CalibratedSculkSensorBlock" => crate::devices::sculk::output(be.map(|b| &b.nbt), s) as i32,
        "CrafterBlock" => {
            let off = match be.and_then(|b| b.nbt.get("disabled_slots")) {
                Some(gourd_protocol::Nbt::IntArray(a)) => a.len() as i32,
                _ => 0,
            };
            (0..9).map(|i| filled(i) as i32).sum::<i32>() + off
        }
        "JukeboxBlock" => be.map_or(0, crate::devices::jukebox::output),
        "ChestBlock" | "TrappedChestBlock" | "CopperChestBlock" => {
            let halves = chest_halves(w, p, s);
            // a half that was never opened may have no slots yet; count it as empty
            static EMPTY: ItemStack = ItemStack::EMPTY;
            let slots = |p: &BlockPos| {
                (0..27).map({
                    let be = block_entity(w, *p);
                    move |i| be.and_then(|b| b.items.get(i)).unwrap_or(&EMPTY)
                })
            };
            fullness(halves.iter().flat_map(slots)) as i32
        }
        _ => be.map_or(0, |b| fullness(b.items.iter()) as i32),
    };
    n.clamp(0, 15) as u8
}
