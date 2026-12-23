//! Which blocks can stay where they are, and how they adapt to their neighbours.
use super::family::{Family, family, supports, tagged};
use super::{FACE_NAMES, offset};
use crate::world::World;
use gourd_data::{Aabb, State, flag, info, prop, prop_int, prop_on, state, with};
use gourd_world::BlockPos;

pub const DOWN: usize = 0;
pub const UP: usize = 1;
pub const NORTH: usize = 2;
pub const SOUTH: usize = 3;
pub const WEST: usize = 4;
pub const EAST: usize = 5;
pub const SIDES: [usize; 4] = [NORTH, EAST, SOUTH, WEST];

pub fn opposite(face: usize) -> usize {
    face ^ 1
}
/// The horizontal face to the right, seen from above.
pub fn clockwise(face: usize) -> usize {
    [0, 1, EAST, WEST, NORTH, SOUTH][face]
}
pub fn counter_clockwise(face: usize) -> usize {
    [0, 1, WEST, EAST, SOUTH, NORTH][face]
}
pub fn same_axis(a: usize, b: usize) -> bool {
    a / 2 == b / 2
}
/// Value of the `facing` property as a face, north when there is none.
pub fn facing(s: State) -> usize {
    prop(s, "facing").and_then(|f| FACE_NAMES.iter().position(|n| *n == f)).unwrap_or(NORTH)
}
pub fn set_facing(s: State, face: usize) -> State {
    with(s, "facing", FACE_NAMES[face])
}
pub fn set_bool(s: State, name: &str, on: bool) -> State {
    with(s, name, if on { "true" } else { "false" })
}
pub fn set_int(s: State, name: &str, v: i32) -> State {
    with(s, name, &v.to_string())
}
pub fn same_block(a: State, b: State) -> bool {
    info(a).block == info(b).block
}
pub fn is(s: State, block: u16) -> bool {
    info(s).block == block
}
pub fn is_air(s: State) -> bool {
    info(s).is(flag::AIR)
}
/// The same block kind with every property both have in common.
pub fn with_properties_of(to: State, from: State) -> State {
    gourd_data::block_of(from).props.iter().fold(to, |s, p| with(s, p.name, prop(from, p.name).unwrap_or("")))
}
/// The water left behind when the block goes, or air.
pub fn fluid_of(s: State) -> State {
    let i = info(s);
    if i.fluid_kind() == 1 && (i.fluid_source() || family(s) != Family::Liquid) { state::WATER } else { 0 }
}
pub fn water_source(s: State) -> bool {
    info(s).fluid_kind() == 1 && info(s).fluid_source()
}

