//! Commands about the world: blocks, time, rules, sounds.
use super::args::Value;
use super::{Commands, Ctx, Outcome};
use crate::rules::Rules;
use crate::weather::Weather;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, state};
use gourd_protocol::{Packet, Text};
use gourd_world::{BlockPos, Dim};

const DIFFICULTIES: [&str; 4] = ["peaceful", "easy", "normal", "hard"];
/// Names of the sound categories, in wire order.
const CATEGORIES: [&str; 11] = ["master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient", "voice", "ui"];
/// Clock times with a name.
const TIMES: [(&str, u64); 4] = [("day", 1000), ("noon", 6000), ("night", 13000), ("midnight", 18000)];

pub fn register(c: &mut Commands) {
    c.add("setblock", 2, "Changes a block").on("<pos:pos> <block:block> [mode:replace|keep|destroy|strict]", |c| {
        let (pos, block, dim) = (c.loaded_pos("pos")?, c.block("block").ok_or("Expected a block")?, c.origin().dim);
        if !place(c, dim, pos, block, c.word("mode").and_then(Mode::parse).unwrap_or(Mode::Replace)) {
            return Err("The block did not change".into());
        }
        c.done(format!("Changed the block at {} {} {}", pos.0, pos.1, pos.2))
    });
    c.add("fill", 2, "Fills an area with blocks")
        .on("<from:pos> <to:pos> <block:block> [mode:replace|keep|destroy|hollow|outline|strict]", fill)
        .on("<from:pos> <to:pos> <block:block> replace <filter:blocks> [mode:destroy|hollow|outline|strict]", fill);
    c.add("clone", 2, "Copies an area")
        .on("<from:pos> <to:pos> <destination:pos> [mode:replace|masked]", clone)
        .on("<from:pos> <to:pos> <destination:pos> filtered <filter:blocks>", clone);
    c.add("summon", 2, "Spawns an entity").on("<entity:entity_type@mobs> [pos:vec3]", |c| {
        let kind = c.id("entity").ok_or("Expected an entity type")?;
        let (dim, pos) = (c.origin().dim, c.vec3("pos").unwrap_or(c.origin().pos));
        let name = super::select::title_case(gourd_data::entity_type(kind).name);
        let at = crate::entity::block_pos(pos);
        if !summonable().any(|e| e.id == kind) {
            return Err(format!("{name} can't be summoned").into());
        }
        if !c.s.world(dim).loaded(at) || pos[1].abs() > 2e7 {
            return Err("That position is not loaded".into());
        }
        let id = crate::mobs::spawn_mob(c.s, dim, pos, kind).ok_or(format!("Unable to summon {name}"))?;
        c.done(format!("Summoned {}", c.s.name_of(id)))
    });

    c.add("time", 2, "Changes or shows the time")
        .on("set <time:time>", |c| {
            let t = c.int("time").unwrap_or(0) as u64;
            set_time(c, t)
        })
        .on(&format!("set <name:{}>", TIMES.map(|t| t.0).join("|")), |c| {
            let at = TIMES.iter().find(|t| Some(t.0) == c.word("name")).map_or(0, |t| t.1);
            // onwards to the next time it is that late, so moon and day count never go back
            let next = c.s.day_time - c.s.day_time % 24000 + at;
            set_time(c, if next < c.s.day_time { next + 24000 } else { next })
        })
        .on("add <time:time>", |c| {
            let t = c.s.day_time + c.int("time").unwrap_or(0) as u64;
            set_time(c, t)
        })
        .on("<state:pause|resume>", |c| {
            let on = c.word("state") == Some("resume");
            set_rule(c, "advance_time", &on.to_string())
        })
        .on("query <what:daytime|gametime|day>", |c| {
            c.tell(match c.word("what") {
                Some("gametime") => format!("The game time is {}", c.s.game_time),
                Some("day") => format!("It is day {}", c.s.day_time / 24000),
                _ => format!("The time is {}", c.s.day_time % 24000),
            })
        });
    c.add("weather", 2, "Changes the weather").on("<kind:clear|rain|thunder> [duration:time(1)]", |c| {
        let (kind, text) = match c.word("kind") {
            Some("clear") => (Weather::Clear, "clear"),
            Some("rain") => (Weather::Rain, "rainy"),
            _ => (Weather::Thunder, "stormy"),
        };
        crate::weather::set(c.s, kind, c.int("duration"));
        c.done(format!("The weather is now {text}"))
    });
    c.add("difficulty", 2, "Changes or shows the difficulty").on(&format!("[level:{}]", DIFFICULTIES.join("|")), |c| {
        let Some(d) = c.word("level").map(str::to_owned) else {
            return c.tell(format!("The difficulty is {}", DIFFICULTIES[c.s.difficulty() as usize]));
        };
        c.s.config.persist("difficulty", d.as_str());
        c.s.config.difficulty = d;
        let level = c.s.difficulty();
        c.s.broadcast(Packet::new(s2c::CHANGE_DIFFICULTY).varint(level).bool(false));
        c.done(format!("The difficulty is now {}", DIFFICULTIES[level as usize]))
    });
    let rules = |number| Rules::ALL.iter().filter(|r| r.1 == number).map(|r| r.0).collect::<Vec<_>>().join("|");
    c.add("gamerule", 2, "Changes or shows game rules")
        .on(&format!("<rule:{}> [value:bool]", rules(false)), gamerule)
        .on(&format!("<rule:{}> [value:int(-1..)]", rules(true)), gamerule);
    c.add("seed", 2, "Shows the world seed").on("", |c| {
        let seed = c.s.config.seed.clone();
        let mut t = Text::plain(seed.as_str()).color("green");
        t.0["click_event"] = serde_json::json!({ "action": "copy_to_clipboard", "value": seed });
        c.tell(Text::plain("Seed: ").append(t))
    });
    c.add("setworldspawn", 2, "Sets where new players start").on("[pos:pos]", |c| {
        let o = c.origin();
        if o.dim != Dim::Overworld {
            return Err("The world spawn must be in the overworld".into());
        }
        let pos = c.block_pos("pos").unwrap_or_else(|| crate::entity::block_pos(o.pos));
        if !c.s.world(o.dim).in_height(pos.1) {
            return Err("That position is out of this world!".into());
        }
        c.s.spawn = pos;
        c.s.broadcast(c.s.spawn_packet());
        c.done(format!("Set the world spawn to {} {} {}", pos.0, pos.1, pos.2))
    });
    let categories = CATEGORIES.join("|");
    c.add("playsound", 2, "Plays a sound").on(
        &format!(
            "<sound:id@sounds> [category:{categories}] [targets:players] [pos:vec3] [volume:float(0..)] [pitch:float(0..2)] [min_volume:float(0..1)]"
        ),
        playsound,
    );
    c.add("particle", 2, "Shows particles")
        .on("<particle:particle> [pos:vec3]", particle)
        .on("<particle:particle> <pos:vec3> <delta:delta> <speed:float(0..)> <count:int(0..)> [mode:normal|force] [viewers:players]", particle);
}

