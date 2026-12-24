//! Ocean monuments: a hull filled with water and a maze of rooms on a grid of 5 x 4 cells and three floors.
//! Nearly everything is the same on the left and on the right.
use crate::kit::{Frame, Pen, resident};
use crate::region::{DOWN, Dir, EAST, HORIZONTAL, NORTH, SOUTH, STEP, UP, WEST, random_horizontal};
use crate::rng::Rng;
use crate::structure::{Context, Part, Piece, Plan, Site, biomes_of};
use crate::template::{Bounds, Place};
use gourd_data::{State, info, state};
use serde_json::json;

const GRAY: State = state::PRISMARINE;
const LIGHT: State = state::PRISMARINE_BRICKS;
const DARK: State = state::DARK_PRISMARINE;
const LAMP: State = state::SEA_LANTERN;

pub struct Monument {
    /// All biomes around have to be one of these.
    around: Vec<u16>,
}

impl Monument {
    pub fn new() -> Self {
        Self { around: biomes_of(&json!("#minecraft:required_ocean_monument_surrounding")) }
    }
}

impl Plan for Monument {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (mx, mz) = c.middle();
        let (x, y, z) = (mx + 1, c.t.heights.sea, mz + 1);
        let ocean = |p| self.around.contains(&c.t.biome_at(p));
        let cells = |v: i32| (v - 29 >> 2..=v + 29 >> 2).map(|q| q * 4);
        // the height of the sea first, it tells the most
        if !ocean((x, y, z)) || !cells(x).all(|x| cells(z).all(|z| ocean((x, y, z)))) || !c.fits((mx, c.floor(mx, mz), mz)) {
            return None;
        }
        if !cells(y).all(|y| cells(x).all(|x| cells(z).all(|z| ocean((x, y, z))))) {
            return None;
        }
        let facing = random_horizontal(r);
        let (x, z) = (c.chunk.0 * 16 - 29, c.chunk.1 * 16 - 29);
        let bounds = Bounds { min: [x, 39, z], max: [x + 57, 61, z + 57] };
        Some(vec![Piece { kind: "omb", bounds, part: Box::new(Hull { frame: Frame::new(bounds, facing), rooms: rooms(r) }) }])
    }
}

/// A cell of the maze. North is away from the entrance.
#[derive(Default)]
struct Cell {
    next: [Option<usize>; 6],
    open: [bool; 6],
    claimed: bool,
    /// Last search that came here.
    seen: i32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Entry,
    Core,
    Plain,
    /// A room with sponges.
    Closed,
    Small(i32),
    Wing(bool),
    Top,
}

#[derive(Debug)]
struct Room {
    kind: Kind,
    /// Place in the hull and size in cells.
    at: [i32; 3],
    cells: [i32; 3],
    /// Per cell, what is open, and whether nothing is above.
    doors: Vec<([i32; 3], [bool; 6], bool)>,
}

const ENTRANCE: usize = 2;
const CELLS: usize = 75;

fn leads_out(maze: &mut [Cell], from: usize, search: i32) -> bool {
    if from == ENTRANCE {
        return true;
    }
    maze[from].seen = search;
    (0..6).any(|d| match maze[from].next[d] {
        Some(n) => maze[from].open[d] && maze[n].seen != search && leads_out(maze, n, search),
        None => false,
    })
}