/// Is the face of the block at `p` fully solid?
pub fn sturdy(w: &World, p: BlockPos, face: usize) -> bool {
    info(w.get(p)).face_sturdy(face)
}
/// Can something small like a torch sit on the middle of this face?
pub fn center_sturdy(w: &World, p: BlockPos, face: usize) -> bool {
    let s = w.get(p);
    info(s).sturdy >> (6 + face) & 1 != 0 && !(face == DOWN && tagged!(s, "unstable_bottom_center"))
}
fn rigid(w: &World, p: BlockPos) -> bool {
    info(w.get(p)).sturdy >> (12 + UP) & 1 != 0
}
/// Can a vine or lichen in the neighbouring block cling to this face? Unlike [`sturdy`] this includes leaves.
pub fn clingable(s: State, face: usize) -> bool {
    info(s).face_sturdy(face) || info(s).is(flag::FULL_COLLISION)
}
fn clings(w: &World, p: BlockPos, toward: usize) -> bool {
    clingable(w.get(offset(p, toward)), opposite(toward))
}
/// Light ignoring the time of day.
pub fn raw_light(w: &World, p: BlockPos) -> u8 {
    w.chunk_at(p).map_or(0, |c| {
        let (sky, block) = c.light(p.0, p.1, p.2);
        sky.max(block)
    })
}
/// Face to the block something with `face`+`facing` or `attachment` properties, a lantern, sign... hangs on.
pub fn support_face(s: State) -> usize {
    match prop(s, "face").or(prop(s, "attachment")) {
        Some("floor") => DOWN,
        Some("ceiling") => UP,
        // bells face the wall, buttons face away from it
        Some("single_wall" | "double_wall") => facing(s),
        _ => opposite(facing(s)),
    }
}
/// Growth direction of kelp and the hanging and climbing nether vines.
pub fn growth(s: State) -> usize {
    if gourd_data::block_of(s).name.starts_with(['w', 'c']) { DOWN } else { UP }
}
/// (head, body) blocks of a growing column.
pub fn column_blocks(s: State) -> (u16, u16) {
    use gourd_data::block::*;
    [(KELP, KELP_PLANT), (TWISTING_VINES, TWISTING_VINES_PLANT), (WEEPING_VINES, WEEPING_VINES_PLANT), (CAVE_VINES, CAVE_VINES_PLANT)]
        .into_iter()
        .find(|(h, b)| is(s, *h) || is(s, *b))
        .unwrap_or((KELP, KELP_PLANT))
}
/// Water within reach of farmland is checked elsewhere; this is whether a solid block above turns it to dirt.
fn farmland_ok(w: &World, p: BlockPos) -> bool {
    let above = w.get(offset(p, UP));
    !info(above).is(flag::SOLID) || tagged!(above, "maintains_farmland")
}
fn is_upper(s: State) -> bool {
    prop(s, "half") == Some("upper")
}

