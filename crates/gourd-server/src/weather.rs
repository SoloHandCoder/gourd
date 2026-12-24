//! Rain and thunder.
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::server::Server;
use crate::survival::{Cause, hurt, ignite};
use gourd_data::{block_in_tag, block_of, damage_type, entity, info, prop, sound, state};
use gourd_protocol::{Nbt, Packet, compound};
use gourd_world::{BlockPos, Dim};

#[derive(Clone, Debug, Default)]
pub struct Weather {
    pub rain: bool,
    pub thunder: bool,
    /// Ticks until rain and thunder switch, 0 picks a new time.
    pub rain_time: u32,
    pub thunder_time: u32,
    /// Fade levels shown to clients, 0-1.
    rain_level: f32,
    thunder_level: f32,
}
impl Weather {
    pub fn raining(&self) -> bool {
        self.rain_level > 0.2
    }
    pub fn thundering(&self) -> bool {
        self.rain_level * self.thunder_level > 0.9
    }
    /// What clouds leave of the light of the sky.
    pub fn dim(&self, light: f32) -> f32 {
        let thunder = self.rain_level * self.thunder_level;
        let veil = 0.3125 * (self.rain_level - thunder) + 0.52734375 * thunder;
        light + (4.0 - light) * veil
    }
}

impl Weather {
    pub(crate) fn from_nbt(n: &Nbt) -> Self {
        let on = |k| n.i64(k) == Some(1);
        let time = |k| n.i64(k).unwrap_or(0).max(0) as u32;
        let (rain, thunder) = (on("raining"), on("thundering"));
        let level = |on| if on { 1.0 } else { 0.0 };
        let (rain_time, thunder_time) = (time("rain_time"), time("thunder_time"));
        Self { rain, thunder, rain_time, thunder_time, rain_level: level(rain), thunder_level: level(thunder) }
    }
    pub(crate) fn to_nbt(&self) -> Nbt {
        compound! {
            "clear_weather_time" => 0, "rain_time" => self.rain_time as i32, "thunder_time" => self.thunder_time as i32,
            "raining" => self.rain, "thundering" => self.thunder
        }
    }
}

fn event(kind: u8, value: f32) -> Packet {
    Packet::new(gourd_data::packet::play_s2c::GAME_EVENT).u8(kind).f32(value)
}
/// Changes the weather for `ticks`, or for a random time with 0.
pub fn set(s: &mut Server, rain: bool, thunder: bool, ticks: u32) {
    if !crate::plugins::hooks::weather(s, rain, thunder) {
        return;
    }
    let w = &mut s.weather;
    (w.rain, w.thunder, w.rain_time, w.thunder_time) = (rain, rain && thunder, ticks, ticks);
}
/// Tells a joining player about the current weather.
pub fn send(s: &Server, p: &crate::player::Player) {
    let w = &s.weather;
    if p.body.dim == Dim::Overworld && w.raining() {
        [event(1, 0.0), event(7, w.rain_level), event(8, w.thunder_level)].into_iter().for_each(|k| p.send(k));
    }
}

