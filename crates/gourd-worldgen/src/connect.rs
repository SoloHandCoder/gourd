//! Shapes of blocks that follow their neighbours: stairs in corners, fences, bars and walls; and torches that lost their hold.
use crate::region::{DOWN, Dir, EAST, HORIZONTAL, NAMES, NORTH, SOUTH, UP, WEST, clockwise, dir_of, step};
use gourd_data::{Aabb, State, block_in_tag, block_of, info, prop, shape, state, with};
use gourd_world::BlockPos;

pub fn connects(s: State) -> bool {
    matches!(block_of(s).class, "FenceBlock" | "WallBlock" | "StairBlock" | "TorchBlock" | "WallTorchBlock" | "LadderBlock") || thin(s)
}

/// Bars and glass panes.
fn thin(s: State) -> bool {
    let class = block_of(s).class;
    class.ends_with("PaneBlock") || class.ends_with("BarsBlock")
}

/// The block as it should be between its neighbours.
pub fn settle(s: State, p: BlockPos, get: &dyn Fn(BlockPos) -> State) -> State {
    let near = |d: Dir| get(step(p, d, 1));
    let holds = |d: Dir| info(near(d)).face_sturdy(d ^ 1);
    let facing = prop(s, "facing").and_then(dir_of);
    match block_of(s).class {
        "StairBlock" => stairs(s, &near),
        "TorchBlock" => {
            if holds(DOWN) || covers(near(DOWN), 1.0, [7, 7, 9, 9]) {
                s
            } else {
                state::AIR
            }
        }
        "WallTorchBlock" | "LadderBlock" => {
            if facing.is_some_and(|f| holds(f ^ 1)) {
                s
            } else {
                state::AIR
            }
        }
        "WallBlock" => wall(s, &near),
        class => HORIZONTAL.iter().fold(s, |s, d| {
            let n = near(*d);
            let kin = match class {
                "FenceBlock" => {
                    block_in_tag(n, "fences") && block_in_tag(n, "wooden_fences") == block_in_tag(s, "wooden_fences") || gate_joins(n, *d)
                }
                _ => thin(n) || block_in_tag(n, "walls"),
            };
            with(s, NAMES[*d], if kin || solid(n, *d) { "true" } else { "false" })
        }),
    }
}

/// Whether fences and walls hold on to a side of a block.
fn solid(s: State, d: Dir) -> bool {
    let odd = matches!(block_of(s).name, "barrier" | "carved_pumpkin" | "jack_o_lantern" | "melon" | "pumpkin")
        || block_in_tag(s, "leaves")
        || block_in_tag(s, "shulker_boxes");
    !odd && info(s).face_sturdy(d ^ 1)
}

fn gate_joins(s: State, d: Dir) -> bool {
    block_of(s).class == "FenceGateBlock" && prop(s, "facing").and_then(dir_of).is_some_and(|f| f >> 1 != d >> 1)
}

fn stairs(s: State, near: &dyn Fn(Dir) -> State) -> State {
    let look = |s: State| {
        let stairs = block_of(s).class == "StairBlock";
        stairs.then(|| (prop(s, "facing").and_then(dir_of), prop(s, "half")))
    };
    let Some((Some(f), half)) = look(s) else { return s };
    // the facing of stairs that make a corner with this one
    let corner = |d: Dir| {
        let (other, h) = look(near(d))?;
        other.filter(|o| h == half && o >> 1 != f >> 1)
    };
    let free = |d: Dir| look(near(d)) != Some((Some(f), half));
    let left = |d: Dir| clockwise(d) == f;
    let new = match (corner(f).filter(|d| free(*d ^ 1)), corner(f ^ 1).filter(|d| free(*d))) {
        (Some(d), _) => ["outer_right", "outer_left"][left(d) as usize],
        (_, Some(d)) => ["inner_right", "inner_left"][left(d) as usize],
        _ => "straight",
    };
    with(s, "shape", new)
}

/// Whether the top (`y` = 1) or bottom of a block covers a rectangle, given in sixteenths. Fences are higher than a block.
fn covers(s: State, y: f64, [x0, z0, x1, z1]: [i32; 4]) -> bool {
    let boxes = shape(info(s).collision);
    let hit = |b: &Aabb, x: f64, z: f64| {
        (if y == 0.0 { b.min[1] <= 0.0 } else { b.max[1] >= y }) && b.min[0] < x && b.min[2] < z && b.max[0] > x && b.max[2] > z
    };
    let middle = |v: i32| (v as f64 + 0.5) / 16.0;
    (x0..x1).all(|x| (z0..z1).all(|z| boxes.iter().any(|b| hit(b, middle(x), middle(z)))))
}

fn wall(s: State, near: &dyn Fn(Dir) -> State) -> State {
    let joins = |d: Dir| {
        let n = near(d);
        block_in_tag(n, "walls") || thin(n) || gate_joins(n, d) || solid(n, d)
    };
    let top = near(UP);
    let side = |d: Dir| {
        let under = [[7, 0, 9, 9], [7, 7, 9, 16], [0, 7, 9, 9], [7, 7, 16, 9]][d - NORTH];
        if !joins(d) {
            "none"
        } else if covers(top, 0.0, under) {
            "tall"
        } else {
            "low"
        }
    };
    let [n, so, w, e] = [NORTH, SOUTH, WEST, EAST].map(side);
    let straight = (n == "none") == (so == "none") && (w == "none") == (e == "none") && !(n == "none" && w == "none");
    let post = block_of(top).class == "WallBlock" && prop(top, "up") == Some("true")
        || !straight
        || !(n == "tall" && so == "tall" || w == "tall" && e == "tall")
            && (block_in_tag(top, "wall_post_override") || covers(top, 0.0, [7, 7, 9, 9]));
    let sides = [("north", n), ("south", so), ("west", w), ("east", e), ("up", if post { "true" } else { "false" })];
    sides.into_iter().fold(s, |s, (k, v)| with(s, k, v))
}