fn rooms(r: &mut Rng) -> Vec<Room> {
    let exists = |x: i32, y: i32, z: i32| match y {
        0 | 1 => (0..5).contains(&x) && (0..4).contains(&z),
        2 => (1..4).contains(&x) && (0..2).contains(&z),
        _ => false,
    };
    let at = |i: usize| [i as i32 % 5, i as i32 / 25, i as i32 / 5 % 5];
    let index = |[x, y, z]: [i32; 3]| (y * 25 + z * 5 + x) as usize;
    // behind the cells come the wings and the top
    let mut maze: Vec<Cell> = (0..CELLS + 3).map(|_| Cell::default()).collect();
    let mut order: Vec<usize> = (0..CELLS).filter(|i| exists(at(*i)[0], at(*i)[1], at(*i)[2])).collect();
    for &i in &order {
        for d in 0..6 {
            let ([x, y, z], s) = (at(i), STEP[d]);
            let to = [x + s.0, y + s.1, z - s.2];
            if exists(to[0], to[1], to[2]) {
                maze[i].next[d] = Some(index(to));
            }
        }
    }
    for (i, (cell, d)) in [([0, 1, 0], SOUTH), ([4, 1, 0], SOUTH), ([2, 2, 0], UP)].into_iter().enumerate() {
        maze[index(cell)].next[d] = Some(CELLS + i);
        maze[CELLS + i].next[d ^ 1] = Some(index(cell));
        maze[CELLS + i].claimed = true;
    }
    let core = [r.int(4), 0, 2];
    let block = |[x, y, z]: [i32; 3], size: [i32; 3]| {
        (0..size[0] * size[1] * size[2]).map(move |i| [x + i % size[0], y + i / size[0] % size[1], z + i / size[0] / size[1]])
    };
    for c in block(core, [2; 3]) {
        maze[index(c)].claimed = true;
    }
    // the way to the wings is never closed: nothing can be reached from them
    for i in order.iter().copied().chain([CELLS + 2]) {
        maze[i].open = maze[i].next.map(|n| n.is_some());
    }
    r.shuffle(&mut order);
    let mut search = 1;
    for &i in &order {
        let mut closed = 0;
        for _ in 0..5 {
            if closed == 2 {
                break;
            }
            let d = r.int(6) as usize;
            let Some(n) = maze[i].next[d].filter(|_| maze[i].open[d]) else { continue };
            let close = |maze: &mut [Cell], open: bool| {
                maze[i].open[d] = open;
                maze[n].open[d ^ 1] = open;
            };
            close(&mut maze, false);
            let mut leads_out = |maze: &mut [Cell], from| {
                search += 1;
                leads_out(maze, from, search - 1)
            };
            if leads_out(&mut maze, i) && leads_out(&mut maze, n) {
                closed += 1;
            } else {
                close(&mut maze, true);
            }
        }
    }
    maze[ENTRANCE].claimed = true;
    let place = |kind: Kind, [x, y, z]: [i32; 3], cells: [i32; 3], maze: &mut Vec<Cell>| {
        let doors = block([x, y, z], cells).map(|c| {
            let cell = &mut maze[index(c)];
            cell.claimed = true;
            ([c[0] - x, c[1] - y, c[2] - z], cell.open, cell.next[UP].is_none())
        });
        Room { kind, at: [9 + x * 8, y * 4, 22 + z * 8], cells, doors: doors.collect() }
    };
    let mut out = vec![place(Kind::Entry, at(ENTRANCE), [1; 3], &mut maze), place(Kind::Core, core, [2; 3], &mut maze)];
    for i in order {
        if maze[i].claimed {
            continue;
        }
        let free = |i: usize, d: Dir| maze[i].next[d].filter(|n| maze[i].open[d] && !maze[*n].claimed);
        let tall = |d: Dir| free(i, UP).is_some() && free(i, d).is_some_and(|n| free(n, UP).is_some());
        let (kind, cells) = if tall(EAST) {
            (Kind::Plain, [2, 2, 1])
        } else if tall(NORTH) {
            (Kind::Plain, [1, 2, 2])
        } else if free(i, NORTH).is_some() {
            (Kind::Plain, [1, 1, 2])
        } else if free(i, EAST).is_some() {
            (Kind::Plain, [2, 1, 1])
        } else if free(i, UP).is_some() {
            (Kind::Plain, [1, 2, 1])
        } else if !HORIZONTAL.iter().chain(&[UP]).any(|d| maze[i].open[*d]) {
            (Kind::Closed, [1; 3])
        } else {
            (Kind::Small(r.int(3)), [1; 3])
        };
        out.push(place(kind, at(i), cells, &mut maze));
    }
    let design = r.next_int() & 1 == 1;
    for (kind, at) in [(Kind::Wing(design), [1, 1, 1]), (Kind::Wing(!design), [34, 1, 1]), (Kind::Top, [22, 13, 22])] {
        out.push(Room { kind, at, cells: [1; 3], doors: vec![] });
    }
    out
}

struct Hull {
    frame: Frame,
    rooms: Vec<Room>,
}