/// Can this state stay at `p` with the blocks around it?
pub fn can_survive(w: &World, p: BlockPos, s: State) -> bool {
    use Family::*;
    let below = || w.get(offset(p, DOWN));
    let solid = |s: State| info(s).is(flag::SOLID);
    let planted = || supports(s, below());
    let upper_ok = || same_block(below(), s) && !is_upper(below());
    match family(s) {
        Plant | Sapling | Stem | AttachedStem | NetherWart | SweetBerries | BambooSapling | Bamboo => planted(),
        Crop => raw_light(w, p) >= 8 && planted(),
        PitcherCrop | DoublePlant if is_upper(s) => upper_ok(),
        PitcherCrop => raw_light(w, p) >= 8 && planted(),
        DoublePlant => planted(),
        SmallDripleaf | TallSeagrass if is_upper(s) => upper_ok(),
        SmallDripleaf => tagged!(below(), "supports_small_dripleaf") || water_source(w.get(p)) && planted(),
        Seagrass | TallSeagrass => sturdy(w, offset(p, DOWN), UP) && !tagged!(below(), "cannot_support_seagrass"),
        SeaPickle => sturdy(w, offset(p, DOWN), UP) || top_face(below()),
        LilyPad => (water_source(below()) || tagged!(below(), "supports_lily_pad")) && info(w.get(p)).fluid == 0,
        Frogspawn => water_source(below()) && info(w.get(p)).fluid == 0,
        Propagule if prop_on(s, "hanging") => tagged!(w.get(offset(p, UP)), "supports_hanging_mangrove_propagule"),
        Propagule => planted(),
        // mushrooms need the dark, except on mycelium and the like
        Mushroom => tagged!(below(), "overrides_mushroom_light_requirement") || raw_light(w, p) < 13 && center_sturdy(w, offset(p, DOWN), UP),
        Torch | Candle => center_sturdy(w, offset(p, DOWN), UP),
        CactusFlower => tagged!(below(), "support_override_cactus_flower") || center_sturdy(w, offset(p, DOWN), UP),
        Plate => rigid(w, offset(p, DOWN)) || center_sturdy(w, offset(p, DOWN), UP),
        Floor | Coral => sturdy(w, offset(p, DOWN), UP),
        Diode | Rail => rigid(w, offset(p, DOWN)),
        Wire => sturdy(w, offset(p, DOWN), UP) || is(below(), gourd_data::block::HOPPER),
        Door if is_upper(s) => same_block(below(), s),
        Door => sturdy(w, offset(p, DOWN), UP),
        Attached | CoralWall => sturdy(w, offset(p, opposite(facing(s))), facing(s)),
        WallSign => solid(w.get(offset(p, opposite(facing(s))))),
        Standing => solid(below()),
        HangingSign => center_sturdy(w, offset(p, UP), DOWN),
        Lantern if prop_on(s, "hanging") => center_sturdy(w, offset(p, UP), DOWN),
        Lantern => center_sturdy(w, offset(p, DOWN), UP),
        Switch => sturdy(w, offset(p, support_face(s)), opposite(support_face(s))),
        Bell => match support_face(s) {
            UP => center_sturdy(w, offset(p, UP), DOWN),
            f => sturdy(w, offset(p, f), opposite(f)),
        },
        Carpet => !is_air(below()),
        MossyCarpet if prop_on(s, "bottom") => !is_air(below()),
        MossyCarpet => same_block(below(), s) && prop_on(below(), "bottom"),
        Snow => {
            let b = below();
            !tagged!(b, "cannot_support_snow_layer")
                && (tagged!(b, "support_override_snow_layer") || clingable(b, UP) || same_block(b, s) && prop_int(b, "layers") == 8)
        }
        Farmland => farmland_ok(w, p),
        Path => {
            let above = w.get(offset(p, UP));
            !solid(above) || family(above) == Gate
        }
        BigDripleaf => tagged!(below(), "supports_big_dripleaf") || matches!(family(below()), BigDripleaf | BigDripleafStem),
        BigDripleafStem => {
            (tagged!(below(), "supports_big_dripleaf") || same_block(below(), s))
                && matches!(family(w.get(offset(p, UP))), BigDripleaf | BigDripleafStem)
        }
        BubbleColumn => bubble_source(below()).is_some(),
        Cactus => {
            SIDES.iter().all(|&f| {
                let n = w.get(offset(p, f));
                !solid(n) && info(n).fluid_kind() != 2
            }) && (same_block(below(), s) || tagged!(below(), "supports_cactus"))
                && family(w.get(offset(p, UP))) != Liquid
        }
        SugarCane => {
            same_block(below(), s)
                || tagged!(below(), "supports_sugar_cane")
                    && SIDES.iter().any(|&f| {
                        let n = w.get(offset(offset(p, DOWN), f));
                        info(n).fluid_kind() == 1 || tagged!(n, "supports_sugar_cane_adjacently")
                    })
        }
        Cocoa => tagged!(w.get(offset(p, facing(s))), "supports_cocoa"),
        ChorusPlant => {
            let ends = !is_air(w.get(offset(p, UP))) && !is_air(below());
            let ground = |b: State| same_block(b, s) || tagged!(b, "supports_chorus_plant");
            for f in SIDES {
                let n = offset(p, f);
                if same_block(w.get(n), s) {
                    if ends {
                        return false;
                    }
                    if ground(w.get(offset(n, DOWN))) {
                        return true;
                    }
                }
            }
            ground(below())
        }
        ChorusFlower => {
            let plant = |b: State| family(b) == ChorusPlant;
            if plant(below()) || tagged!(below(), "supports_chorus_flower") {
                return true;
            }
            let around = SIDES.map(|f| w.get(offset(p, f)));
            is_air(below()) && around.iter().filter(|n| plant(**n)).count() == 1 && around.iter().all(|n| plant(*n) || is_air(*n))
        }
        Vines | VinesBody => {
            let g = growth(s);
            let on = w.get(offset(p, opposite(g)));
            let (head, body) = column_blocks(s);
            let allowed = head != gourd_data::block::KELP || !tagged!(on, "cannot_support_kelp");
            allowed && (is(on, head) || is(on, body) || info(on).face_sturdy(g))
        }
        HangingMoss => clings(w, p, UP) || same_block(w.get(offset(p, UP)), s),
        HangingRoots => sturdy(w, offset(p, UP), DOWN),
        SporeBlossom => center_sturdy(w, offset(p, UP), DOWN) && info(w.get(p)).fluid_kind() != 1,
        Vine => vine_faces(w, p, s) != 0,
        Multiface => {
            let on: Vec<usize> = (0..6).filter(|&f| prop_on(s, FACE_NAMES[f])).collect();
            !on.is_empty() && on.iter().all(|&f| clings(w, p, f))
        }
        Speleothem => speleothem_fits(w, p, s, if prop(s, "vertical_direction") == Some("up") { UP } else { DOWN }),
        Scaffolding => scaffolding_distance(w, p) < 7,
        Fire => sturdy(w, offset(p, DOWN), UP) || (0..6).any(|f| gourd_data::fire_odds(w.get(offset(p, f))).0 > 0),
        SoulFire => tagged!(below(), "soul_fire_base_blocks"),
        _ => true,
    }
}
fn top_face(s: State) -> bool {
    gourd_data::shape(info(s).collision).iter().any(|b| b.max[1] >= 1.0)
}
/// Direction of a bubble column above this block: `Some(true)` drags down.
pub fn bubble_source(below: State) -> Option<bool> {
    if family(below) == Family::BubbleColumn {
        Some(prop_on(below, "drag"))
    } else if tagged!(below, "enables_bubble_column_push_up") {
        Some(false)
    } else if tagged!(below, "enables_bubble_column_drag_down") {
        Some(true)
    } else {
        None
    }
}

