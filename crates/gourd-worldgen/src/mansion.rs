//! Woodland mansions: a plan of corridors and rooms on a grid of 8 blocks, on three floors.
use crate::kit::{Frame, Pen, liquid, resident};
use crate::region::{Dir, EAST, HORIZONTAL, NORTH, SOUTH, STEP, UP, WEST, add, clockwise, dir_of};
use crate::rng::Rng;
use crate::ruins::{Prefab, get, skip};
use crate::structure::{Context, Piece, Plan, Site};
use crate::template::{Flip, Place, Pose, Process, Turn, turn, turn_dir};
use gourd_data::{flag, info, state, with};
use gourd_world::BlockPos;
use std::sync::Arc;

pub struct Mansion {
    steps: Arc<Vec<Process>>,
}

impl Mansion {
    pub fn new() -> Self {
        Self { steps: Arc::new(vec![skip(false)]) }
    }
}

impl Plan for Mansion {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (x, z) = (c.chunk.0 * 16 + 7, c.chunk.1 * 16 + 7);
        let turns = r.int(4);
        let y = c.lowest(x, z, [[5, 5], [-5, 5], [-5, -5], [5, -5]][turns as usize]);
        if y < 60 || !c.fits((x, y, z)) {
            return None;
        }
        let floors = Floors::new(r);
        let mut b = Builder { origin: (x, y, z), turn: turns, out: vec![] };
        b.build(&floors, r);
        let piece = |(name, pose): (String, Pose)| {
            let mut part =
                Prefab::new(get(format!("woodland_mansion/{name}"))?, pose, &self.steps).mark(move |w, r, p, name| furnish(w, r, p, name, pose.turn));
            part.mobs = false;
            Some(part.piece("wmp"))
        };
        b.out.into_iter().map(piece).collect()
    }
    /// Pillars under everything that hangs over the ground.
    fn finish(&self, pieces: &[Piece], w: &mut Site, _: &mut Rng) {
        let Some(all) = pieces.iter().map(|p| p.bounds).reduce(|a, b| a.join(&b)) else { return };
        let bottom = all.min[1];
        for x in w.clip.min[0]..=w.clip.max[0] {
            for z in w.clip.min[2]..=w.clip.max[2] {
                let p = (x, bottom, z);
                if info(w.get(p)).is(flag::AIR) || !pieces.iter().any(|b| b.bounds.has(p)) {
                    continue;
                }
                for y in (w.clip.min[1] + 1..bottom).rev() {
                    let s = w.get((x, y, z));
                    if !info(s).is(flag::AIR) && !liquid(s) {
                        break;
                    }
                    w.set((x, y, z), state::COBBLESTONE);
                }
            }
        }
    }
}

fn furnish(w: &mut Site, r: &mut Rng, p: BlockPos, name: &str, turns: Turn) {
    if let Some(side) = name.strip_prefix("Chest") {
        let facing = dir_of(&side.to_lowercase()).map_or(NORTH, |d| turn_dir(d, turns));
        let chest = with(state::CHEST, "facing", crate::region::NAMES[facing]);
        let f = Frame::plain(w.clip);
        Pen::new(w, f).chest_at(p, r, "chests/woodland_mansion", Some(chest));
        return;
    }
    let (kind, count) = match name {
        "Mage" => ("evoker", 1),
        "Warrior" => ("vindicator", 1),
        "Group of Allays" => ("allay", 1 + w.t.region_random((p.0 >> 4, p.2 >> 4)).int(3)),
        _ => return,
    };
    (0..count).for_each(|_| w.add_mob(p, resident(kind, p)));
    w.set(p, state::AIR);
}

const SIZE: i32 = 11;

/// What is where on a floor.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Cell {
    Clear,
    Corridor,
    Room,
    Start,
    Blocked,
}

#[derive(Clone)]
struct Grid<T>([[T; SIZE as usize]; SIZE as usize], T);

