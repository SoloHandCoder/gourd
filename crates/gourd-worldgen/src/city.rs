//! End cities: towers of rooms connected by bridges, sometimes with a ship.
use crate::kit::mob;
use crate::region::{Dir, SOUTH, add};
use crate::rng::Rng;
use crate::ruins::{Prefab, get, skip};
use crate::structure::{Context, Piece, Plan};
use crate::template::{Bounds, Place, Pose, Process, Turn, turn_dir};
use gourd_protocol::{Nbt, compound};
use gourd_world::BlockPos;
use std::sync::Arc;

pub struct EndCity {
    /// With and without the air of the templates.
    steps: [Arc<Vec<Process>>; 2],
}

/// A piece before it is known whether it stays.
#[derive(Clone)]
struct Block {
    name: &'static str,
    pose: Pose,
    air: bool,
    bounds: Bounds,
    /// Pieces of the same section may touch.
    section: i32,
}

struct Builder<'r> {
    r: &'r mut Rng,
    ship: bool,
}

#[derive(Clone, Copy)]
enum Section {
    House(BlockPos),
    Tower,
    Bridge,
    FatTower,
}

const DEEPEST: i32 = 8;
/// Which way bridges leave a tower, and where.
const EXITS: [(Turn, BlockPos); 4] = [(0, (1, -1, 0)), (1, (6, -1, 1)), (3, (0, -1, 5)), (2, (5, -1, 6))];
const FAT_EXITS: [(Turn, BlockPos); 4] = [(0, (4, -1, 0)), (1, (12, -1, 4)), (3, (0, -1, 8)), (2, (8, -1, 12))];

impl Block {
    fn new(name: &'static str, pose: Pose, air: bool) -> Option<Self> {
        let size = get(format!("end_city/{name}"))?.size;
        Some(Self { name, pose, air, bounds: pose.bounds(size), section: 0 })
    }
    /// Another piece at a place given in the directions of this one.
    fn next(&self, off: BlockPos, name: &'static str, turn: Turn, air: bool) -> Option<Self> {
        Self::new(name, Pose::new(self.pose.to(off), turn), air)
    }
}

/// Adds a piece and gives its number.
fn push(out: &mut Vec<Block>, b: Option<Block>) -> Option<usize> {
    out.push(b?);
    Some(out.len() - 1)
}

