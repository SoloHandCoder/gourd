//! Strongholds: a maze of stone brick rooms around the way to the End.
use crate::kit::{Frame, Pen, collision, joined, oriented, sink};
use crate::region::{Dir, EAST, HORIZONTAL, NORTH, SOUTH, WEST};
use crate::rng::Rng;
use crate::structure::{Context, Part, Piece, Plan, Site};
use crate::template::Bounds;
use gourd_data::{State, state, with};
use gourd_world::BlockPos;

const BRICKS: State = state::STONE_BRICKS;
const SLAB: State = state::SMOOTH_STONE_SLAB;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Door {
    Open,
    Wood,
    Grates,
    Iron,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Room {
    Straight {
        left: bool,
        right: bool,
    },
    Prison,
    Left,
    Right,
    Crossing(i32),
    StraightStairs,
    Stairs {
        first: bool,
    },
    /// left low, left high, right low, right high
    Five([bool; 4]),
    Chest,
    Library,
    Portal,
    Filler,
}

/// What can follow a door: how often, how many times at most (0 for any number), from which depth,
/// where the door is in it and how big it is.
struct Choice {
    id: &'static str,
    weight: i32,
    most: i32,
    deep: i32,
    door: [i32; 3],
    size: [i32; 3],
}
const fn choice(id: &'static str, weight: i32, most: i32, deep: i32, door: [i32; 3], size: [i32; 3]) -> Choice {
    Choice { id, weight, most, deep, door, size }
}
const CHOICES: [Choice; 11] = [
    choice("shs", 40, 0, 0, [-1, -1, 0], [5, 5, 7]),
    choice("shph", 5, 5, 0, [-1, -1, 0], [9, 5, 11]),
    choice("shlt", 20, 0, 0, [-1, -1, 0], [5, 5, 5]),
    choice("shrt", 20, 0, 0, [-1, -1, 0], [5, 5, 5]),
    choice("shrc", 10, 6, 0, [-4, -1, 0], [11, 7, 11]),
    choice("shssd", 5, 5, 0, [-1, -7, 0], [5, 11, 8]),
    choice("shsd", 5, 5, 0, [-1, -7, 0], [5, 11, 5]),
    choice(FIVE, 5, 4, 0, [-4, -3, 0], [10, 9, 11]),
    choice("shcc", 5, 4, 0, [-1, -1, 0], [5, 5, 7]),
    choice("shli", 10, 2, 5, [-4, -1, 0], [14, 11, 15]),
    choice("shpr", 20, 1, 6, [-4, -1, 0], [11, 8, 16]),
];
const FIVE: &str = "sh5c";

struct Chamber {
    frame: Frame,
    room: Room,
    door: Door,
}

struct Maze {
    rooms: Vec<(&'static str, Bounds, Dir, Room, Door, i32)>,
    left: Vec<(&'static Choice, i32)>,
    last: &'static str,
    crossing_next: bool,
    open: Vec<usize>,
}

pub struct Stronghold;

impl Plan for Stronghold {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (x, z) = c.chunk;
        if !c.fits((x * 16, 0, z * 16)) {
            return None;
        }
        // tried again until there is a portal
        let maze = (0..).find_map(|n| {
            r.set_large_feature_seed(c.t.seed.wrapping_add(n), x, z);
            let mut maze = Maze::new(r, x * 16 + 2, z * 16 + 2);
            let all = maze.rooms.iter().map(|p| p.1).reduce(|a, b| a.join(&b))?;
            let up = sink(all, c.t.heights.sea, c.t.heights.min, r, 10);
            maze.rooms.iter_mut().for_each(|p| p.1 = p.1.shift((0, up, 0)));
            maze.rooms.iter().any(|p| p.3 == Room::Portal).then_some(maze)
        })?;
        let piece = |(kind, bounds, d, room, door, _)| Piece { kind, bounds, part: Box::new(Chamber { frame: Frame::new(bounds, d), room, door }) };
        Some(maze.rooms.into_iter().map(piece).collect())
    }
}

fn some_door(r: &mut Rng) -> Door {
    [Door::Open, Door::Open, Door::Wood, Door::Grates, Door::Iron][r.int(5) as usize]
}

impl Maze {
    fn new(r: &mut Rng, x: i32, z: i32) -> Self {
        let d = HORIZONTAL[r.int(4) as usize];
        let first = Bounds { min: [x, 64, z], max: [x + 4, 74, z + 4] };
        let mut m = Maze {
            rooms: vec![("shstart", first, d, Room::Stairs { first: true }, Door::Open, 0)],
            left: CHOICES.iter().map(|c| (c, 0)).collect(),
            last: "",
            crossing_next: false,
            open: vec![],
        };
        m.branch(r, 0);
        while !m.open.is_empty() {
            let i = m.open.remove(r.int(m.open.len() as i32) as usize);
            m.branch(r, i);
        }
        m
    }

    fn free(&self, b: &Bounds) -> bool {
        collision(self.rooms.iter().map(|p| &p.1), b).is_none()
    }

    fn make(&self, r: &mut Rng, c: &Choice, foot: BlockPos, d: Dir) -> Option<(&'static str, Bounds, Room, Door)> {
        let fits = |size| Some(oriented(foot, c.door, size, d)).filter(|b| b.min[1] > 10 && self.free(b));
        let low = [c.size[0], 6, c.size[2]];
        let b = fits(c.size).or_else(|| fits(low).filter(|_| c.id == "shli"))?;
        if c.id == "shpr" {
            return Some((c.id, b, Room::Portal, Door::Grates));
        }
        let door = some_door(r);
        let room = match c.id {
            "shs" => Room::Straight { left: r.int(2) == 0, right: r.int(2) == 0 },
            "shph" => Room::Prison,
            "shlt" => Room::Left,
            "shrt" => Room::Right,
            "shrc" => Room::Crossing(r.int(5)),
            "shssd" => Room::StraightStairs,
            "shsd" => Room::Stairs { first: false },
            FIVE => Room::Five([r.bool(), r.bool(), r.bool(), r.int(3) > 0]),
            "shcc" => Room::Chest,
            _ => Room::Library,
        };
        Some((c.id, b, room, door))
    }

    fn pick(&mut self, r: &mut Rng, foot: BlockPos, d: Dir, depth: i32) -> Option<(&'static str, Bounds, Room, Door)> {
        if !self.left.iter().any(|(c, _)| c.most > 0) {
            return None;
        }
        let total = self.left.iter().map(|(c, _)| c.weight).sum();
        if std::mem::take(&mut self.crossing_next) {
            let five = CHOICES.iter().find(|c| c.id == FIVE)?;
            if let Some(p) = self.make(r, five, foot, d) {
                return Some(p);
            }
        }
        for _ in 0..5 {
            let mut n = r.int(total);
            let first = self.left.iter().position(|(c, _)| {
                n -= c.weight;
                n < 0
            })?;
            // what doesn't fit makes way for the next in the list
            for i in first..self.left.len() {
                let c = self.left[i].0;
                if depth < c.deep || c.id == self.last {
                    break;
                }
                if let Some(p) = self.make(r, c, foot, d) {
                    self.left[i].1 += 1;
                    self.last = c.id;
                    if self.left[i].1 == c.most {
                        self.left.remove(i);
                    }
                    return Some(p);
                }
            }
        }
        // a dead end, or a hole into the room that is in the way
        let filler = |length| oriented(foot, [-1, -1, 0], [5, 5, length], d);
        let other = *collision(self.rooms.iter().map(|p| &p.1), &filler(4))?;
        if other.min[1] != filler(4).min[1] || other.min[1] <= 1 {
            return None;
        }
        let length = [2, 1].into_iter().find(|n| !other.touches(&filler(*n)))? + 1;
        Some(("shfc", filler(length), Room::Filler, Door::Open))
    }

    fn dig(&mut self, r: &mut Rng, foot: BlockPos, d: Dir, depth: i32) {
        let start = self.rooms[0].1.min;
        if depth > 50 || (foot.0 - start[0]).abs() > 112 || (foot.2 - start[2]).abs() > 112 {
            return;
        }
        if let Some((id, b, room, door)) = self.pick(r, foot, d, depth + 1) {
            self.open.push(self.rooms.len());
            self.rooms.push((id, b, d, room, door, depth + 1));
        }
    }

    fn branch(&mut self, r: &mut Rng, i: usize) {
        let (_, b, d, room, _, depth) = self.rooms[i];
        let ([x0, y0, z0], [x1, _, z1]) = (b.min, b.max);
        let ahead = |m: &mut Self, r: &mut Rng, across: i32, up: i32| {
            let foot = match d {
                NORTH => (x0 + across, y0 + up, z0 - 1),
                SOUTH => (x0 + across, y0 + up, z1 + 1),
                WEST => (x0 - 1, y0 + up, z0 + across),
                _ => (x1 + 1, y0 + up, z0 + across),
            };
            m.dig(r, foot, d, depth);
        };
        let along_z = d == NORTH || d == SOUTH;
        // "left" and "right" are those of the world, not of the one who walks in
        let left = |m: &mut Self, r: &mut Rng, up: i32, along: i32| match along_z {
            true => m.dig(r, (x0 - 1, y0 + up, z0 + along), WEST, depth),
            false => m.dig(r, (x0 + along, y0 + up, z0 - 1), NORTH, depth),
        };
        let right = |m: &mut Self, r: &mut Rng, up: i32, along: i32| match along_z {
            true => m.dig(r, (x1 + 1, y0 + up, z0 + along), EAST, depth),
            false => m.dig(r, (x0 + along, y0 + up, z1 + 1), SOUTH, depth),
        };
        let turned = d == SOUTH || d == WEST;
        match room {
            Room::Straight { left: l, right: q } => {
                ahead(self, r, 1, 1);
                if l {
                    left(self, r, 1, 2);
                }
                if q {
                    right(self, r, 1, 2);
                }
            }
            Room::Left | Room::Right if (room == Room::Left) != turned => left(self, r, 1, 1),
            Room::Left | Room::Right => right(self, r, 1, 1),
            Room::Crossing(_) => {
                ahead(self, r, 4, 1);
                left(self, r, 1, 4);
                right(self, r, 1, 4);
            }
            Room::Five([ll, lh, rl, rh]) => {
                let (a, b) = if d == WEST || d == NORTH { (5, 3) } else { (3, 5) };
                ahead(self, r, 5, 1);
                if ll {
                    left(self, r, a, 1);
                }
                if lh {
                    left(self, r, b, 7);
                }
                if rl {
                    right(self, r, a, 1);
                }
                if rh {
                    right(self, r, b, 7);
                }
            }
            Room::Prison | Room::StraightStairs | Room::Chest => ahead(self, r, 1, 1),
            Room::Stairs { first } => {
                self.crossing_next |= first;
                ahead(self, r, 1, 1);
            }
            Room::Library | Room::Portal | Room::Filler => {}
        }
    }
}

/// Worn stone bricks around air.
fn worn(r: &mut Rng, edge: bool) -> State {
    if !edge {
        return state::CAVE_AIR;
    }
    match r.float() {
        f if f < 0.2 => state::CRACKED_STONE_BRICKS,
        f if f < 0.5 => state::MOSSY_STONE_BRICKS,
        f if f < 0.55 => state::INFESTED_STONE_BRICKS,
        _ => BRICKS,
    }
}

fn facing(s: State, d: &str) -> State {
    with(s, "facing", d)
}

impl Door {
    fn draw(self, p: &mut Pen, x: i32, y: i32, z: i32) {
        match self {
            Door::Open => p.air([x, y, z, x + 2, y + 2, z]),
            Door::Grates => {
                p.air([x + 1, y, z, x + 1, y + 1, z]);
                p.fill([x, y, z, x, y + 1, z], joined(state::IRON_BARS, &["west"]));
                p.fill([x, y + 2, z, x + 2, y + 2, z], joined(state::IRON_BARS, &["east", "west"]));
                p.fill([x + 2, y, z, x + 2, y + 1, z], joined(state::IRON_BARS, &["east"]));
            }
            Door::Wood | Door::Iron => {
                p.fill([x, y, z, x + 2, y + 2, z], BRICKS);
                let door = if self == Door::Wood { state::OAK_DOOR } else { state::IRON_DOOR };
                p.put(x + 1, y, z, door);
                p.put(x + 1, y + 1, z, with(door, "half", "upper"));
                if self == Door::Iron {
                    p.put(x + 2, y + 1, z + 1, facing(state::STONE_BUTTON, "north"));
                    p.put(x + 2, y + 1, z - 1, facing(state::STONE_BUTTON, "south"));
                }
            }
        }
    }
}

impl Part for Chamber {
    fn build(&self, w: &mut Site, r: &mut Rng) {
        let p = &mut Pen::new(w, self.frame);
        let b = self.frame.bounds;
        let turned = matches!(self.frame.facing, Some(SOUTH | WEST));
        let torch = |d| facing(state::WALL_TORCH, d);
        let mut walls = |p: &mut Pen, b: [i32; 6], inside: bool| p.mix(b, inside, r, worn);
        match self.room {
            Room::Straight { left, right } => {
                walls(p, [0, 0, 0, 4, 4, 6], true);
                self.door.draw(p, 1, 1, 0);
                Door::Open.draw(p, 1, 1, 6);
                for (x, z, d) in [(1, 1, "east"), (3, 1, "west"), (1, 5, "east"), (3, 5, "west")] {
                    p.maybe(x, 2, z, 0.1, r, torch(d));
                }
                if left {
                    p.air([0, 1, 2, 0, 3, 4]);
                }
                if right {
                    p.air([4, 1, 2, 4, 3, 4]);
                }
            }
            Room::Left | Room::Right => {
                walls(p, [0, 0, 0, 4, 4, 4], true);
                self.door.draw(p, 1, 1, 0);
                let x = if (self.room == Room::Left) != turned { 0 } else { 4 };
                p.air([x, 1, 1, x, 3, 3]);
            }
            Room::Filler => {
                let end = b.max[0] - b.min[0] + b.max[2] - b.min[2] - 4;
                p.fill([0, 0, 0, 4, 4, end], BRICKS);
                p.air([1, 1, 0, 3, 3, end]);
            }
            Room::Chest => {
                walls(p, [0, 0, 0, 4, 4, 6], true);
                self.door.draw(p, 1, 1, 0);
                Door::Open.draw(p, 1, 1, 6);
                p.fill([3, 1, 2, 3, 1, 4], BRICKS);
                for (x, y, z) in [(3, 1, 1), (3, 1, 5), (3, 2, 2), (3, 2, 4), (2, 1, 2), (2, 1, 3), (2, 1, 4)] {
                    p.put(x, y, z, state::STONE_BRICK_SLAB);
                }
                p.chest(3, 2, 3, r, "chests/stronghold_corridor");
            }
            Room::Stairs { .. } => {
                walls(p, [0, 0, 0, 4, 10, 4], true);
                self.door.draw(p, 1, 7, 0);
                Door::Open.draw(p, 1, 1, 4);
                // around a corner every two steps
                let steps = [(2, 6, 1), (1, 5, 1), (1, 5, 2), (1, 4, 3), (2, 4, 3), (3, 3, 3), (3, 3, 2), (3, 2, 1), (2, 2, 1), (1, 1, 1), (1, 1, 2)];
                steps.iter().for_each(|(x, y, z)| p.put(*x, *y, *z, BRICKS));
                for (x, y, z) in [(1, 6, 1), (1, 5, 3), (3, 4, 3), (3, 3, 1), (1, 2, 1), (1, 1, 3)] {
                    p.put(x, y, z, SLAB);
                }
            }
            Room::StraightStairs => {
                walls(p, [0, 0, 0, 4, 10, 7], true);
                self.door.draw(p, 1, 7, 0);
                Door::Open.draw(p, 1, 1, 7);
                for i in 0..6 {
                    p.fill([1, 6 - i, 1 + i, 3, 6 - i, 1 + i], facing(state::COBBLESTONE_STAIRS, "south"));
                    if i < 5 {
                        p.fill([1, 5 - i, 1 + i, 3, 5 - i, 1 + i], BRICKS);
                    }
                }
            }
            Room::Prison => {
                walls(p, [0, 0, 0, 8, 4, 10], true);
                self.door.draw(p, 1, 1, 0);
                p.air([1, 1, 10, 3, 3, 10]);
                for z in [1, 3, 7, 9] {
                    walls(p, [4, 1, z, 4, 3, z], false);
                }
                let bars = joined(state::IRON_BARS, &["north", "south"]);
                p.fill([4, 1, 4, 4, 3, 6], bars);
                p.fill([4, 1, 5, 4, 3, 5], with(bars, "east", "true"));
                p.fill([5, 1, 5, 7, 3, 5], joined(state::IRON_BARS, &["west", "east"]));
                let door = facing(state::IRON_DOOR, "west");
                for z in [2, 8] {
                    p.put(4, 3, z, bars);
                    p.put(4, 1, z, door);
                    p.put(4, 2, z, with(door, "half", "upper"));
                }
            }
            Room::Five([left_low, left_high, right_low, right_high]) => {
                walls(p, [0, 0, 0, 9, 8, 10], true);
                self.door.draw(p, 4, 3, 0);
                for (open, x, y, z) in [(left_low, 0, 3, 1), (right_low, 9, 3, 1), (left_high, 0, 5, 7), (right_high, 9, 5, 7)] {
                    if open {
                        p.air([x, y, z, x, y + 2, z + 2]);
                    }
                }
                p.air([5, 1, 10, 7, 3, 10]);
                for b in [[1, 2, 1, 8, 2, 6], [4, 1, 5, 4, 4, 9], [8, 1, 5, 8, 4, 9], [1, 4, 7, 3, 4, 9], [1, 3, 5, 3, 3, 6]] {
                    walls(p, b, false);
                }
                p.fill([1, 3, 4, 3, 3, 4], SLAB);
                p.fill([1, 4, 6, 3, 4, 6], SLAB);
                walls(p, [5, 1, 7, 7, 1, 8], false);
                p.fill([5, 1, 9, 7, 1, 9], SLAB);
                p.fill([5, 2, 7, 7, 2, 7], SLAB);
                p.fill([4, 5, 7, 4, 5, 9], SLAB);
                p.fill([8, 5, 7, 8, 5, 9], SLAB);
                p.fill([5, 5, 7, 7, 5, 9], with(SLAB, "type", "double"));
                p.put(6, 5, 6, torch("south"));
            }
            Room::Crossing(kind) => {
                walls(p, [0, 0, 0, 10, 6, 10], true);
                self.door.draw(p, 4, 1, 0);
                p.air([4, 1, 10, 6, 3, 10]);
                p.air([0, 1, 4, 0, 3, 6]);
                p.air([10, 1, 4, 10, 3, 6]);
                match kind {
                    0 => {
                        for (x, z, d) in [(4, 5, "west"), (6, 5, "east"), (5, 4, "south"), (5, 6, "north")] {
                            p.put(x, 3, z, torch(d));
                        }
                        p.fill([4, 1, 4, 6, 1, 6], SLAB);
                        p.fill([5, 1, 5, 5, 3, 5], BRICKS);
                    }
                    1 => {
                        for b in [[3, 1, 3, 7, 1, 3], [3, 1, 7, 7, 1, 7], [3, 1, 3, 3, 1, 7], [7, 1, 3, 7, 1, 7], [5, 1, 5, 5, 3, 5]] {
                            p.fill(b, BRICKS);
                        }
                        p.put(5, 4, 5, state::WATER);
                    }
                    2 => {
                        p.fill([1, 3, 1, 9, 3, 9], state::COBBLESTONE);
                        p.fill([2, 3, 2, 8, 3, 8], state::OAK_PLANKS);
                        p.fill([4, 1, 4, 6, 3, 6], state::COBBLESTONE);
                        for (x, z) in [(5, 4), (5, 6), (4, 5), (6, 5)] {
                            p.put(x, 2, z, state::CAVE_AIR);
                        }
                        p.fill([5, 1, 5, 5, 2, 5], state::CAVE_AIR);
                        p.put(5, 3, 5, state::WALL_TORCH);
                        p.fill([9, 1, 3, 9, 3, 3], facing(state::LADDER, "west"));
                        p.chest(3, 4, 8, r, "chests/stronghold_crossing");
                    }
                    _ => {}
                }
            }
            Room::Library => {
                let tall = b.height() > 6;
                walls(p, [0, 0, 0, 13, if tall { 10 } else { 5 }, 14], true);
                self.door.draw(p, 4, 1, 0);
                self.library(p, r, tall);
            }
            Room::Portal => self.portal(p, r),
        }
    }
}

impl Chamber {
    fn library(&self, p: &mut Pen, r: &mut Rng, tall: bool) {
        p.maybe_fill([2, 1, 1, 11, 4, 13], 0.07, r, [state::COBWEB; 2], false);
        let floors: &[i32] = if tall { &[1, 6] } else { &[1] };
        for z in 1..=13 {
            let post = z % 4 == 1;
            for y in floors {
                for x in [1, 12] {
                    p.fill([x, *y, z, x, y + 3, z], if post { state::OAK_PLANKS } else { state::BOOKSHELF });
                }
            }
            if post {
                p.put(2, 3, z, facing(state::WALL_TORCH, "east"));
                p.put(11, 3, z, facing(state::WALL_TORCH, "west"));
            }
        }
        for z in (3..12).step_by(2) {
            for x in [3, 6, 9] {
                p.fill([x, 1, z, x + 1, 3, z], state::BOOKSHELF);
            }
        }
        if tall {
            let fence = |sides: &[&str]| joined(state::OAK_FENCE, sides);
            for b in
                [[1, 5, 1, 3, 5, 13], [10, 5, 1, 12, 5, 13], [4, 5, 1, 9, 5, 2], [4, 5, 12, 9, 5, 13], [8, 5, 11, 9, 5, 11], [9, 5, 10, 9, 5, 10]]
            {
                p.fill(b, state::OAK_PLANKS);
            }
            // the railing
            for (b, sides) in [
                ([3, 6, 3, 3, 6, 11], ["north", "south"]),
                ([10, 6, 3, 10, 6, 9], ["north", "south"]),
                ([4, 6, 2, 9, 6, 2], ["west", "east"]),
                ([4, 6, 12, 7, 6, 12], ["west", "east"]),
                ([3, 6, 2, 3, 6, 2], ["north", "east"]),
                ([3, 6, 12, 3, 6, 12], ["south", "east"]),
                ([10, 6, 2, 10, 6, 2], ["north", "west"]),
                ([8, 6, 12, 8, 6, 12], ["south", "west"]),
                ([9, 6, 11, 9, 6, 11], ["south", "west"]),
                ([10, 6, 10, 10, 6, 10], ["south", "west"]),
                ([8, 6, 11, 8, 6, 11], ["north", "east"]),
                ([9, 6, 10, 9, 6, 10], ["north", "east"]),
            ] {
                p.fill(b, fence(&sides));
            }
            p.fill([10, 1, 13, 10, 7, 13], facing(state::LADDER, "south"));
            // the chandelier
            for (x, side) in [(6, "east"), (7, "west")] {
                p.fill([x, 8, 7, x, 9, 7], fence(&[side]));
                p.put(x, 7, 7, fence(&["north", "south", "west", "east"]));
                p.put(if x == 6 { 5 } else { 8 }, 7, 7, fence(&[side]));
                p.put(x, 7, 6, fence(&[side, "north"]));
                p.put(x, 7, 8, fence(&[side, "south"]));
            }
            for (x, z) in [(5, 7), (8, 7), (6, 6), (6, 8), (7, 6), (7, 8)] {
                p.put(x, 8, z, state::TORCH);
            }
        }
        p.chest(3, 3, 5, r, "chests/stronghold_library");
        if tall {
            p.put(12, 9, 1, state::CAVE_AIR);
            p.chest(12, 8, 1, r, "chests/stronghold_library");
        }
    }

    fn portal(&self, p: &mut Pen, r: &mut Rng) {
        let mut walls = |p: &mut Pen, b: [i32; 6]| p.mix(b, false, r, worn);
        walls(p, [0, 0, 0, 10, 7, 15]);
        Door::Grates.draw(p, 4, 1, 0);
        for b in [[1, 6, 1, 1, 6, 14], [9, 6, 1, 9, 6, 14], [2, 6, 1, 8, 6, 2], [2, 6, 14, 8, 6, 14], [1, 1, 1, 2, 1, 4], [8, 1, 1, 9, 1, 4]] {
            walls(p, b);
        }
        p.fill([1, 1, 1, 1, 1, 3], state::LAVA);
        p.fill([9, 1, 1, 9, 1, 3], state::LAVA);
        walls(p, [3, 1, 8, 7, 1, 12]);
        p.fill([4, 1, 9, 6, 1, 11], state::LAVA);
        for z in (3..14).step_by(2) {
            for x in [0, 10] {
                p.fill([x, 3, z, x, 4, z], joined(state::IRON_BARS, &["north", "south"]));
            }
        }
        for x in (2..9).step_by(2) {
            p.fill([x, 3, 15, x, 4, 15], joined(state::IRON_BARS, &["west", "east"]));
        }
        for b in [[4, 1, 5, 6, 1, 7], [4, 2, 6, 6, 2, 7], [4, 3, 7, 6, 3, 7]] {
            walls(p, b);
        }
        for i in 0..3 {
            p.fill([4, 1 + i, 4 + i, 6, 1 + i, 4 + i], facing(state::STONE_BRICK_STAIRS, "north"));
        }
        let eyes: [bool; 12] = std::array::from_fn(|_| r.float() > 0.9);
        for (i, eye) in eyes.iter().enumerate() {
            let n = i as i32 % 3;
            let (x, z, d) = [(4 + n, 8, "north"), (4 + n, 12, "south"), (3, 9 + n, "east"), (7, 9 + n, "west")][i / 3];
            p.put(x, 3, z, with(facing(state::END_PORTAL_FRAME, d), "eye", if *eye { "true" } else { "false" }));
        }
        if eyes.iter().all(|e| *e) {
            p.fill([4, 3, 9, 6, 3, 11], state::END_PORTAL);
        }
        let nest = p.at(5, 3, 6);
        if p.w.clip.has(nest) {
            p.spawner(nest, "silverfish");
        }
    }
}