pub fn summonable() -> impl Iterator<Item = &'static gourd_data::Entity> {
    gourd_data::entity_types().iter().filter(|e| e.supers.contains(&"Mob"))
}

fn set_time(c: &mut Ctx, time: u64) -> Outcome {
    c.s.day_time = time;
    c.s.broadcast(c.s.time_packet());
    c.done(format!("Set the time to {}", time % 24000))
}

fn gamerule(c: &mut Ctx) -> Outcome {
    let rule = c.word("rule").unwrap_or_default().to_owned();
    match c.word("value").map(str::to_owned) {
        Some(v) => set_rule(c, &rule, &v),
        None => c.tell(format!("{rule} is {}", c.s.rules.get(&rule).unwrap_or_default())),
    }
}
fn set_rule(c: &mut Ctx, rule: &str, value: &str) -> Outcome {
    if value == "-1" && rule != "fire_spread_radius_around_player" || !c.s.rules.set(rule, value) {
        return Err(format!("Invalid value for {rule}").into());
    }
    c.s.rules.save(&c.s.config);
    match rule {
        "advance_time" => c.s.broadcast(c.s.time_packet()),
        "immediate_respawn" => {
            let on = c.s.rules.immediate_respawn as i32 as f32;
            c.s.broadcast(Packet::new(s2c::GAME_EVENT).u8(11).f32(on));
        }
        "pvp" => {
            c.s.config.pvp = c.s.rules.pvp;
            c.s.config.persist("pvp", c.s.rules.pvp);
        }
        _ => {}
    }
    c.done(format!("{rule} is now {value}"))
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Replace,
    Keep,
    Destroy,
    Hollow,
    Outline,
    Strict,
}
impl Mode {
    fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "replace" => Mode::Replace,
            "keep" => Mode::Keep,
            "destroy" => Mode::Destroy,
            "hollow" => Mode::Hollow,
            "outline" => Mode::Outline,
            "strict" => Mode::Strict,
            _ => return None,
        })
    }
}
fn is_air(s: State) -> bool {
    gourd_data::info(s).is(gourd_data::flag::AIR)
}
/// Places one block; false if nothing changed.
fn place(c: &mut Ctx, dim: Dim, pos: BlockPos, block: State, mode: Mode) -> bool {
    let old = c.s.block(dim, pos);
    match mode {
        Mode::Keep if !is_air(old) => return false,
        Mode::Destroy if !is_air(old) => {
            crate::loot::drop_block(c.s, dim, pos, old);
            c.s.level_event(dim, pos, 2001, old as i32, None);
        }
        Mode::Strict => return c.s.world_mut(dim).set_raw(pos, block) != block,
        _ => {}
    }
    c.s.set_block(dim, pos, block) != block
}