impl Part for Hull {
    fn reach(&self) -> i32 {
        5
    }
    fn build(&self, w: &mut Site, r: &mut Rng) {
        let sea = w.t.heights.sea;
        let mut b = Brush { p: Pen::new(w, self.frame), at: [0; 3], size: [58, 58] };
        b.water([0, 0, 0, 58, sea.max(64) - self.frame.bounds.min[1], 58]);
        hull(&mut b);
        for i in 0..5 {
            for side in [
                [-1 - i, 2 * i, -1 - i, -1 - i, 23, 58 + i],
                [58 + i, 2 * i, -1 - i, 58 + i, 23, 58 + i],
                [-i, 2 * i, -1 - i, 57 + i, 23, -1 - i],
                [-i, 2 * i, 58 + i, 57 + i, 23, 58 + i],
            ] {
                b.water(side);
            }
        }
        for room in &self.rooms {
            let size = match room.kind {
                Kind::Wing(_) => [23, 8, 21],
                Kind::Top => [14, 5, 14],
                _ => [room.cells[0] * 8, room.cells[1] * 4, room.cells[2] * 8],
            };
            let ([x, y, z], [w, h, d]) = (room.at, size);
            let bounds = Bounds::of(b.p.at(x, y, z), b.p.at(x + w - 1, y + h - 1, z + d - 1));
            if bounds.touches(&b.p.w.clip) {
                (b.at, b.size) = (room.at, [w, d]);
                room.build(&mut b, r);
            }
        }
    }
}

/// Draws boxes relative to a room.
struct Brush<'p, 's> {
    p: Pen<'p, 's>,
    at: [i32; 3],
    size: [i32; 2],
}

impl Brush<'_, '_> {
    fn moved(&self, b: [i32; 6]) -> [i32; 6] {
        std::array::from_fn(|i| b[i] + self.at[i % 3])
    }
    fn one(&mut self, s: State, b: [i32; 6]) {
        self.p.fill(self.moved(b), s);
    }
    fn mirror_x(&self, [x0, y0, z0, x1, y1, z1]: [i32; 6]) -> [i32; 6] {
        let w = self.size[0] - 1;
        [w - x1, y0, z0, w - x0, y1, z1]
    }
    /// On the left and on the right.
    fn two(&mut self, s: State, b: [i32; 6]) {
        self.one(s, b);
        self.one(s, self.mirror_x(b));
    }
    /// In front and behind, too.
    fn four(&mut self, s: State, b: [i32; 6]) {
        let d = self.size[1] - 1;
        self.two(s, b);
        self.two(s, [b[0], b[1], d - b[5], b[3], b[4], d - b[2]]);
    }
    /// A wall of one block around the room.
    fn ring(&mut self, s: State, y: i32) {
        let [w, d] = self.size;
        self.four(s, [0, y, 0, w - 1, y, 0]);
        self.two(s, [0, y, 0, 0, y, d - 1]);
    }
    fn walls(&mut self, height: i32) {
        (1..=height).for_each(|y| self.ring(stripes(y), y));
    }
    fn water(&mut self, b: [i32; 6]) {
        let sea = self.p.w.t.heights.sea;
        self.p.each_here(self.moved(b), |w, p| {
            let s = w.get(p);
            if ![state::WATER, state::ICE, state::PACKED_ICE, state::BLUE_ICE].iter().any(|k| info(*k).block == info(s).block) {
                w.set(p, if p.1 >= sea { state::AIR } else { state::WATER });
            }
        });
    }
    /// Fills only what is water.
    fn cover(&mut self, b: [i32; 6]) {
        self.p.each_here(self.moved(b), |w, p| {
            if w.get(p) == state::WATER {
                w.set(p, GRAY);
            }
        });
    }
    fn elder(&mut self, [x, y, z]: [i32; 3]) {
        let p = self.p.at(self.at[0] + x, self.at[1] + y, self.at[2] + z);
        if self.p.w.clip.has(p) {
            self.p.w.add_mob(p, resident("elder_guardian", p));
        }
    }
}

fn stripes(y: i32) -> State {
    if y % 4 == 2 { GRAY } else { LIGHT }
}

/// A box given as seen from the front side of a cell, on another side of it.
fn side(d: Dir, [x0, y0, z0, x1, y1, z1]: [i32; 6]) -> [i32; 6] {
    match d {
        SOUTH => [x0, y0, z0, x1, y1, z1],
        NORTH => [x0, y0, 7 - z1, x1, y1, 7 - z0],
        WEST => [z0, y0, x0, z1, y1, x1],
        _ => [7 - z1, y0, x0, 7 - z0, y1, x1],
    }
}
const SIDES: [Dir; 4] = [SOUTH, NORTH, WEST, EAST];
const DOOR: [i32; 6] = [3, 1, 0, 4, 2, 0];