/// Faces of a vine that still hold, as a bit set of the ones it has.
fn vine_faces(w: &World, p: BlockPos, s: State) -> u8 {
    let above = w.get(offset(p, UP));
    let mut n = 0;
    for f in [UP, NORTH, EAST, SOUTH, WEST] {
        let hangs = f != UP && same_block(above, s) && prop_on(above, FACE_NAMES[f]);
        if prop_on(s, FACE_NAMES[f]) && (hangs || clings(w, p, f)) {
            n |= 1 << f;
        }
    }
    n
}
pub fn vine_supported(w: &World, p: BlockPos, vine: State, f: usize) -> bool {
    let above = w.get(offset(p, UP));
    f != DOWN && (clings(w, p, f) || f != UP && same_block(above, vine) && prop_on(above, FACE_NAMES[f]))
}

fn points(s: State, tip: usize) -> bool {
    family(s) == Family::Speleothem && prop(s, "vertical_direction") == Some(FACE_NAMES[tip])
}
pub fn speleothem_fits(w: &World, p: BlockPos, s: State, tip: usize) -> bool {
    let on = w.get(offset(p, opposite(tip)));
    info(on).face_sturdy(tip) || points(on, tip) && same_block(on, s)
}
pub fn speleothem_thickness(w: &World, p: BlockPos, s: State, tip: usize, merge: bool) -> &'static str {
    let front = w.get(offset(p, tip));
    if points(front, opposite(tip)) && same_block(front, s) {
        return if merge || prop(front, "thickness") == Some("tip_merge") { "tip_merge" } else { "tip" };
    }
    match prop(front, "thickness") {
        Some(t) if points(front, tip) => match t {
            "tip" | "tip_merge" => "frustum",
            _ if points(w.get(offset(p, opposite(tip))), tip) => "middle",
            _ => "base",
        },
        _ => "tip",
    }
}

pub fn scaffolding_distance(w: &World, p: BlockPos) -> i32 {
    let below = w.get(offset(p, DOWN));
    let of = |s: State| if family(s) == Family::Scaffolding { prop_int(s, "distance") } else { 7 };
    if family(below) != Family::Scaffolding && info(below).face_sturdy(UP) {
        return 0;
    }
    SIDES.iter().map(|&f| of(w.get(offset(p, f))) + 1).fold(of(below), i32::min).min(7)
}
pub fn scaffolding_state(w: &World, p: BlockPos, s: State) -> State {
    let d = scaffolding_distance(w, p);
    let bottom = d > 0 && family(w.get(offset(p, DOWN))) != Family::Scaffolding;
    set_bool(set_int(s, "distance", d), "bottom", bottom)
}