/// A box of blocks, corners included.
#[derive(Clone, Copy)]
struct Area {
    min: BlockPos,
    max: BlockPos,
}
impl Area {
    fn new(a: BlockPos, b: BlockPos) -> Self {
        Self { min: (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2)), max: (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)) }
    }
    fn size(&self) -> i64 {
        let d = |a: i32, b: i32| b as i64 - a as i64 + 1;
        d(self.min.0, self.max.0).saturating_mul(d(self.min.1, self.max.1)).saturating_mul(d(self.min.2, self.max.2))
    }
    fn blocks(self) -> impl Iterator<Item = BlockPos> {
        let Area { min, max } = self;
        (min.1..=max.1).flat_map(move |y| (min.2..=max.2).flat_map(move |z| (min.0..=max.0).map(move |x| (x, y, z))))
    }
    fn on_edge(&self, p: BlockPos) -> bool {
        p.0 == self.min.0 || p.0 == self.max.0 || p.1 == self.min.1 || p.1 == self.max.1 || p.2 == self.min.2 || p.2 == self.max.2
    }
    /// Refuses areas that are too big or not loaded.
    fn check(&self, c: &Ctx, dim: Dim) -> Outcome {
        let (n, max) = (self.size(), c.s.rules.max_block_modifications as i64);
        if n > max {
            return Err(format!("Too many blocks: at most {max}, this area has {n}").into());
        }
        let w = c.s.world(dim);
        if !w.in_height(self.min.1) || !w.in_height(self.max.1) {
            return Err("That position is out of this world!".into());
        }
        let mut chunks = (self.min.0 >> 4..=self.max.0 >> 4).flat_map(|x| (self.min.2 >> 4..=self.max.2 >> 4).map(move |z| (x, z)));
        if chunks.all(|p| w.chunks.contains_key(&p)) { Ok(()) } else { Err("Part of that area is not loaded".into()) }
    }
}
fn area(c: &Ctx) -> Result<Area, Text> {
    let pos = |n| c.block_pos(n).ok_or(Text::plain("Expected a position"));
    Ok(Area::new(pos("from")?, pos("to")?))
}

fn fill(c: &mut Ctx) -> Outcome {
    let (area, dim, block) = (area(c)?, c.origin().dim, c.block("block").ok_or("Expected a block")?);
    area.check(c, dim)?;
    let (mode, filter) = (c.word("mode").and_then(Mode::parse).unwrap_or(Mode::Replace), c.filter("filter"));
    let mut n = 0;
    for p in area.blocks() {
        let block = match mode {
            Mode::Outline if !area.on_edge(p) => continue,
            Mode::Hollow if !area.on_edge(p) => state::AIR,
            _ => block,
        };
        if filter.as_ref().is_none_or(|f| f.matches(c.s.block(dim, p))) && place(c, dim, p, block, mode) {
            n += 1;
        }
    }
    if n == 0 { Err("No blocks changed".into()) } else { c.done(format!("Changed {n} blocks")) }
}