impl Room {
    fn build(&self, b: &mut Brush, r: &mut Rng) {
        match self.kind {
            Kind::Wing(false) => return wing_hall(b),
            Kind::Wing(true) => return wing_tower(b),
            Kind::Top => return top(b),
            Kind::Entry => {
                for (s, area) in [([0, 3, 0], [2, 3, 7]), ([0, 2, 0], [1, 2, 7]), ([0, 1, 0], [0, 1, 7]), ([1, 1, 0], [2, 3, 0])] {
                    b.two(LIGHT, [s[0], s[1], s[2], area[0], area[1], area[2]]);
                }
                b.one(LIGHT, [0, 1, 7, 7, 3, 7]);
                for (d, depth) in [(NORTH, 0), (WEST, 1), (EAST, 1)] {
                    if self.doors[0].1[d] {
                        b.water(side(d, [3, 1, 0, 4, 2, depth]));
                    }
                }
                return;
            }
            Kind::Core => return core(b),
            _ => {}
        }
        for (c, open, _) in self.doors.iter().filter(|(c, ..)| c[1] == 0 && self.at[1] > 0) {
            let (x, z) = (c[0] * 8, c[2] * 8);
            if !open[DOWN] {
                b.one(GRAY, [x, 0, z, x + 7, 0, z + 7]);
                continue;
            }
            for (s, [x0, z0, x1, z1]) in [
                (GRAY, [0, 0, 2, 7]),
                (GRAY, [5, 0, 7, 7]),
                (GRAY, [3, 0, 4, 1]),
                (GRAY, [3, 6, 4, 7]),
                (LIGHT, [3, 2, 4, 2]),
                (LIGHT, [3, 5, 4, 5]),
                (LIGHT, [2, 3, 2, 4]),
                (LIGHT, [5, 3, 5, 4]),
            ] {
                b.one(s, [x + x0, 0, z + z0, x + x1, 0, z + z1]);
            }
        }
        let [w, h, d] = [self.cells[0] * 8, self.cells[1] * 4, self.cells[2] * 8];
        for (c, ..) in self.doors.iter().filter(|(c, _, roof)| *roof && c[1] == self.cells[1] - 1) {
            let (x, z) = (c[0] * 8, c[2] * 8);
            b.cover([x.max(1), h, z.max(1), (x + 7).min(w - 2), h, (z + 7).min(d - 2)]);
        }
        let mut open_doors = true;
        match (self.kind, self.cells) {
            (Kind::Closed, _) => {
                for (x, z) in (0..36).map(|i| (1 + i / 6, 1 + i % 6)) {
                    if r.int(3) != 0 {
                        let low = if r.int(4) == 0 { 2 } else { 3 };
                        b.one(state::WET_SPONGE, [x, low, z, x, 3, z]);
                    }
                }
                dark_walls(b);
            }
            (Kind::Small(design), _) => open_doors = self.small(b, r, design),
            (_, [2, 1, 1]) => {
                b.walls(3);
                for (s, area) in [(LIGHT, [5, 1, 0, 10, 1, 4]), (GRAY, [6, 2, 0, 9, 2, 3]), (LIGHT, [5, 3, 0, 10, 3, 4])] {
                    b.one(s, area);
                }
                b.two(LAMP, [6, 2, 3, 6, 2, 3]);
            }
            (_, [2, 2, 1]) => {
                b.walls(7);
                b.two(LIGHT, [2, 1, 3, 2, 7, 4]);
                b.two(LIGHT, [5, 1, 3, 5, 3, 4]);
                b.two(LIGHT, [5, 4, 3, 6, 4, 4]);
                b.one(LIGHT, [5, 7, 2, 10, 7, 5]);
                for (s, area) in [(LIGHT, [3, 1, 2, 4, 7, 2]), (LIGHT, [5, 5, 2, 5, 7, 2]), (LIGHT, [6, 6, 2, 6, 6, 2]), (LAMP, [5, 4, 2, 5, 4, 2])] {
                    b.four(s, area);
                }
            }
            (_, [1, 2, 1]) => {
                b.ring(LIGHT, 4);
                b.four(LIGHT, [2, 4, 1, 2, 4, 2]);
                b.four(LIGHT, [1, 4, 2, 1, 4, 2]);
                for (c, open, _) in &self.doors {
                    let y = 1 + c[1] * 4;
                    for d in SIDES {
                        let shapes = if open[d] {
                            [(LIGHT, [2, y, 0, 2, y + 2, 0]), (LIGHT, [5, y, 0, 5, y + 2, 0]), (LIGHT, [3, y + 2, 0, 4, y + 2, 0])]
                        } else {
                            [(LIGHT, [0, y, 0, 7, y, 0]), (LIGHT, [0, y + 2, 0, 7, y + 2, 0]), (GRAY, [0, y + 1, 0, 7, y + 1, 0])]
                        };
                        shapes.into_iter().for_each(|(s, area)| b.one(s, side(d, area)));
                    }
                }
                open_doors = false;
            }
            (_, [1, 2, _]) => {
                b.walls(7);
                for y in 1..=7 {
                    b.one(if y % 4 == 2 { LAMP } else { DARK }, [3, y, 7, 4, y, 8]);
                }
                for (c, open, _) in self.doors.iter().filter(|d| d.0[1] == 1) {
                    // stands below the upper doors
                    for d in [WEST, EAST].into_iter().filter(|d| open[*d]) {
                        for [x0, y0, z0, x1, y1, z1] in [[2, 4, 1, 5, 4, 2], [2, 1, 1, 2, 3, 1], [5, 1, 1, 5, 3, 1]] {
                            let [x0, y0, z0, x1, y1, z1] = side(d, [x0, y0, z0, x1, y1, z1]);
                            b.one(LIGHT, [x0, y0, z0 + c[2] * 8, x1, y1, z1 + c[2] * 8]);
                        }
                    }
                }
            }
            _ => {
                b.walls(3);
                for (s, area) in [
                    (LIGHT, [1, 1, 1, 1, 1, 2]),
                    (LIGHT, [1, 3, 1, 1, 3, 2]),
                    (LIGHT, [2, 1, 6, 2, 3, 6]),
                    (LIGHT, [3, 2, 6, 4, 2, 6]),
                    (LIGHT, [2, 2, 7, 2, 2, 8]),
                    (LAMP, [2, 2, 5, 2, 2, 5]),
                    (LIGHT, [2, 3, 5, 2, 3, 5]),
                ] {
                    b.four(s, area);
                }
            }
        }
        for (c, open, _) in self.doors.iter().filter(|_| open_doors) {
            for d in SIDES.into_iter().filter(|d| open[*d]) {
                let s = STEP[d];
                if !(0..self.cells[0]).contains(&(c[0] + s.0)) || !(0..self.cells[2]).contains(&(c[2] - s.2)) {
                    let door = side(d, DOOR);
                    b.water(std::array::from_fn(|i| door[i] + [c[0] * 8, c[1] * 4, c[2] * 8][i % 3]));
                }
            }
        }
    }
    /// A room of one cell; gives whether its doors still have to be opened.
    fn small(&self, b: &mut Brush, r: &mut Rng, design: i32) -> bool {
        let open = self.doors[0].1;
        let pillar = design != 0 && r.bool() && !open[DOWN] && !open[UP] && open.iter().filter(|o| **o).count() > 1;
        match design {
            0 => {
                for (s, area) in [
                    (LIGHT, [0, 1, 0, 2, 1, 2]),
                    (LIGHT, [0, 3, 0, 2, 3, 2]),
                    (GRAY, [0, 2, 0, 0, 2, 2]),
                    (GRAY, [1, 2, 0, 2, 2, 0]),
                    (LAMP, [1, 2, 1, 1, 2, 1]),
                ] {
                    b.four(s, area);
                }
                for d in SIDES {
                    b.one(LIGHT, side(d, [3, 3, 0, 4, 3, !open[d] as i32]));
                    if !open[d] {
                        b.one(GRAY, side(d, [3, 2, 0, 4, 2, 0]));
                        b.one(LIGHT, side(d, [3, 1, 0, 4, 1, 1]));
                    }
                }
            }
            1 => {
                for (s, area) in [
                    (LIGHT, [2, 1, 2, 2, 3, 2]),
                    (LAMP, [2, 2, 2, 2, 2, 2]),
                    (LIGHT, [0, 1, 0, 1, 3, 0]),
                    (LIGHT, [0, 1, 1, 0, 3, 1]),
                    (GRAY, [1, 2, 0, 1, 2, 0]),
                    (GRAY, [0, 2, 1, 0, 2, 1]),
                ] {
                    b.four(s, area);
                }
                for d in SIDES.into_iter().filter(|d| !open[*d]) {
                    (1..=3).for_each(|y| b.one(stripes(y), side(d, [1, y, 0, 6, y, 0])));
                }
            }
            _ => dark_walls(b),
        }
        if pillar {
            (1..=3).for_each(|y| b.one(stripes(y), [3, y, 3, 4, y, 4]));
        }
        design == 2
    }
}