/// Distance of a leaf block to the nearest log as its neighbour sees it.
fn leaf_distance(s: State) -> i32 {
    if tagged!(s, "prevents_nearby_leaf_decay") {
        0
    } else if family(s) == Family::Leaves {
        prop_int(s, "distance")
    } else {
        7
    }
}
pub fn update_leaves(w: &World, p: BlockPos, s: State) -> State {
    let d = (0..6).map(|f| leaf_distance(w.get(offset(p, f))) + 1).min().unwrap_or(7);
    set_int(s, "distance", d.min(7))
}

fn never_connects(s: State) -> bool {
    use gourd_data::block::*;
    family(s) == Family::Leaves || matches!(info(s).block, BARRIER | CARVED_PUMPKIN | JACK_O_LANTERN | MELON | PUMPKIN) || tagged!(s, "shulker_boxes")
}
/// Does a fence, pane or wall connect to its neighbour `n` in direction `f`?
fn connects(s: State, n: State, f: usize) -> bool {
    let gate = || family(n) == Family::Gate && !same_axis(facing(n), f);
    let face = info(n).face_sturdy(opposite(f)) && !never_connects(n);
    face || match family(s) {
        Family::Fence => tagged!(n, "fences") && tagged!(n, "wooden_fences") == tagged!(s, "wooden_fences") || gate(),
        Family::Bars => family(n) == Family::Bars || tagged!(n, "walls"),
        Family::Wall => tagged!(n, "walls") || family(n) == Family::Bars || gate(),
        _ => false,
    }
}
fn covers(boxes: &[Aabb], x: std::ops::Range<i32>, z: std::ops::Range<i32>) -> bool {
    // sixteenths of a block, tested at their centres
    let c = |v: i32| (v as f64 + 0.5) / 16.0;
    x.clone().all(|x| {
        z.clone().all(|z| boxes.iter().any(|b| b.min[1] <= 0.0 && b.min[0] <= c(x) && b.max[0] >= c(x) && b.min[2] <= c(z) && b.max[2] >= c(z)))
    })
}
/// Heights of wall sides and the post, given which sides connect (north east south west).
fn wall_shape(s: State, above: State, sides: [bool; 4]) -> State {
    let i = info(above);
    let boxes = gourd_data::shape(if tagged!(above, "wall_side_shape_override") { i.outline } else { i.collision });
    let area = [(7..9, 0..9), (7..16, 7..9), (7..9, 7..16), (0..9, 7..9)];
    let mut out = s;
    let mut tall = [false; 4];
    for (k, (x, z)) in area.into_iter().enumerate() {
        tall[k] = sides[k] && covers(boxes, x, z);
        out = with(
            out,
            FACE_NAMES[SIDES[k]],
            if !sides[k] {
                "none"
            } else if tall[k] {
                "tall"
            } else {
                "low"
            },
        );
    }
    let [n, e, s_, w] = sides;
    let post = family(above) == Family::Wall && prop_on(above, "up")
        || !n && !e && !s_ && !w
        || n != s_
        || e != w
        || !(tall[0] && tall[2] || tall[1] && tall[3]) && (tagged!(above, "wall_post_override") || covers(boxes, 7..9, 7..9));
    set_bool(out, "up", post)
}
pub fn connect_all(w: &World, p: BlockPos, s: State) -> State {
    let sides = SIDES.map(|f| connects(s, w.get(offset(p, f)), f));
    if family(s) == Family::Wall {
        return wall_shape(s, w.get(offset(p, UP)), sides);
    }
    (0..4).fold(s, |s, k| set_bool(s, FACE_NAMES[SIDES[k]], sides[k]))
}

