//! The world border. Every dimension has its own.
//!
//! Methods that change it queue packets for the players in that dimension, [`tick`] sends them.
use crate::entity::Vec3;
use crate::server::Server;
use crate::survival::{Cause, hurt};
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Nbt, Packet, compound};
use gourd_world::{BlockPos, Dim};

pub const MAX_SIZE: f64 = 5.999997e7f32 as f64;
/// Furthest coordinate of centre and edges.
pub const MAX_CENTER: f64 = 2.9999984e7;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Move {
    from: f64,
    to: f64,
    ticks: i64,
    left: i64,
}
pub struct Border {
    center: (f64, f64),
    size: f64,
    moving: Option<Move>,
    /// Damage per tick and block outside of the safe zone.
    pub damage: f64,
    pub safe_zone: f64,
    warning_blocks: i32,
    /// In ticks.
    warning_time: i32,
    queue: Vec<Packet>,
}
impl Default for Border {
    fn default() -> Self {
        let warning = (5, 300);
        Self {
            center: (0.0, 0.0),
            size: MAX_SIZE,
            moving: None,
            damage: 0.2,
            safe_zone: 5.0,
            warning_blocks: warning.0,
            warning_time: warning.1,
            queue: vec![],
        }
    }
}
impl Border {
    pub fn center(&self) -> (f64, f64) {
        self.center
    }
    pub fn size(&self) -> f64 {
        self.size
    }
    /// Ticks until it stops moving.
    pub fn time_left(&self) -> i64 {
        self.moving.map_or(0, |m| m.left)
    }
    pub fn warning(&self) -> (i32, i32) {
        (self.warning_blocks, self.warning_time)
    }
    pub fn set_center(&mut self, x: f64, z: f64) {
        self.center = (x.clamp(-MAX_CENTER, MAX_CENTER), z.clamp(-MAX_CENTER, MAX_CENTER));
        self.queue.push(Packet::new(s2c::SET_BORDER_CENTER).f64(self.center.0).f64(self.center.1));
    }
    /// Changes the width, over some time if `ticks` is more than 0.
    pub fn resize(&mut self, to: f64, ticks: i64) {
        let to = to.clamp(1.0, MAX_SIZE);
        if ticks <= 0 || to == self.size {
            (self.size, self.moving) = (to, None);
            self.queue.push(Packet::new(s2c::SET_BORDER_SIZE).f64(to));
        } else {
            self.moving = Some(Move { from: self.size, to, ticks, left: ticks });
            self.queue.push(Packet::new(s2c::SET_BORDER_LERP_SIZE).f64(self.size).f64(to).varlong(ticks));
        }
    }
    pub fn set_warning_blocks(&mut self, blocks: i32) {
        self.warning_blocks = blocks;
        self.queue.push(Packet::new(s2c::SET_BORDER_WARNING_DISTANCE).varint(blocks));
    }
    pub fn set_warning_time(&mut self, ticks: i32) {
        self.warning_time = ticks;
        self.queue.push(Packet::new(s2c::SET_BORDER_WARNING_DELAY).varint(ticks));
    }
    /// Lowest and highest x and z inside.
    fn edges(&self) -> [(f64, f64); 2] {
        [self.center.0, self.center.1].map(|c| {
            let edge = |d: f64| (c + d).clamp(-MAX_CENTER, MAX_CENTER);
            (edge(-self.size / 2.0), edge(self.size / 2.0))
        })
    }
    /// Blocks from a point to the nearest edge, negative outside.
    pub fn distance(&self, x: f64, z: f64) -> f64 {
        let [(x0, x1), (z0, z1)] = self.edges();
        (x - x0).min(x1 - x).min(z - z0).min(z1 - z)
    }
    pub fn contains(&self, x: f64, z: f64) -> bool {
        let [(x0, x1), (z0, z1)] = self.edges();
        x >= x0 && x < x1 && z >= z0 && z < z1
    }
    /// Whether the middle of a block is inside.
    pub fn has(&self, pos: BlockPos) -> bool {
        self.contains(pos.0 as f64 + 0.5, pos.2 as f64 + 0.5)
    }
    /// The nearest place inside.
    pub fn clamp(&self, p: Vec3) -> Vec3 {
        let [x, z] = self.edges();
        let inside = |v: f64, (min, max): (f64, f64)| v.clamp(min, (max - 1e-5).max(min));
        [inside(p[0], x), p[1], inside(p[2], z)]
    }
    /// Everything about it, for players entering the dimension.
    pub fn full(&self) -> Packet {
        Packet::new(s2c::INITIALIZE_BORDER)
            .f64(self.center.0)
            .f64(self.center.1)
            .f64(self.size)
            .f64(self.moving.map_or(self.size, |m| m.to))
            .varlong(self.time_left())
            .varint(MAX_CENTER as i32)
            .varint(self.warning_blocks)
            .varint(self.warning_time)
    }