fn dark_walls(b: &mut Brush) {
    for (s, y) in [(LIGHT, 1), (DARK, 2), (LIGHT, 3)] {
        b.ring(s, y);
    }
    SIDES.into_iter().for_each(|d| b.one(DARK, side(d, DOOR)));
}

/// The room with the gold.
fn core(b: &mut Brush) {
    b.cover([1, 8, 0, 14, 8, 14]);
    b.ring(LIGHT, 7);
    for y in 1..=6 {
        let s = stripes(y);
        for area in [[0, y, 0, 0, y, 1], [0, y, 6, 0, y, 9], [0, y, 14, 0, y, 15], [1, y, 0, 1, y, 0], [6, y, 0, 9, y, 0], [1, y, 15, 14, y, 15]] {
            b.two(s, area);
        }
    }
    b.one(DARK, [6, 3, 6, 9, 6, 9]);
    b.one(state::GOLD_BLOCK, [7, 4, 7, 8, 5, 8]);
    for (s, area) in [
        (LAMP, [6, 3, 6, 6, 3, 6]),
        (LAMP, [6, 6, 6, 6, 6, 6]),
        (LIGHT, [5, 1, 6, 5, 2, 6]),
        (LIGHT, [6, 1, 5, 6, 2, 5]),
        (LIGHT, [5, 2, 5, 5, 6, 5]),
        (LIGHT, [5, 7, 1, 5, 7, 6]),
        (LIGHT, [1, 7, 5, 6, 7, 5]),
        (LIGHT, [2, 1, 2, 2, 1, 3]),
        (LIGHT, [3, 1, 2, 3, 1, 2]),
    ] {
        b.four(s, area);
    }
}