pub fn tick(s: &mut Server) {
    let mut w = s.weather.clone();
    let was = w.raining();
    let pick = |on: bool, on_time: std::ops::Range<u32>| rand::random_range(if on { on_time } else { 12000..180000 });
    for (on, time, length) in [(&mut w.rain, &mut w.rain_time, 12000..24000), (&mut w.thunder, &mut w.thunder_time, 3600..15600)] {
        match *time {
            _ if !s.rules.advance_weather => {}
            0 => *time = pick(*on, length),
            1 => (*on, *time) = (!*on, 0),
            _ => *time -= 1,
        }
    }
    if (w.rain, w.thunder) != (s.weather.rain, s.weather.thunder) && !crate::plugins::hooks::weather(s, w.rain, w.thunder) {
        (w.rain, w.thunder) = (s.weather.rain, s.weather.thunder);
    }
    let fade = |level: f32, on: bool| (level + if on { 0.01 } else { -0.01 }).clamp(0.0, 1.0);
    let old = (w.rain_level, w.thunder_level);
    (w.rain_level, w.thunder_level) = (fade(old.0, w.rain), fade(old.1, w.thunder));
    let mut news = vec![];
    if was != w.raining() {
        news.push(event(if was { 2 } else { 1 }, 0.0));
    }
    if old.0 != w.rain_level {
        news.push(event(7, w.rain_level));
    }
    if old.1 != w.thunder_level {
        news.push(event(8, w.thunder_level));
    }
    s.weather = w;
    let outside = || s.players.values().filter(|p| p.body.dim == Dim::Overworld);
    news.into_iter().map(Packet::build).for_each(|k| outside().for_each(|p| p.conn.send_bytes(k.clone())));
    if s.weather.thundering() {
        let near: Vec<BlockPos> = outside().map(|p| p.body.block_pos()).collect();
        for (x, _, z) in near {
            // about one strike per minute around each player
            if rand::random_range(0..1200) == 0 {
                let r = || rand::random_range(-96..=96);
                let (x, z) = (x + r(), z + r());
                let Some(c) = s.world(Dim::Overworld).chunk_at((x, 0, z)) else { continue };
                let at = (x, c.surface(x, z), z);
                if s.rains_on(Dim::Overworld, at) {
                    lightning(s, Dim::Overworld, [x as f64 + 0.5, at.1 as f64, z as f64 + 0.5]);
                }
            }
        }
    }
    // bolts only exist for a moment
    for w in &mut s.worlds {
        w.entities.values_mut().filter(|e| e.body.kind == entity::LIGHTNING_BOLT && e.body.age > 10).for_each(|e| e.removed = true);
    }
}

/// Strikes a point: fire, damage and noise. Returns who was hit.
pub fn lightning(s: &mut Server, dim: Dim, pos: Vec3) -> Vec<EntityId> {
    if !crate::plugins::hooks::lightning(s, dim, pos) {
        return vec![];
    }
    s.spawn(Body::new(entity::LIGHTNING_BOLT, dim, pos), Kind::Other);
    s.sound(dim, pos, sound::ENTITY_LIGHTNING_BOLT_THUNDER, 3, 10000.0, 0.8 + rand::random::<f32>() * 0.2, None);
    s.sound(dim, pos, sound::ENTITY_LIGHTNING_BOLT_IMPACT, 3, 2.0, 0.5 + rand::random::<f32>() * 0.2, None);
    crate::devices::vibration::emit(s, dim, gourd_data::game_event::LIGHTNING_STRIKE, pos, None);
    let p = crate::entity::block_pos(pos);
    if s.difficulty() >= 2 && s.block(dim, p) == 0 && info(s.block(dim, (p.0, p.1 - 1, p.2))).face_sturdy(1) {
        s.set_block(dim, p, state::FIRE);
    }
    let fires = (s.block(dim, p) == state::FIRE) as i64;
    let mut struck = vec![];
    for (id, at) in crate::projectile::living_near(s, dim, pos, 6.0) {
        if (at[0] - pos[0]).abs() <= 3.0 && (at[2] - pos[2]).abs() <= 3.0 {
            struck.push(id);
            if crate::mobs::struck(s, id) {
                continue;
            }
            ignite(s, id, 160);
            hurt(s, id, 5.0, Cause::new(damage_type::LIGHTNING_BOLT));
        }
    }
    let spared: Vec<EntityId> = crate::projectile::living_near(s, dim, pos, 15.0).into_iter().map(|n| n.0).filter(|n| !struck.contains(n)).collect();
    crate::progress::bolt(s, dim, pos, fires, &spared);
    struck
}

impl Server {
    /// Does rain fall on this block right now?
    pub fn rains_on(&self, dim: Dim, p: BlockPos) -> bool {
        dim == Dim::Overworld && self.weather.raining() && open_to_rain(self.world(dim), p)
    }
}
/// Height of the sea; far above it gets colder.
const SEA: i32 = 63;