pub fn stairs_shape(w: &World, p: BlockPos, s: State) -> &'static str {
    let f = facing(s);
    let half = prop(s, "half");
    let stairs = |n: State| family(n) == Family::Stairs && prop(n, "half") == half;
    // a straight run of stairs beside this one keeps it straight
    let free = |side: usize| {
        let n = w.get(offset(p, side));
        !stairs(n) || facing(n) != f
    };
    let behind = w.get(offset(p, f));
    if stairs(behind) && !same_axis(facing(behind), f) && free(opposite(facing(behind))) {
        return if facing(behind) == counter_clockwise(f) { "outer_left" } else { "outer_right" };
    }
    let front = w.get(offset(p, opposite(f)));
    if stairs(front) && !same_axis(facing(front), f) && free(facing(front)) {
        return if facing(front) == counter_clockwise(f) { "inner_left" } else { "inner_right" };
    }
    "straight"
}

/// Direction of the other half of a double chest.
pub fn chest_partner(s: State) -> usize {
    if prop(s, "type") == Some("left") { clockwise(facing(s)) } else { counter_clockwise(facing(s)) }
}
pub fn chests_join(a: State, b: State) -> bool {
    same_block(a, b) || tagged!(a, "copper_chests") && tagged!(b, "copper_chests")
}
/// The half of a bed or the other block of a door/tall plant: offset face, or `None` for other blocks.
pub fn other_half(s: State) -> Option<usize> {
    use Family::*;
    match family(s) {
        Door | DoublePlant | SmallDripleaf | TallSeagrass => Some(if is_upper(s) { DOWN } else { UP }),
        PitcherCrop if is_upper(s) || prop_int(s, "age") >= 3 => Some(if is_upper(s) { DOWN } else { UP }),
        Bed => Some(if prop(s, "part") == Some("head") { opposite(facing(s)) } else { facing(s) }),
        _ => None,
    }
}

/// Pale moss carpet climbing the blocks around it.
pub fn moss_sides(w: &World, p: BlockPos, s: State, create: bool) -> State {
    let bottom = prop_on(s, "bottom");
    SIDES.iter().fold(s, |out, &f| {
        let name = FACE_NAMES[f];
        let mut side = match clings(w, p, f) {
            true if create || bottom => "low",
            true => prop(s, name).unwrap_or("none"),
            false => "none",
        };
        if side == "low" {
            let (above, below) = (w.get(offset(p, UP)), w.get(offset(p, DOWN)));
            if same_block(above, s) && prop(above, name) != Some("none") && !prop_on(above, "bottom") {
                side = "tall";
            }
            if !bottom && same_block(below, s) && prop(below, name) == Some("none") {
                side = "none";
            }
        }
        with(out, name, side)
    })
}
pub fn moss_has_sides(s: State) -> bool {
    prop_on(s, "bottom") || SIDES.iter().any(|&f| prop(s, FACE_NAMES[f]) != Some("none"))
}

pub fn touches_water(w: &World, p: BlockPos) -> bool {
    info(w.get(p)).fluid_kind() == 1
        || (1..6).any(|f| {
            let n = w.get(offset(p, f));
            info(n).fluid_kind() == 1 && !info(n).face_sturdy(opposite(f))
        })
}
/// `red_concrete_powder` -> `red_concrete`
pub fn hardened(s: State) -> State {
    let name = gourd_data::block_of(s).name.trim_end_matches("_powder");
    gourd_data::block_by_name(name).map_or(s, |b| b.default)
}

/// Result of [`update`]: the new state (0 breaks the block) and the delay of a wanted block tick, 0 for none.
pub type Updated = (State, u64);

