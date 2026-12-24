//! Nether fortresses: bridges, and castles at their ends.
use crate::kit::{Frame, Pen, collision, joined, lift, oriented};
use crate::region::{Dir, EAST, HORIZONTAL, NORTH, SOUTH, WEST};
use crate::rng::Rng;
use crate::structure::{Context, Part, Piece, Plan, Site};
use crate::template::Bounds;
use gourd_data::{State, state, with};
use gourd_world::BlockPos;

const BRICKS: State = state::NETHER_BRICKS;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Room {
    Bridge,
    Crossing,
    Junction,
    Stairs,
    Throne,
    Entrance,
    Corridor,
    Right {
        chest: bool,
    },
    Left {
        chest: bool,
    },
    SteepStairs,
    Balcony,
    CorridorCrossing,
    WartRoom,
    /// The broken end of a bridge.
    End(i32),
}

/// What can follow a door: how often, how many times at most (0 for any number), whether twice in a row,
/// where the door is in it and how big it is.
struct Choice {
    id: &'static str,
    weight: i32,
    most: i32,
    again: bool,
    door: [i32; 3],
    size: [i32; 3],
}
const fn choice(id: &'static str, weight: i32, most: i32, again: bool, door: [i32; 3], size: [i32; 3]) -> Choice {
    Choice { id, weight, most, again, door, size }
}
const BRIDGES: [Choice; 6] = [
    choice("nebs", 30, 0, true, [-1, -3, 0], [5, 10, 19]),
    choice("nebcr", 10, 4, false, [-8, -3, 0], [19, 10, 19]),
    choice("nerc", 10, 4, false, [-2, 0, 0], [7, 9, 7]),
    choice("nesr", 10, 3, false, [-2, 0, 0], [7, 11, 7]),
    choice("nemt", 5, 2, false, [-2, 0, 0], [7, 8, 9]),
    choice("nece", 5, 1, false, [-5, -3, 0], [13, 14, 13]),
];
const CASTLES: [Choice; 7] = [
    choice("nesc", 25, 0, true, [-1, 0, 0], [5, 7, 5]),
    choice("nescsc", 15, 5, false, [-1, 0, 0], [5, 7, 5]),
    choice("nescrt", 5, 10, false, [-1, 0, 0], [5, 7, 5]),
    choice("nesclt", 5, 10, false, [-1, 0, 0], [5, 7, 5]),
    choice("neccs", 10, 3, true, [-1, -7, 0], [5, 14, 10]),
    choice("nectb", 7, 2, false, [-3, 0, 0], [9, 7, 9]),
    choice("necsr", 5, 2, false, [-5, -3, 0], [13, 14, 13]),
];

struct Laid {
    id: &'static str,
    bounds: Bounds,
    facing: Dir,
    room: Room,
    depth: i32,
}

struct Builder {
    rooms: Vec<Laid>,
    /// Choices for bridges and for castles, with how often they were taken.
    left: [Vec<(&'static Choice, i32)>; 2],
    last: &'static str,
    open: Vec<usize>,
}

pub struct Fortress;

impl Plan for Fortress {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (x, z) = (c.chunk.0 * 16, c.chunk.1 * 16);
        if !c.fits((x, 64, z)) {
            return None;
        }
        let b = Builder::new(r, x + 2, z + 2);
        let all = b.rooms.iter().map(|p| p.bounds).reduce(|a, b| a.join(&b))?;
        let up = lift(all, 48, 70, r);
        let piece = |l: Laid| {
            let bounds = l.bounds.shift((0, up, 0));
            Piece { kind: l.id, bounds, part: Box::new(Chamber { frame: Frame::new(bounds, l.facing), room: l.room }) }
        };
        Some(b.rooms.into_iter().map(piece).collect())
    }
}

impl Builder {
    fn new(r: &mut Rng, x: i32, z: i32) -> Self {
        let facing = HORIZONTAL[r.int(4) as usize];
        let bounds = Bounds { min: [x, 64, z], max: [x + 18, 73, z + 18] };
        let start = Laid { id: "nebcr", bounds, facing, room: Room::Crossing, depth: 0 };
        let all = |c: &'static [Choice]| c.iter().map(|c| (c, 0)).collect();
        let mut b = Self { rooms: vec![start], left: [all(&BRIDGES), all(&CASTLES)], last: "", open: vec![] };
        b.branch(r, 0);
        while !b.open.is_empty() {
            let i = b.open.remove(r.int(b.open.len() as i32) as usize);
            b.branch(r, i);
        }
        b
    }