/// Water freezes, snow piles up and cauldrons fill at one place of the chunk.
pub fn precipitation(s: &mut Server, dim: Dim, chunk: gourd_world::ChunkPos) {
    let (x, z) = (chunk.0 * 16 + rand::random_range(0..16), chunk.1 * 16 + rand::random_range(0..16));
    let w = s.world(dim);
    let Some(c) = w.chunk_at((x, 0, z)) else { return };
    let y = c.surface(x, z);
    let (top, below) = ((x, y, z), (x, y - 1, z));
    if !w.in_height(y - 1) {
        return;
    }
    let biome = c.biome(x, y, z);
    let cold = |y| gourd_worldgen::cold(biome, x, y, z, SEA);
    let (here, ground) = (c.get(x, y, z), c.get(x, y - 1, z));
    let dark = |y| c.light(x, y, z).1 < 10;
    let water = |p| info(w.get(p)).fluid_kind() == 1;
    let shore = || ![(x + 1, y - 1, z), (x - 1, y - 1, z), (x, y - 1, z + 1), (x, y - 1, z - 1)].into_iter().all(water);
    let freezes = block_of(ground).name == "water" && info(ground).fluid_source() && cold(y - 1) && dark(y - 1) && shore();
    let dim_above = dark(y);
    if freezes {
        s.set_block(dim, below, state::ICE);
    }
    if !s.weather.raining() || gourd_data::BIOMES[gourd_data::name_of("worldgen/biome", biome)]["has_precipitation"] == false {
        return;
    }
    let most = s.rules.max_snow_accumulation_height.clamp(0, 8);
    let snow = block_of(here).name == "snow";
    if most > 0 && cold(y) && dim_above && !freezes {
        let layers: i32 = prop(here, "layers").and_then(|l| l.parse().ok()).unwrap_or(0);
        if snow && layers < most {
            s.set_block(dim, top, gourd_data::with(here, "layers", &(layers + 1).to_string()));
        } else if here == 0 && holds_snow(ground) {
            s.set_block(dim, top, state::SNOW);
        }
    }
    let (name, cold) = (block_of(ground).name, cold(y - 1));
    if !name.ends_with("cauldron") || rand::random::<f32>() >= if cold { 0.1 } else { 0.05 } {
        return;
    }
    let full = if cold { "powder_snow_cauldron" } else { "water_cauldron" };
    let level: i32 = prop(ground, "level").and_then(|l| l.parse().ok()).unwrap_or(0);
    if (name == "cauldron" || name == full && level < 3)
        && let Some(b) = gourd_data::block_by_name(full)
    {
        s.set_block(dim, below, gourd_data::with(b.default, "level", &(level + 1).to_string()));
    }
}
/// Can a layer of snow lie on this?
pub fn holds_snow(ground: gourd_data::State) -> bool {
    !block_in_tag(ground, "cannot_support_snow_layer") && (block_in_tag(ground, "support_override_snow_layer") || info(ground).face_sturdy(1))
}
/// Would rain fall on this block if the weather was bad?
pub fn open_to_rain(w: &crate::world::World, p: BlockPos) -> bool {
    let Some(c) = w.chunk_at(p) else { return false };
    let biome = &gourd_data::BIOMES[gourd_data::name_of("worldgen/biome", c.biome(p.0, p.1, p.2))];
    biome["has_precipitation"] != false && !gourd_worldgen::cold(c.biome(p.0, p.1, p.2), p.0, p.1, p.2, SEA) && p.1 >= c.surface(p.0, p.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thunder_needs_rain() {
        let mut w = Weather { thunder_level: 1.0, ..Default::default() };
        assert!(!w.thundering() && !w.raining());
        w.rain_level = 1.0;
        assert!(w.thundering() && w.raining());
    }
}