impl<T: Copy + PartialEq> Grid<T> {
    fn get(&self, x: i32, y: i32) -> T {
        if (0..SIZE).contains(&x) && (0..SIZE).contains(&y) { self.0[y as usize][x as usize] } else { self.1 }
    }
    fn set(&mut self, x: i32, y: i32, v: T) {
        if (0..SIZE).contains(&x) && (0..SIZE).contains(&y) {
            self.0[y as usize][x as usize] = v;
        }
    }
    fn fill(&mut self, [x0, y0, x1, y1]: [i32; 4], v: T) {
        (y0..=y1).for_each(|y| (x0..=x1).for_each(|x| self.set(x, y, v)));
    }
}

fn cells() -> impl Iterator<Item = (i32, i32)> {
    (0..SIZE * SIZE).map(|i| (i % SIZE, i / SIZE))
}
fn walk(x: i32, y: i32, d: Dir, n: i32) -> (i32, i32) {
    (x + STEP[d].0 * n, y + STEP[d].2 * n)
}

impl Grid<Cell> {
    fn house(&self, x: i32, y: i32) -> bool {
        matches!(self.get(x, y), Cell::Corridor | Cell::Room | Cell::Start)
    }
    fn house_at(&self, x: i32, y: i32, d: Dir) -> bool {
        let (x, y) = walk(x, y, d, 1);
        self.house(x, y)
    }
    /// Digs a corridor that turns now and then, with rooms on its sides.
    fn dig(&mut self, x: i32, y: i32, d: Dir, depth: i32, r: &mut Rng) {
        if depth <= 0 {
            return;
        }
        let claim = |g: &mut Self, (x, y): (i32, i32), v: Cell| {
            if g.get(x, y) == Cell::Clear {
                g.set(x, y, v);
            }
        };
        self.set(x, y, Cell::Corridor);
        let ahead = walk(x, y, d, 1);
        claim(self, ahead, Cell::Corridor);
        for _ in 0..8 {
            let next = [SOUTH, WEST, NORTH, EAST][r.int(4) as usize];
            if next == d ^ 1 || next == EAST && r.bool() {
                continue;
            }
            let (one, two) = (walk(ahead.0, ahead.1, next, 1), walk(ahead.0, ahead.1, next, 2));
            if self.get(one.0, one.1) == Cell::Clear && self.get(two.0, two.1) == Cell::Clear {
                self.dig(one.0, one.1, next, depth - 1, r);
                break;
            }
        }
        let sides = [clockwise(d), clockwise(d) ^ 1];
        let near = sides.map(|s| walk(x, y, s, 1)).into_iter().chain(sides.map(|s| walk(ahead.0, ahead.1, s, 1)));
        let far = std::iter::once(walk(x, y, d, 2)).chain(sides.map(|s| walk(x, y, s, 2)));
        near.chain(far).for_each(|p| claim(self, p, Cell::Room));
    }
    /// Fills dents in the outline with rooms.
    fn smooth(&mut self) {
        loop {
            let mut changed = false;
            for (x, y) in cells() {
                if self.get(x, y) != Cell::Clear {
                    continue;
                }
                let beside = HORIZONTAL.iter().filter(|d| self.house_at(x, y, **d)).count();
                let corners = [(1, 1), (-1, 1), (1, -1), (-1, -1)].iter().filter(|(dx, dy)| self.house(x + dx, y + dy)).count();
                if beside >= 3 || beside == 2 && corners <= 1 {
                    self.set(x, y, Cell::Room);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }
    fn touches_corridor(&self, (x, y): (i32, i32)) -> bool {
        HORIZONTAL.iter().any(|d| {
            let (x, y) = walk(x, y, *d, 1);
            self.get(x, y) == Cell::Corridor
        })
    }
}

/// The part of a room in a cell.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Room {
    /// 0 outside of rooms.
    id: i32,
    /// How many cells it has.
    size: i32,
    /// The cell that decides what the room looks like, and whether a corridor is next to it.
    origin: bool,
    door: bool,
    stairs: bool,
    /// Carpets of corridors continue here.
    corridor: bool,
}

/// Outside of the grid nothing is free.
const OUTSIDE: Room = Room { id: 5, size: 0, origin: false, door: false, stairs: false, corridor: false };

struct Floors {
    base: Grid<Cell>,
    third: Grid<Cell>,
    rooms: [Grid<Room>; 3],
}

impl Floors {
    fn new(r: &mut Rng) -> Self {
        // the entrance is at 7, 4
        let mut base = Grid([[Cell::Clear; SIZE as usize]; SIZE as usize], Cell::Blocked);
        for (area, v) in [
            ([7, 4, 8, 5], Cell::Start),
            ([6, 4, 6, 5], Cell::Room),
            ([9, 2, 10, 7], Cell::Blocked),
            ([8, 2, 8, 3], Cell::Corridor),
            ([8, 6, 8, 7], Cell::Corridor),
            ([6, 3, 6, 3], Cell::Corridor),
            ([6, 6, 6, 6], Cell::Corridor),
            ([0, 0, 11, 1], Cell::Blocked),
            ([0, 9, 11, 11], Cell::Blocked),
        ] {
            base.fill(area, v);
        }
        for (x, y, depth) in [(7, 2, 6), (7, 7, 6), (5, 3, 3), (5, 6, 3)] {
            base.dig(x, y, WEST, depth, r);
        }
        base.smooth();
        let empty = Grid([[Room::default(); SIZE as usize]; SIZE as usize], OUTSIDE);
        let mut rooms = [empty.clone(), empty.clone(), empty];
        for floor in &mut rooms[..2] {
            floor.furnish(&base, r);
        }
        for floor in &mut rooms[..2] {
            floor.fill([8, 4, 8, 5], Room { corridor: true, ..Room::default() });
        }
        let third = Self::third(&base, &mut rooms, r);
        rooms[2].furnish(&third, r);
        Self { base, third, rooms }
    }
    /// The third floor starts at stairs from a room of the second.
    fn third(base: &Grid<Cell>, rooms: &mut [Grid<Room>; 3], r: &mut Rng) -> Grid<Cell> {
        let blocked = Grid([[Cell::Blocked; SIZE as usize]; SIZE as usize], Cell::Blocked);
        let mut third = Grid([[Cell::Clear; SIZE as usize]; SIZE as usize], Cell::Blocked);
        let options: Vec<_> = cells().filter(|(x, y)| (rooms[1].get(*x, *y).size, rooms[1].get(*x, *y).door) == (2, true)).collect();
        if options.is_empty() {
            return blocked;
        }
        let (x, y) = options[r.int(options.len() as i32) as usize];
        let room = rooms[1].get(x, y);
        rooms[1].set(x, y, Room { stairs: true, ..room });
        let Some(d) = rooms[1].other_half(x, y) else { return blocked };
        let end = walk(x, y, d, 1);
        for (cx, cy) in cells() {
            if !base.house(cx, cy) {
                third.set(cx, cy, Cell::Blocked);
            }
        }
        third.set(x, y, Cell::Start);
        third.set(end.0, end.1, Cell::Start);
        rooms[2].set(end.0, end.1, Room { corridor: true, ..Room::default() });
        let ways: Vec<Dir> = HORIZONTAL
            .into_iter()
            .filter(|d| {
                let (x, y) = walk(end.0, end.1, *d, 1);
                third.get(x, y) == Cell::Clear
            })
            .collect();
        if ways.is_empty() {
            rooms[1].set(x, y, room);
            return blocked;
        }
        let d = ways[r.int(ways.len() as i32) as usize];
        let (x, y) = walk(end.0, end.1, d, 1);
        third.dig(x, y, d, 4, r);
        third.smooth();
        third
    }
}

impl Grid<Room> {
    fn free(&self, x: i32, y: i32) -> bool {
        self.get(x, y) == Room::default()
    }
    /// Which way the other half of a room of two cells is.
    fn other_half(&self, x: i32, y: i32) -> Option<Dir> {
        let id = self.get(x, y).id;
        HORIZONTAL.into_iter().find(|d| {
            let (x, y) = walk(x, y, *d, 1);
            self.get(x, y).id == id
        })
    }
    /// Joins cells into rooms of one, two or four.
    fn furnish(&mut self, plan: &Grid<Cell>, r: &mut Rng) {
        let mut spots: Vec<_> = cells().filter(|(x, y)| plan.get(*x, *y) == Cell::Room).collect();
        r.shuffle(&mut spots);
        // how a room can extend, the first that fits is taken
        const SHAPES: [[i32; 2]; 7] = [[1, 1], [-1, 1], [-1, -1], [1, 0], [0, 1], [-1, 0], [0, -1]];
        let mut id = 10;
        for (x, y) in spots {
            if !self.free(x, y) {
                continue;
            }
            let open = |x: i32, y: i32| self.free(x, y) && plan.get(x, y) == Cell::Room;
            let [dx, dy] = SHAPES.into_iter().find(|[dx, dy]| open(x + dx, y) && open(x, y + dy) && open(x + dx, y + dy)).unwrap_or([0, 0]);
            let (xs, ys) = ([x.min(x + dx), x.max(x + dx)], [y.min(y + dy), y.max(y + dy)]);
            let size = (1 + dx.abs()) * (1 + dy.abs());
            // the door goes to a corner that touches a corridor
            let (i, j) = (!r.bool() as usize, !r.bool() as usize);
            let corners = [(i, j), (1 - i, 1 - j), (1 - i, j), (i, 1 - j)].map(|(i, j)| (xs[i], ys[j]));
            let door = corners.into_iter().find(|c| plan.touches_corridor(*c));
            let origin = door.unwrap_or((xs[0], ys[0]));
            for y in ys[0]..=ys[1] {
                for x in xs[0]..=xs[1] {
                    let origin = (x, y) == origin;
                    self.set(x, y, Room { id, size, origin, door: origin && door.is_some(), stairs: false, corridor: false });
                }
            }
            id += 1;
        }
    }
}

struct Builder {
    origin: BlockPos,
    turn: Turn,
    out: Vec<(String, Pose)>,
}

/// Walks around the house while building its walls.
struct Mason {
    at: BlockPos,
    turn: Turn,
    wall: &'static str,
}

impl Mason {
    fn step(&mut self, east: i32, south: i32) {
        let p = turn((east, 0, south), self.turn);
        self.at = add(self.at, p.0, 0, p.2);
    }
}

impl Builder {
    /// Adds a piece; positions count from the entrance to the east and south, before the whole house is turned.
    fn add(&mut self, name: &str, p: BlockPos, turns: Turn, flip: Flip) {
        let q = turn(p, self.turn);
        let pose = Pose { flip, ..Pose::new(add(self.origin, q.0, q.1, q.2), (self.turn + turns) & 3) };
        self.out.push((name.into(), pose));
    }
    fn build(&mut self, f: &Floors, r: &mut Rng) {
        self.add("entrance", (-9, 0, 0), 0, Flip::None);
        let mut first = Mason { at: (0, 0, 16), turn: 0, wall: "wall_flat" };
        let mut second = Mason { at: (0, 8, 16), turn: 0, wall: "wall_window" };
        self.walls(&mut first, &f.base, (8, 5), (8, 4));
        self.walls(&mut second, &f.base, (8, 5), (8, 4));
        let top = cells().map(|(x, y)| (SIZE - 1 - x, y)).find(|(x, y)| f.third.house(*x, *y));
        if let Some((x, y)) = top {
            let mut third = Mason { at: add(first.at, (x - 8) * 8, 19, 8 + (y - 5) * 8), turn: first.turn, wall: "wall_window" };
            self.wall(&mut third);
            self.walls(&mut third, &f.third, (x, y), (x, y));
        }
        self.roof(16, &f.base, Some(&f.third));
        self.roof(27, &f.third, None);
        for (floor, y) in [0, 8, 19].into_iter().enumerate() {
            let plan = if floor == 2 { &f.third } else { &f.base };
            self.carpets(plan, &f.rooms[floor], floor, y);
            self.rooms(plan, &f.rooms[floor], floor, y, r);
        }
    }
    fn wall(&mut self, m: &mut Mason) {
        let p = turn((7, 0, 0), m.turn);
        self.add(m.wall, add(m.at, p.0, 0, p.2), m.turn, Flip::None);
        m.step(0, 8);
    }
    fn walls(&mut self, m: &mut Mason, plan: &Grid<Cell>, start: (i32, i32), end: (i32, i32)) {
        let ((mut x, mut y), mut d) = (start, SOUTH);
        loop {
            let ahead = walk(x, y, d, 1);
            let left = walk(ahead.0, ahead.1, clockwise(d) ^ 1, 1);
            let mut straight = true;
            if !plan.house(ahead.0, ahead.1) {
                m.step(0, -1);
                self.add("wall_corner", m.at, m.turn, Flip::None);
                m.step(6, -7);
                m.turn = (m.turn + 1) & 3;
                d = clockwise(d);
            } else {
                (x, y) = ahead;
                if plan.house(left.0, left.1) {
                    m.step(8, 6);
                    m.turn = (m.turn + 3) & 3;
                    d = clockwise(d) ^ 1;
                    straight = false;
                }
            }
            let done = (x, y) == end && d == SOUTH;
            if !done && straight {
                self.wall(m);
            }
            if done {
                return;
            }
        }
    }
    fn roof(&mut self, y: i32, plan: &Grid<Cell>, above: Option<&Grid<Cell>>) {
        let house = |cx: i32, cy: i32| plan.house(cx, cy);
        let covered = |cx: i32, cy: i32| above.is_some_and(|a| a.house(cx, cy));
        let at = |cx: i32, cy: i32, e: i32, s: i32| ((cx - 8) * 8 + e, y, 8 + (cy - 5) * 8 + s);
        for (cx, cy) in cells().filter(|(x, y)| house(*x, *y) && !covered(*x, *y)) {
            self.add("roof", add(at(cx, cy, 0, 0), 0, 3, 0), 0, Flip::None);
            for (d, e, s, t) in [(EAST, 6, 0, 0), (WEST, 0, 7, 2), (NORTH, -1, 0, 3), (SOUTH, 6, 6, 1)] {
                if !plan.house_at(cx, cy, d) {
                    self.add("roof_front", at(cx, cy, e, s), t, Flip::None);
                }
            }
        }
        for (cx, cy) in cells().filter(|(x, y)| house(*x, *y) && covered(*x, *y)) {
            let open = |d: Dir| !plan.house_at(cx, cy, d);
            for (d, e, s, t) in [(EAST, 7, 0, 0), (WEST, -1, 6, 2), (NORTH, 0, -1, 3), (SOUTH, 6, 7, 1)] {
                if open(d) {
                    self.add("small_wall", at(cx, cy, e, s), t, Flip::None);
                }
            }
            for (d, d2, e, s, t) in [(EAST, NORTH, 7, -2, 0), (EAST, SOUTH, 8, 7, 1), (WEST, NORTH, -2, -1, 3), (WEST, SOUTH, -1, 8, 2)] {
                if open(d) && open(d2) {
                    self.add("small_wall_corner", at(cx, cy, e, s), t, Flip::None);
                }
            }
        }
        for (cx, cy) in cells().filter(|(x, y)| house(*x, *y) && !covered(*x, *y)) {
            // sides, then place and turn of an outer and of an inner corner
            for (d, d2, [e, s, t], [ie, is, it]) in [
                (EAST, SOUTH, [6, 6, 0], [6, 5, 0]),
                (EAST, NORTH, [6, 0, 3], [9, -2, 1]),
                (WEST, SOUTH, [0, 6, 1], [-3, 8, 3]),
                (WEST, NORTH, [0, 0, 2], [0, 1, 2]),
            ] {
                if plan.house_at(cx, cy, d) {
                    continue;
                }
                if !plan.house_at(cx, cy, d2) {
                    self.add("roof_corner", at(cx, cy, e, s), t, Flip::None);
                } else if house(cx + STEP[d].0, cy + STEP[d2].2) {
                    self.add("roof_inner_corner", at(cx, cy, ie, is), it, Flip::None);
                }
            }
        }
    }
    fn carpets(&mut self, plan: &Grid<Cell>, rooms: &Grid<Room>, floor: usize, y: i32) {
        let n = if floor == 0 { 1 } else { 2 };
        for (cx, cy) in cells().filter(|(x, y)| plan.get(*x, *y) == Cell::Corridor) {
            let at = ((cx - 8) * 8, y, 8 + (cy - 5) * 8);
            self.add("corridor_floor", at, 0, Flip::None);
            for (d, name, (e, up, s)) in [
                (NORTH, "carpet_north".to_string(), (1, 1, 0)),
                (EAST, "carpet_east".to_string(), (5, 1, 1)),
                (SOUTH, format!("carpet_south_{n}"), (-1, 0, 5)),
                (WEST, format!("carpet_west_{n}"), (-1, 0, -1)),
            ] {
                let (x, y) = walk(cx, cy, d, 1);
                if plan.get(x, y) == Cell::Corridor || rooms.get(x, y).corridor {
                    self.add(&name, add(at, e, up, s), 0, Flip::None);
                }
            }
        }
    }
    fn rooms(&mut self, plan: &Grid<Cell>, rooms: &Grid<Room>, floor: usize, y: i32, r: &mut Rng) {
        let n = if floor == 0 { 1 } else { 2 };
        let corridor = |x: i32, y: i32, d: Dir| {
            let (x, y) = walk(x, y, d, 1);
            plan.get(x, y) == Cell::Corridor
        };
        for (cx, cy) in cells() {
            let cell = plan.get(cx, cy);
            let start = floor == 2 && cell == Cell::Start;
            if cell != Cell::Room && !start {
                continue;
            }
            let room = rooms.get(cx, cy);
            let landing = start && room.corridor;
            let doors: Vec<Dir> = HORIZONTAL.into_iter().filter(|d| room.door && corridor(cx, cy, *d)).collect();
            let door = if !doors.is_empty() {
                Some(doors[r.int(doors.len() as i32) as usize])
            } else {
                // a secret room without a door
                room.origin.then_some(UP)
            };
            let at = ((cx - 8) * 8 - 1, y, 8 + (cy - 5) * 8);
            let other = |d: Dir| {
                let (x, y) = walk(cx, cy, d, 1);
                plan.house(x, y) && rooms.get(x, y).id != room.id
            };
            for (d, needed, e, s, t) in [
                (WEST, other(WEST), 0, 0, 0),
                (EAST, corridor(cx, cy, EAST) && !landing, 8, 0, 0),
                (SOUTH, other(SOUTH), 7, 7, 1),
                (NORTH, corridor(cx, cy, NORTH) && !landing, 7, -1, 1),
            ] {
                if needed {
                    let kind = if door == Some(d) { "door" } else { "wall" };
                    self.add(&format!("indoors_{kind}_{n}"), add(at, e, 0, s), t, Flip::None);
                }
            }
            let found = match (room.size, door) {
                (1, _) => Some(small_room(door, floor, r)),
                (2, Some(door)) => rooms.other_half(cx, cy).and_then(|d| double_room(door, d, floor, room.stairs, r)),
                (4, Some(door)) => {
                    let side = |d: Dir| {
                        let (x, y) = walk(cx, cy, d, 1);
                        rooms.get(x, y).id == room.id
                    };
                    let d = if door != UP && side(clockwise(door)) { clockwise(door) } else { clockwise(door.max(NORTH)) ^ 1 };
                    big_room(door, d, floor, r)
                }
                _ => None,
            };
            if let Some((name, [e, s, t], flip)) = found {
                self.add(&name, add(at, e, 0, s), t, flip);
            }
        }
    }
}

/// Name, place and turn, and mirroring of a room.
type Found = (String, [i32; 3], Flip);

fn small_room(door: Option<Dir>, floor: usize, r: &mut Rng) -> Found {
    let name = format!("1x1_{}{}", ["a", "b"][floor.min(1)], r.int(5) + 1);
    let place = match door {
        Some(EAST) => [1, 0, 0],
        Some(NORTH) => [1, 6, 3],
        Some(WEST) => [7, 6, 2],
        Some(SOUTH) => [7, 0, 1],
        _ => return (format!("1x1_as{}", r.int(4) + 1), [1, 0, 0], Flip::None),
    };
    (name, place, Flip::None)
}

fn double_room(door: Dir, half: Dir, floor: usize, stairs: bool, r: &mut Rng) -> Option<Found> {
    let place = match (door, half) {
        (EAST, SOUTH) => ([1, 0, 0], Flip::None),
        (EAST, NORTH) => ([1, 6, 0], Flip::NorthSouth),
        (WEST, NORTH) => ([7, 6, 2], Flip::None),
        (WEST, SOUTH) => ([7, 0, 0], Flip::WestEast),
        (SOUTH, EAST) => ([1, 0, 1], Flip::NorthSouth),
        (SOUTH, WEST) => ([7, 0, 1], Flip::None),
        (NORTH, WEST) => ([7, 6, 1], Flip::WestEast),
        (NORTH, EAST) => ([1, 6, 3], Flip::None),
        (SOUTH, NORTH) => ([1, -8, 0], Flip::None),
        (NORTH, SOUTH) => ([7, 14, 2], Flip::None),
        (WEST, EAST) => ([15, 0, 1], Flip::None),
        (EAST, WEST) => ([-7, 6, 3], Flip::None),
        (UP, EAST) => ([15, 0, 1], Flip::None),
        (UP, SOUTH) => ([1, 0, 0], Flip::None),
        _ => return None,
    };
    let front = door ^ 1 == half;
    let name = match (floor, door, front) {
        (0, UP, _) => format!("1x2_s{}", r.int(2) + 1),
        (_, UP, _) => format!("1x2_se{}", r.int(1) + 1),
        (0, _, false) => format!("1x2_a{}", r.int(9) + 1),
        (0, _, true) => format!("1x2_b{}", r.int(5) + 1),
        (_, _, false) if stairs => "1x2_c_stairs".into(),
        (_, _, true) if stairs => "1x2_d_stairs".into(),
        (_, _, false) => format!("1x2_c{}", r.int(4) + 1),
        _ => format!("1x2_d{}", r.int(5) + 1),
    };
    Some((name, place.0, place.1))
}

fn big_room(door: Dir, side: Dir, floor: usize, r: &mut Rng) -> Option<Found> {
    let (place, flip) = match (door, side) {
        (UP, _) => return Some(("2x2_s1".into(), [1, 0, 0], Flip::None)),
        (EAST, SOUTH) => ([-7, 0, 0], Flip::None),
        (EAST, NORTH) => ([-7, 6, 0], Flip::NorthSouth),
        (NORTH, EAST) => ([1, 14, 3], Flip::None),
        (NORTH, WEST) => ([7, 14, 3], Flip::NorthSouth),
        (SOUTH, WEST) => ([7, -8, 1], Flip::None),
        (SOUTH, EAST) => ([1, -8, 1], Flip::NorthSouth),
        (WEST, NORTH) => ([15, 6, 2], Flip::None),
        (WEST, SOUTH) => ([15, 0, 0], Flip::WestEast),
        _ => return None,
    };
    Some((if floor == 0 { format!("2x2_a{}", r.int(4) + 1) } else { format!("2x2_b{}", r.int(5) + 1) }, place, flip))
}