    fn fit(&self, foot: BlockPos, door: [i32; 3], size: [i32; 3], d: Dir) -> Option<Bounds> {
        let b = oriented(foot, door, size, d);
        (b.min[1] > 10 && collision(self.rooms.iter().map(|p| &p.bounds), &b).is_none()).then_some(b)
    }

    fn pick(&mut self, r: &mut Rng, foot: BlockPos, d: Dir, castle: bool, depth: i32) -> Option<(&'static str, Bounds, Room)> {
        let left = &self.left[castle as usize];
        let total = left.iter().map(|(c, _)| c.weight).sum();
        let tries = if left.iter().any(|(c, _)| c.most > 0) && depth <= 30 { 5 } else { 0 };
        for _ in 0..tries {
            let mut n = r.int(total);
            let left = &self.left[castle as usize];
            let first = left.iter().position(|(c, _)| {
                n -= c.weight;
                n < 0
            })?;
            // what doesn't fit makes way for the next in the list
            for i in first..left.len() {
                let c = self.left[castle as usize][i].0;
                if c.id == self.last && !c.again {
                    break;
                }
                let Some(b) = self.fit(foot, c.door, c.size, d) else { continue };
                let room = match c.id {
                    "nebs" => Room::Bridge,
                    "nebcr" => Room::Crossing,
                    "nerc" => Room::Junction,
                    "nesr" => Room::Stairs,
                    "nemt" => Room::Throne,
                    "nece" => Room::Entrance,
                    "nesc" => Room::Corridor,
                    "nescsc" => Room::CorridorCrossing,
                    "nescrt" => Room::Right { chest: r.int(3) == 0 },
                    "nesclt" => Room::Left { chest: r.int(3) == 0 },
                    "neccs" => Room::SteepStairs,
                    "nectb" => Room::Balcony,
                    _ => Room::WartRoom,
                };
                self.last = c.id;
                let left = &mut self.left[castle as usize];
                left[i].1 += 1;
                if left[i].1 == c.most {
                    left.remove(i);
                }
                return Some((c.id, b, room));
            }
        }
        self.end(r, foot, d)
    }

    fn end(&self, r: &mut Rng, foot: BlockPos, d: Dir) -> Option<(&'static str, Bounds, Room)> {
        let b = self.fit(foot, [-1, -3, 0], [5, 10, 8], d)?;
        Some(("nebef", b, Room::End(r.next_int())))
    }

    fn dig(&mut self, r: &mut Rng, foot: BlockPos, d: Dir, castle: bool, depth: i32) {
        let start = self.rooms[0].bounds.min;
        if (foot.0 - start[0]).abs() > 112 || (foot.2 - start[2]).abs() > 112 {
            // thought of, but never built
            self.end(r, foot, d);
            return;
        }
        if let Some((id, bounds, room)) = self.pick(r, foot, d, castle, depth + 1) {
            self.open.push(self.rooms.len());
            self.rooms.push(Laid { id, bounds, facing: d, room, depth: depth + 1 });
        }
    }