    pub fn load(saved: Option<Nbt>) -> Self {
        let mut b = Self::default();
        let Some(n) = saved else { return b };
        let get = |k, default| n.f64(k).filter(|v| v.is_finite()).unwrap_or(default);
        b.set_center(get("center_x", 0.0), get("center_z", 0.0));
        b.resize(get("size", MAX_SIZE), 0);
        if let Some(ticks @ 1..) = n.i64("lerp_time") {
            b.resize(get("lerp_target", b.size), ticks);
        }
        (b.damage, b.safe_zone) = (get("damage_per_block", b.damage), get("safe_zone", b.safe_zone));
        b.warning_blocks = get("warning_blocks", 5.0) as i32;
        b.warning_time = get("warning_time", 300.0) as i32;
        b.queue.clear();
        b
    }
    pub fn save(&self) -> Nbt {
        compound! {
            "center_x" => self.center.0,
            "center_z" => self.center.1,
            "damage_per_block" => self.damage,
            "safe_zone" => self.safe_zone,
            "warning_blocks" => self.warning_blocks,
            "warning_time" => self.warning_time,
            "size" => self.size,
            "lerp_time" => self.time_left(),
            "lerp_target" => self.moving.map_or(self.size, |m| m.to),
        }
    }
    fn step(&mut self) {
        let Some(m) = &mut self.moving else { return };
        m.left -= 1;
        self.size = m.from + (m.to - m.from) * (m.ticks - m.left) as f64 / m.ticks as f64;
        if m.left <= 0 {
            (self.size, self.moving) = (m.to, None);
        }
    }
}

/// Moves borders and hurts players outside.
pub fn tick(s: &mut Server) {
    for dim in Dim::ALL {
        s.world_mut(dim).border.step();
        for p in std::mem::take(&mut s.world_mut(dim).border.queue) {
            let b = p.build();
            s.players.values().filter(|p| p.body.dim == dim).for_each(|p| p.conn.send_bytes(b.clone()));
        }
    }
    let outside = |p: &&crate::player::Player| {
        let b = &s.world(p.body.dim).border;
        p.can_be_hurt() && b.damage > 0.0 && b.distance(p.body.pos[0], p.body.pos[2]) + b.safe_zone < 0.0
    };
    let hurting: Vec<_> = s.players.values().filter(outside).map(|p| (p.body.id, p.body.dim, p.body.pos)).collect();
    for (id, dim, pos) in hurting {
        let b = &s.world(dim).border;
        let amount = (-(b.distance(pos[0], pos[2]) + b.safe_zone) * b.damage).floor().max(1.0);
        hurt(s, id, amount as f32, Cause::new(gourd_data::damage_type::OUTSIDE_BORDER));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_and_saves() {
        let mut b = Border::default();
        b.set_center(100.0, -50.0);
        b.resize(20.0, 0);
        assert!(b.contains(90.0, -60.0) && !b.contains(110.0, -50.0) && b.distance(95.0, -50.0) == 5.0);
        assert_eq!(b.clamp([0.0, 64.0, -50.0]), [90.0, 64.0, -50.0]);
        b.resize(40.0, 10);
        (0..5).for_each(|_| b.step());
        assert_eq!((b.size(), b.time_left()), (30.0, 5));
        let mut back = Border::load(Some(b.save()));
        assert_eq!(back.save(), b.save());
        (0..6).for_each(|_| back.step());
        assert_eq!((back.size(), back.time_left()), (40.0, 0));
    }
}