/// The neighbour of `s` in direction `f` became `n`.
pub fn update(w: &World, p: BlockPos, s: State, f: usize, n: State) -> Updated {
    use Family::*;
    let side = f >= 2;
    let same = |s| (s, 0);
    let check = |ok: bool| if ok { (s, 0) } else { (0, 0) };
    let later = |ok: bool, delay: u64| (s, if ok { 0 } else { delay });
    match family(s) {
        Plain | Ice | CrackingIce | Candle | Liquid | Slab | Trapdoor | Rail => same(s),
        Stairs if side => same(with(s, "shape", stairs_shape(w, p, s))),
        Fence | Bars if side => same(set_bool(s, FACE_NAMES[f], connects(s, n, f))),
        Wall if f != DOWN => {
            let now = SIDES.map(|k| if k == f { connects(s, n, k) } else { prop(s, FACE_NAMES[k]) != Some("none") });
            same(wall_shape(s, w.get(offset(p, UP)), now))
        }
        Gate if side && !same_axis(facing(s), f) => {
            same(set_bool(s, "in_wall", tagged!(n, "walls") || tagged!(w.get(offset(p, opposite(f))), "walls")))
        }
        Door if other_half(s) == Some(f) => {
            if family(n) == Door && prop(n, "half") != prop(s, "half") {
                same(with(n, "half", prop(s, "half").unwrap_or("")))
            } else {
                (0, 0)
            }
        }
        Bed if other_half(s) == Some(f) => {
            if same_block(n, s) && prop(n, "part") != prop(s, "part") {
                same(with(s, "occupied", prop(n, "occupied").unwrap_or("")))
            } else {
                (0, 0)
            }
        }
        DoublePlant | SmallDripleaf | TallSeagrass | PitcherCrop if other_half(s) == Some(f) => {
            check(same_block(n, s) && prop(n, "half") != prop(s, "half"))
        }
        Chest if side => {
            let single = prop(s, "type") == Some("single");
            if chests_join(s, n) {
                let other = prop(n, "type");
                if single && other != Some("single") && facing(s) == facing(n) && chest_partner(n) == opposite(f) {
                    return same(with(s, "type", if other == Some("left") { "right" } else { "left" }));
                }
                if !single && chest_partner(s) == f && !same_block(s, n) {
                    return same(with_properties_of(gourd_data::block_of(n).default, s));
                }
            } else if !single && chest_partner(s) == f {
                return same(with(s, "type", "single"));
            }
            same(s)
        }
        Leaves => later(leaf_distance(n) + 1 == prop_int(s, "distance"), 1),
        AttachedStem if f == facing(s) && !is(n, fruit_of(s)) => {
            let stem = gourd_data::block_of(s).name.trim_start_matches("attached_");
            same(gourd_data::block_by_name(stem).map_or(0, |b| set_int(b.default, "age", 7)))
        }
        BambooSapling if f == UP && family(n) == Bamboo => same(state::BAMBOO),
        Bamboo => {
            let older = f == UP && family(n) == Bamboo && prop_int(n, "age") > prop_int(s, "age");
            (if older { set_int(s, "age", 1) } else { s }, if can_survive(w, p, s) { 0 } else { 1 })
        }
        BigDripleaf if f == UP && same_block(n, s) => same(with_properties_of(state::BIG_DRIPLEAF_STEM, s)),
        ChorusPlant if can_survive(w, p, s) => {
            let on = same_block(n, s) || family(n) == ChorusFlower || f == DOWN && tagged!(n, "supports_chorus_plant");
            same(set_bool(s, FACE_NAMES[f], on))
        }
        ChorusFlower if f == UP => same(s),
        Vines | VinesBody => {
            let (g, (head, body)) = (growth(s), column_blocks(s));
            let continues = is(n, head) || is(n, body);
            let keep = |to: u16| with(gourd_data::block(to).default, "berries", prop(s, "berries").unwrap_or(""));
            if f == g && is(s, head) && continues {
                same(keep(body))
            } else if f == g && is(s, body) && !continues {
                same(set_int(keep(head), "age", rand::random_range(0..25)))
            } else {
                later(f != opposite(g) || can_survive(w, p, s), 1)
            }
        }
        BigDripleafStem | ChorusPlant | ChorusFlower | Cactus | SugarCane | Farmland | Path => later(can_survive(w, p, s), 1),
        HangingMoss => (set_bool(s, "tip", !same_block(w.get(offset(p, DOWN)), s)), if can_survive(w, p, s) { 0 } else { 1 }),
        BubbleColumn => later(f != DOWN && can_survive(w, p, s) && !(f == UP && is(n, gourd_data::block::WATER)), 5),
        Magma => later(!(f == UP && is(n, gourd_data::block::WATER)), 20),
        Speleothem if side => same(s),
        Speleothem => {
            let up = prop(s, "vertical_direction") == Some("up");
            let tip = if up { UP } else { DOWN };
            if f == opposite(tip) && !can_survive(w, p, s) {
                return (s, if up { 1 } else { 2 });
            }
            let merge = prop(s, "thickness") == Some("tip_merge");
            same(with(s, "thickness", speleothem_thickness(w, p, s, tip, merge)))
        }
        Vine if f != DOWN => {
            let keep = vine_faces(w, p, s);
            if keep == 0 {
                return (0, 0);
            }
            same([UP, NORTH, EAST, SOUTH, WEST].iter().fold(s, |s, &k| set_bool(s, FACE_NAMES[k], keep >> k & 1 != 0)))
        }
        Multiface if prop_on(s, FACE_NAMES[f]) && !clingable(n, opposite(f)) => {
            let left = set_bool(s, FACE_NAMES[f], false);
            same(if (0..6).any(|k| prop_on(left, FACE_NAMES[k])) { left } else { 0 })
        }
        MossyCarpet => {
            let new = moss_sides(w, p, s, false);
            same(if can_survive(w, p, s) && moss_has_sides(new) { new } else { 0 })
        }
        HugeMushroom if same_block(n, s) => same(set_bool(s, FACE_NAMES[f], false)),
        Bell => {
            let (on, attached) = (support_face(s), prop(s, "attachment"));
            if f == on && attached != Some("double_wall") && !can_survive(w, p, s) {
                return (0, 0);
            }
            if side && same_axis(f, facing(s)) {
                let holds = info(n).face_sturdy(opposite(f));
                if attached == Some("double_wall") && !holds {
                    return same(set_facing(with(s, "attachment", "single_wall"), opposite(f)));
                }
                if attached == Some("single_wall") && f == opposite(on) && holds {
                    return same(with(s, "attachment", "double_wall"));
                }
            }
            same(s)
        }
        // redstone.rs connects them
        Wire | Tripwire if f != DOWN => same(s),
        Snowy if f == UP => same(set_bool(s, "snowy", tagged!(n, "snow"))),
        Falling => (s, if is(s, gourd_data::block::DRAGON_EGG) { 5 } else { 2 }),
        ConcretePowder => {
            if touches_water(w, p) {
                same(hardened(s))
            } else {
                (s, 2)
            }
        }
        Scaffolding => (s, 1),
        Coral | CoralWall | CoralBlock => {
            let gone = family(s) != CoralBlock && !can_survive(w, p, s);
            if gone { (0, 0) } else { later(coral_wet(w, p, s), 60 + rand::random_range(0..40)) }
        }
        Fire => {
            let base = super::fire::state_at(w, p);
            same(if can_survive(w, p, s) { with(base, "age", prop(s, "age").unwrap_or("0")) } else { 0 })
        }
        Portal => {
            let along = same_axis(f, if prop(s, "axis") == Some("x") { EAST } else { SOUTH });
            check(!(along || !side) || is(n, gourd_data::block::NETHER_PORTAL) || super::fire::portal_intact(w, p, s))
        }
        // everything else just breaks without support
        _ => check(can_survive(w, p, s)),
    }
}
pub fn coral_wet(w: &World, p: BlockPos, s: State) -> bool {
    info(s).fluid_kind() == 1 || (0..6).any(|f| info(w.get(offset(p, f))).fluid_kind() == 1)
}
/// The pumpkin or melon a stem grows.
pub fn fruit_of(stem: State) -> u16 {
    if gourd_data::block_of(stem).name.contains("melon") { gourd_data::block::MELON } else { gourd_data::block::PUMPKIN }
}