    fn branch(&mut self, r: &mut Rng, i: usize) {
        let Laid { bounds: b, facing: d, room, depth, .. } = self.rooms[i];
        let ([x0, y0, z0], [x1, _, z1]) = (b.min, b.max);
        let ahead = |m: &mut Self, r: &mut Rng, across: i32, up: i32, castle: bool| {
            let y = y0 + up;
            let foot = match d {
                NORTH => (x0 + across, y, z0 - 1),
                SOUTH => (x0 + across, y, z1 + 1),
                WEST => (x0 - 1, y, z0 + across),
                _ => (x1 + 1, y, z0 + across),
            };
            m.dig(r, foot, d, castle, depth);
        };
        // to the west or north, or to the east or south
        let aside = |m: &mut Self, r: &mut Rng, right: bool, up: i32, along: i32, castle: bool| {
            let y = y0 + up;
            let (foot, to) = match (d == NORTH || d == SOUTH, right) {
                (true, false) => ((x0 - 1, y, z0 + along), WEST),
                (true, true) => ((x1 + 1, y, z0 + along), EAST),
                (false, false) => ((x0 + along, y, z0 - 1), NORTH),
                (false, true) => ((x0 + along, y, z1 + 1), SOUTH),
            };
            m.dig(r, foot, to, castle, depth);
        };
        let (left, right) = (false, true);
        match room {
            Room::Bridge => ahead(self, r, 1, 3, false),
            Room::Crossing => {
                ahead(self, r, 8, 3, false);
                aside(self, r, left, 3, 8, false);
                aside(self, r, right, 3, 8, false);
            }
            Room::Junction => {
                ahead(self, r, 2, 0, false);
                aside(self, r, left, 0, 2, false);
                aside(self, r, right, 0, 2, false);
            }
            Room::Stairs => aside(self, r, right, 6, 2, false),
            Room::Entrance => ahead(self, r, 5, 3, true),
            Room::Corridor | Room::SteepStairs => ahead(self, r, 1, 0, true),
            Room::Right { .. } => aside(self, r, right, 0, 1, true),
            Room::Left { .. } => aside(self, r, left, 0, 1, true),
            Room::CorridorCrossing => {
                ahead(self, r, 1, 0, true);
                aside(self, r, left, 0, 1, true);
                aside(self, r, right, 0, 1, true);
            }
            Room::Balcony => {
                let along = if d == WEST || d == NORTH { 5 } else { 1 };
                for side in [left, right] {
                    let castle = r.int(8) > 0;
                    aside(self, r, side, 0, along, castle);
                }
            }
            Room::WartRoom => {
                ahead(self, r, 5, 3, true);
                ahead(self, r, 5, 11, true);
            }
            Room::Throne | Room::End(_) => {}
        }
    }
}

struct Chamber {
    frame: Frame,
    room: Room,
}

fn fence(sides: &[&str]) -> State {
    joined(state::NETHER_BRICK_FENCE, sides)
}

impl Pen<'_, '_> {
    fn bricks(&mut self, boxes: &[[i32; 6]]) {
        boxes.iter().for_each(|b| self.fill(*b, BRICKS));
    }
    fn empty(&mut self, b: [i32; 6]) {
        self.fill(b, state::AIR);
    }
    /// Pillars below an area: from x and z to x and z.
    fn legs(&mut self, [x0, z0, x1, z1]: [i32; 4]) {
        for x in x0..=x1 {
            for z in z0..=z1 {
                self.pillar(x, -1, z, BRICKS);
            }
        }
    }
    fn windows(&mut self, boxes: &[[i32; 6]], sides: &[&str]) {
        boxes.iter().for_each(|b| self.fill(*b, fence(sides)));
    }
    /// A closed corridor, still without walls.
    fn passage(&mut self) {
        self.bricks(&[[0, 0, 0, 4, 1, 4], [0, 6, 0, 4, 6, 4]]);
        self.empty([0, 2, 0, 4, 5, 4]);
        self.legs([0, 0, 4, 4]);
    }
    /// A hall with battlements on legs in four directions.
    fn hall(&mut self) {
        self.bricks(&[[0, 3, 0, 12, 4, 12]]);
        self.empty([0, 5, 0, 12, 13, 12]);
        self.bricks(&[
            [0, 5, 0, 1, 12, 12],
            [11, 5, 0, 12, 12, 12],
            [2, 5, 11, 4, 12, 12],
            [8, 5, 11, 10, 12, 12],
            [5, 9, 11, 7, 12, 12],
            [2, 5, 0, 4, 12, 1],
            [8, 5, 0, 10, 12, 1],
            [5, 9, 0, 7, 12, 1],
            [2, 11, 2, 10, 12, 10],
        ]);
        let (we, ns) = (fence(&["west", "east"]), fence(&["north", "south"]));
        for end in [0, 12] {
            self.fill([1, 13, end, 11, 13, end], we);
            self.fill([end, 13, 1, end, 13, 11], ns);
            for i in (1..12).step_by(2) {
                self.fill([i, 10, end, i, 11, end], we);
                self.fill([end, 10, i, end, 11, i], ns);
                self.put(i, 13, end, BRICKS);
                self.put(end, 13, i, BRICKS);
            }
        }
        for (x, z, sides) in [(0, 0, ["north", "east"]), (0, 12, ["south", "east"]), (12, 12, ["south", "west"]), (12, 0, ["north", "west"])] {
            self.put(x, 13, z, fence(&sides));
        }
        for z in (3..10).step_by(2) {
            self.windows(&[[1, 7, z, 1, 8, z]], &["north", "south", "west"]);
            self.windows(&[[11, 7, z, 11, 8, z]], &["north", "south", "east"]);
        }
        self.bricks(&[[4, 2, 0, 8, 2, 12], [0, 2, 4, 12, 2, 8], [4, 0, 0, 8, 1, 3], [4, 0, 9, 8, 1, 12], [0, 0, 4, 3, 1, 8], [9, 0, 4, 12, 1, 8]]);
        for area in [[4, 0, 8, 2], [4, 10, 8, 12], [0, 4, 2, 8], [10, 4, 12, 8]] {
            self.legs(area);
        }
    }
}

impl Part for Chamber {
    fn build(&self, w: &mut Site, r: &mut Rng) {
        let p = &mut Pen::new(w, self.frame);
        let (ns, we) = (["north", "south"], ["west", "east"]);
        match self.room {
            Room::Bridge => {
                p.bricks(&[[0, 3, 0, 4, 4, 18]]);
                p.empty([1, 5, 0, 3, 7, 18]);
                p.bricks(&[[0, 5, 0, 0, 5, 18], [4, 5, 0, 4, 5, 18]]);
                p.bricks(&[[0, 2, 0, 4, 2, 5], [0, 2, 13, 4, 2, 18], [0, 0, 0, 4, 1, 3], [0, 0, 15, 4, 1, 18]]);
                p.legs([0, 0, 4, 2]);
                p.legs([0, 16, 4, 18]);
                for (x, side) in [(0, "east"), (4, "west")] {
                    let posts = [[x, 1, 1, x, 4, 1], [x, 3, 4, x, 4, 4], [x, 3, 14, x, 4, 14], [x, 1, 17, x, 4, 17]];
                    p.windows(&posts, &["north", "south", side]);
                }
            }
            Room::Crossing => {
                p.bricks(&[[7, 3, 0, 11, 4, 18], [0, 3, 7, 18, 4, 11]]);
                p.empty([8, 5, 0, 10, 7, 18]);
                p.empty([0, 5, 8, 18, 7, 10]);
                for at in [7, 11] {
                    p.bricks(&[[at, 5, 0, at, 5, 7], [at, 5, 11, at, 5, 18], [0, 5, at, 7, 5, at], [11, 5, at, 18, 5, at]]);
                }
                p.bricks(&[
                    [7, 2, 0, 11, 2, 5],
                    [7, 2, 13, 11, 2, 18],
                    [7, 0, 0, 11, 1, 3],
                    [7, 0, 15, 11, 1, 18],
                    [0, 2, 7, 5, 2, 11],
                    [13, 2, 7, 18, 2, 11],
                    [0, 0, 7, 3, 1, 11],
                    [15, 0, 7, 18, 1, 11],
                ]);
                for area in [[7, 0, 11, 2], [7, 16, 11, 18], [0, 7, 2, 11], [16, 7, 18, 11]] {
                    p.legs(area);
                }
            }
            Room::Junction => {
                p.bricks(&[[0, 0, 0, 6, 1, 6]]);
                p.empty([0, 2, 0, 6, 7, 6]);
                for z in [0, 6] {
                    p.bricks(&[[0, 2, z, 1, 6, z], [5, 2, z, 6, 6, z], [2, 6, z, 4, 6, z]]);
                    p.windows(&[[2, 5, z, 4, 5, z]], &we);
                }
                for x in [0, 6] {
                    p.bricks(&[[x, 2, 0, x, 6, 1], [x, 2, 5, x, 6, 6], [x, 6, 2, x, 6, 4]]);
                    p.windows(&[[x, 5, 2, x, 5, 4]], &ns);
                }
                p.legs([0, 0, 6, 6]);
            }
            Room::Stairs => {
                p.bricks(&[[0, 0, 0, 6, 1, 6]]);
                p.empty([0, 2, 0, 6, 10, 6]);
                p.bricks(&[[0, 2, 0, 1, 8, 0], [5, 2, 0, 6, 8, 0], [0, 2, 1, 0, 8, 6], [6, 2, 1, 6, 8, 6], [1, 2, 6, 5, 8, 6]]);
                p.windows(&[[0, 3, 2, 0, 5, 4], [6, 3, 2, 6, 5, 2], [6, 3, 4, 6, 5, 4]], &ns);
                for x in 1..=5 {
                    p.bricks(&[[x, 2, 5, x, 7 - x, 5]]);
                }
                p.bricks(&[[1, 7, 1, 5, 7, 4], [2, 6, 0, 4, 8, 0]]);
                p.empty([6, 8, 2, 6, 8, 4]);
                p.windows(&[[2, 5, 0, 4, 5, 0]], &we);
                p.legs([0, 0, 6, 6]);
            }
            Room::Throne => {
                p.empty([0, 2, 0, 6, 7, 7]);
                p.bricks(&[
                    [1, 0, 0, 5, 1, 7],
                    [1, 2, 1, 5, 2, 7],
                    [1, 3, 2, 5, 3, 7],
                    [1, 4, 3, 5, 4, 7],
                    [1, 2, 0, 1, 4, 2],
                    [5, 2, 0, 5, 4, 2],
                    [1, 5, 2, 1, 5, 3],
                    [5, 5, 2, 5, 5, 3],
                    [0, 5, 3, 0, 5, 8],
                    [6, 5, 3, 6, 5, 8],
                    [1, 5, 8, 5, 5, 8],
                ]);
                p.windows(&[[0, 6, 4, 0, 6, 7], [6, 6, 4, 6, 6, 7]], &ns);
                p.windows(&[[1, 6, 8, 5, 6, 8], [2, 7, 8, 4, 7, 8], [3, 8, 8, 3, 8, 8]], &we);
                for (x, y, z, sides) in [
                    (1, 6, 3, &["west"][..]),
                    (5, 6, 3, &["east"]),
                    (0, 6, 3, &["east", "north"]),
                    (6, 6, 3, &["west", "north"]),
                    (0, 6, 8, &["east", "south"]),
                    (6, 6, 8, &["west", "south"]),
                    (1, 7, 8, &["east"]),
                    (5, 7, 8, &["west"]),
                    (2, 8, 8, &["east"]),
                    (4, 8, 8, &["west"]),
                ] {
                    p.put(x, y, z, fence(sides));
                }
                let nest = p.at(3, 5, 5);
                if p.w.clip.has(nest) {
                    p.spawner(nest, "blaze");
                }
                p.legs([0, 0, 6, 6]);
            }
            Room::Entrance => {
                p.hall();
                p.windows(&[[5, 8, 0, 7, 8, 0]], &[]);
                p.bricks(&[[5, 5, 5, 7, 5, 7], [6, 0, 6, 6, 0, 6]]);
                p.empty([6, 1, 6, 6, 4, 6]);
                p.put(6, 5, 6, state::LAVA);
            }
            Room::Corridor => {
                p.passage();
                for x in [0, 4] {
                    p.bricks(&[[x, 2, 0, x, 5, 4]]);
                    p.windows(&[[x, 3, 1, x, 4, 1], [x, 3, 3, x, 4, 3]], &ns);
                }
            }
            Room::CorridorCrossing => {
                p.passage();
                for (x, z) in [(0, 0), (4, 0), (0, 4), (4, 4)] {
                    p.bricks(&[[x, 2, z, x, 5, z]]);
                }
            }
            Room::Right { chest } | Room::Left { chest } => {
                // closed on the outside of the bend
                let (wall, other) = if matches!(self.room, Room::Right { .. }) { (0, 4) } else { (4, 0) };
                p.passage();
                p.bricks(&[[wall, 2, 0, wall, 5, 4], [other, 2, 0, other, 5, 0], [0, 2, 4, 4, 5, 4]]);
                p.windows(&[[wall, 3, 1, wall, 4, 1], [wall, 3, 3, wall, 4, 3]], &ns);
                p.windows(&[[1, 3, 4, 1, 4, 4], [3, 3, 4, 3, 4, 4]], &we);
                if chest {
                    p.chest((wall - 1).abs(), 2, 3, r, "chests/nether_bridge");
                }
            }
            Room::SteepStairs => {
                for z in 0..10 {
                    let floor = (7 - z).max(1);
                    let roof = (14 - z).max(floor + 5).min(13);
                    p.bricks(&[[0, 0, z, 4, floor, z], [0, roof, z, 4, roof, z]]);
                    p.empty([1, floor + 1, z, 3, roof - 1, z]);
                    if z <= 6 {
                        p.fill([1, floor + 1, z, 3, floor + 1, z], with(state::NETHER_BRICK_STAIRS, "facing", "south"));
                    }
                    for x in [0, 4] {
                        p.bricks(&[[x, floor + 1, z, x, roof - 1, z]]);
                        if z % 2 == 0 {
                            p.windows(&[[x, floor + 2, z, x, floor + 3, z]], &ns);
                        }
                    }
                }
                p.legs([0, 0, 4, 9]);
            }
            Room::Balcony => {
                p.bricks(&[[0, 0, 0, 8, 1, 8]]);
                p.empty([0, 2, 0, 8, 5, 8]);
                p.bricks(&[[0, 6, 0, 8, 6, 5], [0, 2, 0, 2, 5, 0], [6, 2, 0, 8, 5, 0], [0, 2, 4, 8, 2, 8]]);
                for (door, side, window) in [(1, 0, 1), (6, 8, 7)] {
                    p.windows(&[[window, 3, 0, window, 4, 0]], &we);
                    p.empty([door, 1, 4, door + 1, 2, 4]);
                    p.windows(&[[side, 3, 6, side, 3, 7]], &ns);
                    p.bricks(&[[side, 3, 4, side, 5, 5], [door, 3, 5, door + 1, 5, 5]]);
                    p.windows(&[[window, 4, 5, window, 5, 5]], &we);
                }
                p.windows(&[[1, 3, 8, 7, 3, 8]], &we);
                p.put(0, 3, 8, fence(&["east", "south"]));
                p.put(8, 3, 8, fence(&["west", "south"]));
                p.legs([0, 0, 8, 5]);
            }
            Room::WartRoom => {
                p.hall();
                let stairs = |d| with(state::NETHER_BRICK_STAIRS, "facing", d);
                for i in 0..=6 {
                    let z = i + 4;
                    p.fill([5, 5 + i, z, 7, 5 + i, z], stairs("north"));
                    if (5..=10).contains(&z) {
                        p.bricks(&[[5, if z < 9 { 5 } else { 8 }, z, 7, i + 4, z]]);
                    }
                    if i >= 1 {
                        p.empty([5, 6 + i, z, 7, 9 + i, z]);
                    }
                }
                p.fill([5, 12, 11, 7, 12, 11], stairs("north"));
                p.windows(&[[5, 6, 7, 5, 7, 7]], &["north", "south", "east"]);
                p.windows(&[[7, 6, 7, 7, 7, 7]], &["north", "south", "west"]);
                p.empty([5, 13, 12, 7, 13, 12]);
                // the two beds
                p.bricks(&[[2, 5, 2, 3, 5, 3], [2, 5, 9, 3, 5, 10], [2, 5, 4, 2, 5, 8]]);
                p.bricks(&[[9, 5, 2, 10, 5, 3], [9, 5, 9, 10, 5, 10], [10, 5, 4, 10, 5, 8]]);
                for (x, d, bed) in [(4, "west", 3), (8, "east", 8)] {
                    p.fill([x, 5, 2, x, 5, 3], stairs(d));
                    p.fill([x, 5, 9, x, 5, 10], stairs(d));
                    p.fill([bed, 4, 4, bed + 1, 4, 8], state::SOUL_SAND);
                    p.fill([bed, 5, 4, bed + 1, 5, 8], state::NETHER_WART);
                }
            }
            Room::End(seed) => {
                let mut own = Rng::legacy(seed as i64);
                for x in 0..=4 {
                    for y in 3..=4 {
                        p.bricks(&[[x, y, 0, x, y, own.int(8)]]);
                    }
                }
                for x in [0, 4] {
                    p.bricks(&[[x, 5, 0, x, 5, own.int(8)]]);
                }
                for x in 0..=4 {
                    p.bricks(&[[x, 2, 0, x, 2, own.int(5)]]);
                }
                for x in 0..=4 {
                    for y in 0..=1 {
                        p.bricks(&[[x, y, 0, x, y, own.int(3)]]);
                    }
                }
            }
        }
    }
}