fn wing_hall(b: &mut Brush) {
    for i in 0..4 {
        b.one(LIGHT, [10 - i, 3 - i, 20 - i, 12 + i, 3 - i, 20]);
    }
    for (s, area) in [
        (LIGHT, [7, 0, 6, 15, 0, 16]),
        (LIGHT, [6, 0, 6, 6, 3, 20]),
        (LIGHT, [7, 1, 7, 7, 1, 20]),
        (LIGHT, [7, 1, 6, 9, 3, 6]),
        (LIGHT, [8, 1, 7, 9, 1, 7]),
        (LIGHT, [9, 0, 5, 13, 0, 5]),
        (DARK, [10, 0, 7, 12, 0, 7]),
        (DARK, [8, 0, 10, 8, 0, 12]),
        (LAMP, [10, 0, 10, 10, 0, 10]),
        (LAMP, [10, 0, 12, 10, 0, 12]),
        (LAMP, [8, 3, 6, 8, 3, 6]),
        (LIGHT, [4, 0, 4, 4, 2, 4]),
        (LAMP, [4, 1, 4, 4, 1, 4]),
        (LIGHT, [4, 0, 18, 4, 2, 18]),
        (LAMP, [4, 1, 18, 4, 1, 18]),
        (LIGHT, [9, 7, 20, 9, 7, 20]),
        (LIGHT, [6, 0, 21, 7, 4, 21]),
    ] {
        b.two(s, area);
    }
    for z in [9, 12, 15, 18] {
        b.two(LAMP, [6, 3, z, 6, 3, z]);
    }
    b.elder([11, 2, 16]);
}

fn wing_tower(b: &mut Brush) {
    for (s, area) in [
        (LIGHT, [9, 3, 18, 13, 3, 20]),
        (LIGHT, [9, 0, 18, 9, 2, 18]),
        (LIGHT, [9, 4, 20, 9, 6, 20]),
        (LAMP, [9, 5, 20, 9, 5, 20]),
        (LIGHT, [7, 3, 7, 15, 3, 14]),
        (LIGHT, [10, 0, 10, 10, 6, 10]),
        (LIGHT, [10, 0, 12, 10, 6, 12]),
        (LIGHT, [8, 0, 7, 8, 2, 7]),
        (LIGHT, [8, 0, 14, 8, 2, 14]),
        (DARK, [8, 3, 8, 8, 3, 13]),
    ] {
        b.two(s, area);
    }
    for (y, z) in [(0, 10), (0, 12), (4, 10), (4, 12)] {
        b.two(LAMP, [10, y, z, 10, y, z]);
    }
    b.elder([11, 5, 13]);
}