fn clone(c: &mut Ctx) -> Outcome {
    let (from, dim, to) = (area(c)?, c.origin().dim, c.block_pos("destination").ok_or("Expected a position")?);
    let d = (to.0 - from.min.0, to.1 - from.min.1, to.2 - from.min.2);
    let shift = |p: BlockPos| (p.0 + d.0, p.1 + d.1, p.2 + d.2);
    from.check(c, dim)?;
    Area { min: to, max: shift(from.max) }.check(c, dim)?;
    let (masked, filter) = (c.word("mode") == Some("masked"), c.filter("filter"));
    let keep = |s: State| !(masked && is_air(s)) && filter.as_ref().is_none_or(|f| f.matches(s));
    // read everything first, the areas may overlap
    let w = c.s.world(dim);
    let copy: Vec<_> = from
        .blocks()
        .map(|p| (shift(p), w.get(p), w.chunk_at(p).and_then(|ch| ch.block_entities.get(&p)).cloned()))
        .filter(|(_, s, _)| keep(*s))
        .collect();
    let mut n = 0;
    for (p, s, entity) in copy {
        n += (c.s.set_block(dim, p, s) != s || entity.is_some()) as i32;
        if let Some(e) = entity
            && let Some(ch) = c.s.world_mut(dim).chunk_at_mut(p)
        {
            ch.block_entities.insert(p, e);
        }
    }
    if n == 0 { Err("No blocks changed".into()) } else { c.done(format!("Copied {n} blocks")) }
}

fn playsound(c: &mut Ctx) -> Outcome {
    let sound = c.str("sound").unwrap_or_default();
    let category = CATEGORIES.iter().position(|n| Some(*n) == c.word("category")).unwrap_or(0);
    let targets = c.targets("targets")?;
    let float = |n: &str, d: f64| c.float(n).unwrap_or(d) as f32;
    let (volume, pitch, min_volume) = (float("volume", 1.0), float("pitch", 1.0), float("min_volume", 0.0));
    let (dim, at) = (c.origin().dim, c.vec3("pos"));
    let range = 16.0 * volume.max(1.0) as f64;
    let mut heard = vec![];
    for id in targets {
        let Some(p) = c.s.players.get(&id) else { continue };
        let ear = p.body.eye();
        let mut pos = at.unwrap_or(p.body.pos);
        let (far, mut volume) = (crate::entity::distance(ear, pos), volume);
        if p.body.dim != dim && at.is_some() || far > range {
            if min_volume <= 0.0 {
                continue;
            }
            // too far away: play it quietly from the right direction
            pos = std::array::from_fn(|i| ear[i] + (pos[i] - ear[i]) / far.max(1e-6) * 2.0);
            volume = min_volume;
        }
        let k = Packet::new(s2c::SOUND);
        let k = match gourd_data::id_of("sound_event", &sound) {
            Some(i) => k.varint(i as i32 + 1),
            None => k.varint(0).string(&if sound.contains(':') { sound.clone() } else { format!("minecraft:{sound}") }).bool(false),
        };
        let [x, y, z] = pos.map(|v| (v * 8.0) as i32);
        p.send(k.varint(category as i32).i32(x).i32(y).i32(z).f32(volume).f32(pitch).i64(rand::random()));
        heard.push(id);
    }
    if heard.is_empty() { Err("Nobody is close enough to hear it".into()) } else { c.done(format!("Played {sound} to {}", c.names(&heard))) }
}

fn particle(c: &mut Ctx) -> Outcome {
    let Some(Value::Particle(bytes)) = c.value("particle") else { return Err("Expected a particle".into()) };
    let (dim, pos) = (c.origin().dim, c.vec3("pos").unwrap_or(c.origin().pos));
    // how far they spread, so relative values start from zero
    let delta = match c.value("delta") {
        Some(Value::Pos(d)) => d.map(|v| v.on(0.0) as f32),
        _ => [0.0; 3],
    };
    let (speed, count, force) = (c.float("speed").unwrap_or(0.0) as f32, c.int("count").unwrap_or(0), c.word("mode") == Some("force"));
    let mut p = Packet::new(s2c::LEVEL_PARTICLES).bytes(bytes).bool(force).bool(force);
    p = pos.iter().fold(p, |p, v| p.f64(*v));
    p = delta.iter().fold(p, |p, v| p.f32(*v)).f32(speed).f32(speed).f32(speed);
    let packet = p.varint(count).varint(0).build();
    let viewers = if c.value("viewers").is_some() { c.targets("viewers")? } else { c.s.players.keys().copied().collect() };
    let range = if force { 512.0 } else { 32.0 };
    let mut seen = 0;
    for p in viewers.iter().filter_map(|i| c.s.players.get(i)) {
        if p.body.dim == dim && crate::entity::distance(p.body.pos, pos) <= range {
            p.conn.send_bytes(packet.clone());
            seen += 1;
        }
    }
    if seen == 0 { Err("Nobody is close enough to see it".into()) } else { c.done("Showed particles") }
}