impl Builder<'_> {
    /// Adds a section unless something is in the way.
    fn grow(&mut self, kind: Section, depth: i32, from: &Block, all: &mut Vec<Block>) -> bool {
        if depth > DEEPEST {
            return false;
        }
        let mut new = vec![];
        let done = match kind {
            Section::House(at) => self.house(depth, from, at, &mut new),
            Section::Tower => self.tower(depth, from, &mut new),
            Section::Bridge => self.bridge(depth, from, &mut new),
            Section::FatTower => self.fat_tower(depth, from, &mut new),
        };
        if done != Some(true) {
            return false;
        }
        let section = self.r.next_int();
        for b in &mut new {
            b.section = section;
            if all.iter().find(|o| o.bounds.touches(&b.bounds)).is_some_and(|o| o.section != from.section) {
                return false;
            }
        }
        all.append(&mut new);
        true
    }
    fn house(&mut self, depth: i32, from: &Block, at: BlockPos, out: &mut Vec<Block>) -> Option<bool> {
        let turn = from.pose.turn;
        let mut last = push(out, from.next(at, "base_floor", turn, true))?;
        let floors: &[(BlockPos, &'static str, bool)] = match self.r.int(3) {
            0 => &[((-1, 4, -1), "base_roof", true)],
            1 => &[((-1, 0, -1), "second_floor_2", false), ((-1, 8, -1), "second_roof", false)],
            _ => &[((-1, 0, -1), "second_floor_2", false), ((-1, 4, -1), "third_floor_2", false), ((-1, 8, -1), "third_roof", true)],
        };
        for (off, name, air) in floors {
            let next = out[last].next(*off, name, turn, *air);
            last = push(out, next)?;
        }
        if floors.len() > 1 {
            let roof = out[last].clone();
            self.grow(Section::Tower, depth + 1, &roof, out);
        }
        Some(true)
    }
    fn exits(&mut self, depth: i32, tower: usize, exits: &[(Turn, BlockPos)], out: &mut Vec<Block>) -> Option<()> {
        for (t, off) in exits {
            if self.r.bool() {
                let turn = out[tower].pose.turn + t;
                let next = out[tower].next(*off, "bridge_end", turn & 3, true);
                let start = push(out, next)?;
                let start = out[start].clone();
                self.grow(Section::Bridge, depth + 1, &start, out);
            }
        }
        Some(())
    }
    fn tower(&mut self, depth: i32, from: &Block, out: &mut Vec<Block>) -> Option<bool> {
        let turn = from.pose.turn;
        let x = 3 + self.r.int(2);
        let base = push(out, from.next((x, -3, 3 + self.r.int(2)), "tower_base", turn, true))?;
        let next = out[base].next((0, 7, 0), "tower_piece", turn, true);
        let mut last = push(out, next)?;
        let mut exit = (self.r.int(3) == 0).then_some(last);
        let height = 1 + self.r.int(3);
        for i in 0..height {
            let next = out[last].next((0, 4, 0), "tower_piece", turn, true);
            last = push(out, next)?;
            if i < height - 1 && self.r.bool() {
                exit = Some(last);
            }
        }
        if let Some(exit) = exit {
            self.exits(depth, exit, &EXITS, out)?;
        } else if depth != DEEPEST - 1 {
            let top = out[last].clone();
            return Some(self.grow(Section::FatTower, depth + 1, &top, out));
        }
        let next = out[last].next((-1, 4, -1), "tower_top", turn, true);
        push(out, next)?;
        Some(true)
    }
    fn fat_tower(&mut self, depth: i32, from: &Block, out: &mut Vec<Block>) -> Option<bool> {
        let turn = from.pose.turn;
        let base = push(out, from.next((-3, 4, -3), "fat_tower_base", turn, true))?;
        let next = out[base].next((0, 4, 0), "fat_tower_middle", turn, true);
        let mut last = push(out, next)?;
        for _ in 0..2 {
            if self.r.int(3) == 0 {
                break;
            }
            let next = out[last].next((0, 8, 0), "fat_tower_middle", turn, true);
            last = push(out, next)?;
            self.exits(depth, last, &FAT_EXITS, out)?;
        }
        let next = out[last].next((-2, 8, -2), "fat_tower_top", turn, true);
        push(out, next)?;
        Some(true)
    }
    fn bridge(&mut self, depth: i32, from: &Block, out: &mut Vec<Block>) -> Option<bool> {
        let turn = from.pose.turn;
        let length = self.r.int(4) + 1;
        let mut last = push(out, from.next((0, 0, -4), "bridge_piece", turn, true))?;
        out[last].section = -1;
        let mut rise = 0;
        for _ in 0..length {
            let (name, forward, up) = if self.r.bool() {
                ("bridge_piece", -4, 0)
            } else if self.r.bool() {
                ("bridge_steep_stairs", -4, 4)
            } else {
                ("bridge_gentle_stairs", -8, 4)
            };
            let next = out[last].next((0, rise, forward), name, turn, true);
            last = push(out, next)?;
            rise = up;
        }
        let end = out[last].clone();
        if !self.ship && self.r.int(10 - depth) == 0 {
            let x = -8 + self.r.int(8);
            push(out, end.next((x, rise, -70 + self.r.int(10)), "ship", turn, true))?;
            self.ship = true;
        } else if !self.grow(Section::House((-3, rise + 1, -11)), depth + 1, &end, out) {
            return Some(false);
        }
        last = push(out, end.next((4, rise, 0), "bridge_end", (turn + 2) & 3, true))?;
        out[last].section = -1;
        Some(true)
    }
}

impl EndCity {
    pub fn new() -> Self {
        Self { steps: [false, true].map(|air| Arc::new(vec![skip(air)])) }
    }
}

impl Plan for EndCity {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (x, z) = (c.chunk.0 * 16 + 7, c.chunk.1 * 16 + 7);
        let turn = r.int(4);
        let y = c.lowest(x, z, [[5, 5], [-5, 5], [-5, -5], [5, -5]][turn as usize]);
        if y < 60 || !c.fits((x, y, z)) {
            return None;
        }
        let mut all = vec![];
        let mut last = push(&mut all, Block::new("base_floor", Pose::new((x, y, z), turn), true))?;
        for (off, name, air) in [((-1, 0, -1), "second_floor_1", false), ((-1, 4, -1), "third_floor_1", false), ((-1, 8, -1), "third_roof", true)] {
            let next = all[last].next(off, name, turn, air);
            last = push(&mut all, next)?;
        }
        let roof = all[last].clone();
        Builder { r, ship: false }.grow(Section::Tower, 1, &roof, &mut all);
        all.into_iter()
            .map(|b| {
                let mut part = Prefab::new(get(format!("end_city/{}", b.name))?, b.pose, &self.steps[!b.air as usize]).mark(move |w, r, p, name| {
                    if name.starts_with("Sentry") {
                        w.add_mob(p, mob("shulker", p));
                    } else if name.starts_with("Elytra") {
                        w.add_mob(p, item_frame(p, turn_dir(SOUTH, b.pose.turn)));
                    } else if name.starts_with("Chest") {
                        w.loot(add(p, 0, -1, 0), "chests/end_city_treasure", r);
                    }
                });
                part.mobs = false;
                Some(part.piece("ecp"))
            })
            .collect()
    }
}

/// The frame in the ship that holds an elytra.
fn item_frame(p: BlockPos, facing: Dir) -> Nbt {
    let mut m = mob("item_frame", p);
    m.set("block_pos", Nbt::IntArray(vec![p.0, p.1, p.2]));
    m.set("Facing", Nbt::Byte(facing as i8));
    m.set("Item", compound! { "id" => "minecraft:elytra", "count" => 1 });
    m
}