fn top(b: &mut Brush) {
    for (s, area) in [(LIGHT, [2, -1, 2, 11, -1, 11]), (GRAY, [0, -1, 0, 1, -1, 11]), (GRAY, [2, -1, 0, 11, -1, 1]), (GRAY, [2, -1, 12, 11, -1, 13])]
    {
        b.two(s, area);
    }
    b.ring(LIGHT, 0);
    for i in [2, 5, 8, 11] {
        b.two(LAMP, [0, 0, i, 0, 0, i]);
        b.one(LAMP, [i, 0, 0, i, 0, 0]);
    }
    for (s, area) in [
        (LIGHT, [2, 0, 3, 4, 0, 9]),
        (LIGHT, [4, 0, 9, 9, 0, 11]),
        (LIGHT, [5, 0, 8, 5, 0, 8]),
        (LIGHT, [3, 0, 10, 3, 0, 10]),
        (DARK, [3, 0, 3, 3, 0, 7]),
        (DARK, [6, 0, 10, 7, 0, 10]),
        (LIGHT, [3, 0, 2, 3, 2, 2]),
        (LIGHT, [3, 0, 5, 3, 2, 5]),
        (LIGHT, [3, 0, 8, 3, 2, 8]),
        (LIGHT, [5, 0, 10, 5, 2, 10]),
        (DARK, [6, -1, 7, 7, -1, 8]),
    ] {
        b.two(s, area);
    }
    b.water([6, -1, 3, 7, -1, 4]);
    b.elder([6, 1, 6]);
}

fn hull(b: &mut Brush) {
    // wings
    b.two(GRAY, [0, 0, 0, 24, 0, 20]);
    for i in 0..4 {
        for area in [
            [i, i + 1, i, i, i + 1, 20],
            [i + 7, i + 5, i + 7, i + 7, i + 5, 20],
            [17 - i, i + 5, i + 7, 17 - i, i + 5, 20],
            [24 - i, i + 1, i, 24 - i, i + 1, 20],
            [i + 1, i + 1, i, 23 - i, i + 1, i],
            [i + 8, i + 5, i + 7, 16 - i, i + 5, i + 7],
        ] {
            b.two(LIGHT, area);
        }
    }
    for area in
        [[4, 4, 4, 6, 4, 20], [7, 4, 4, 17, 4, 6], [18, 4, 4, 20, 4, 20], [11, 8, 11, 13, 8, 20], [11, 1, 12, 13, 7, 12], [12, 1, 11, 12, 7, 13]]
    {
        b.two(GRAY, area);
    }
    let dots = [[12, 9, 12], [12, 9, 15], [12, 9, 18], [19, 5, 5], [17, 5, 5], [14, 5, 5], [11, 5, 5], [8, 5, 5]];
    let along = (0..6).map(|i| [5, 5, 5 + i * 3]).chain((0..5).map(|i| [19, 5, 7 + i * 3]));
    dots.into_iter().chain(along).for_each(|d| dot(b, d));
    // arches in front of the entrance
    for z in [5, 9, 13, 17] {
        for (s, [x0, y0, x1, y1]) in [
            (LIGHT, [24, 2, 24, 4]),
            (LIGHT, [22, 4, 23, 4]),
            (LIGHT, [25, 5, 25, 5]),
            (LIGHT, [26, 6, 26, 6]),
            (LAMP, [26, 5, 26, 5]),
            (GRAY, [27, 6, 30, 6]),
        ] {
            b.two(s, [x0, y0, z, x1, y1, z]);
        }
    }
    // the front, row by row
    for (x, low, high) in
        [(15, 0, 0), (23, 2, 2), (22, 3, 3), (21, 4, 4), (17, 5, 5), (16, 6, 6), (15, 7, 9), (16, 10, 10), (17, 11, 11), (21, 12, 12)]
    {
        let end = if high == 0 || low >= 4 { 28 } else { 28 - low };
        b.two(GRAY, [x, low, 21, end, high, 21]);
    }
    b.two(LIGHT, [28, 4, 20, 28, 4, 21]);
    for i in 1..4 {
        b.two(LIGHT, [24 + i, i, 21, 24 + i, i, 21]);
    }
    for (x, y) in (0..7).map(|i| (28 - i, 6 + i)).chain((0..4).map(|i| (28 - i, 9 + i))).chain([(28, 12)]) {
        b.two(DARK, [x, y, 21, x, y, 21]);
    }
    for x in [18, 20, 22] {
        b.two(DARK, [x, 8, 21, x, 9, 21]);
    }
    // the tower in the middle
    b.one(GRAY, [21, 0, 22, 36, 0, 36]);
    for i in 0..4 {
        b.four(LIGHT, [21 + i, 13 + i, 21 + i, 36 - i, 13 + i, 21 + i]);
        b.two(LIGHT, [21 + i, 13 + i, 21 + i, 21 + i, 13 + i, 36 - i]);
    }
    b.one(GRAY, [25, 16, 25, 32, 16, 32]);
    for (s, area) in [
        (LIGHT, [25, 17, 25, 25, 19, 25]),
        (LIGHT, [26, 20, 26, 26, 20, 26]),
        (LIGHT, [27, 21, 27, 27, 21, 27]),
        (LAMP, [27, 20, 27, 27, 20, 27]),
        (GRAY, [28, 21, 27, 28, 21, 27]),
        (GRAY, [27, 21, 28, 27, 21, 28]),
    ] {
        b.four(s, area);
    }
    // three steps of walls around the maze
    b.two(GRAY, [0, 0, 21, 6, 0, 57]);
    b.one(GRAY, [7, 0, 51, 50, 0, 57]);
    b.two(GRAY, [4, 4, 21, 6, 4, 53]);
    b.two(GRAY, [4, 1, 52, 6, 3, 52]);
    b.two(GRAY, [5, 1, 51, 5, 3, 53]);
    b.two(GRAY, [7, 0, 21, 13, 0, 50]);
    b.one(GRAY, [14, 0, 44, 43, 0, 50]);
    b.two(GRAY, [11, 8, 21, 13, 8, 53]);
    b.two(GRAY, [14, 0, 21, 20, 0, 43]);
    b.one(GRAY, [21, 0, 37, 36, 0, 43]);
    b.two(GRAY, [18, 12, 22, 20, 12, 39]);
    b.two(LIGHT, [18, 12, 21, 20, 12, 21]);
    b.one(GRAY, [21, 12, 37, 36, 12, 39]);
    for i in 0..4 {
        b.two(LIGHT, [i, i + 1, 21, i, i + 1, 57 - i]);
        b.one(LIGHT, [i + 1, i + 1, 57 - i, 56 - i, i + 1, 57 - i]);
        b.two(LIGHT, [i + 7, i + 5, 21, i + 7, i + 5, 54]);
        b.two(LIGHT, [i + 14, i + 9, 21, i + 14, i + 9, 43 - i]);
        b.one(LIGHT, [15 + i, i + 9, 43 - i, 42 - i, i + 9, 43 - i]);
    }
    for i in 0..3 {
        b.one(GRAY, [8 + i, 5 + i, 54, 49 - i, 5 + i, 54]);
    }
    b.one(LIGHT, [11, 8, 54, 46, 8, 54]);
    b.one(GRAY, [14, 8, 44, 43, 8, 53]);
    let rows = (0..10).map(|i| [5, 5, 23 + i * 3]).chain((0..9).map(|i| [12, 9, 21 + i * 3]));
    let rows = rows.chain((0..6).map(|i| [19, 13, 23 + i * 3])).chain((0..3).map(|i| [21 + i * 3, 13, 38]));
    let back = (0..6).flat_map(|i| [[12 + i * 3, 9, 45], [12 + i * 3, 9, 52]]);
    rows.chain(back).chain([[5, 5, 52]]).for_each(|d| dot(b, d));
    for x in [12, 18, 24] {
        for [y, z] in [[9, 47], [10, 45], [10, 46], [11, 47], [12, 48]] {
            dot(b, [x, y, z]);
            dot(b, [x, y, 97 - z]);
        }
    }
    // feet
    for (i, k) in (0..7).flat_map(|i| (0..7).map(move |k| (i, k))) {
        if (k % 6 == 0 || i % 6 == 0) && (i, k) != (3, 0) {
            b.one(LIGHT, [i * 9, 0, k * 9, i * 9 + 3, 0, k * 9 + 3]);
            (0..16).for_each(|n| b.p.pillar(i * 9 + n / 4, -1, k * 9 + n % 4, LIGHT));
        }
    }
}

fn dot(b: &mut Brush, [x, y, z]: [i32; 3]) {
    b.two(LIGHT, [x, y, z, x, y, z]);
}
