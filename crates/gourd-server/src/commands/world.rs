//! Commands about the world: blocks, time, rules, sounds.
use super::args::Value;
use super::{Commands, Ctx, Outcome, data, functions::full, nbt};
use crate::entity::{EntityId, Vec3};
use crate::rules::Rules;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, entity, state};
use gourd_protocol::{ItemStack, Nbt, Packet, Text, compound};
use gourd_world::{BlockPos, Dim};

const DIFFICULTIES: [&str; 4] = ["peaceful", "easy", "normal", "hard"];
/// Names of the sound categories, in wire order.
pub(super) const CATEGORIES: [&str; 11] = ["master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient", "voice", "ui"];
/// Clock times with a name.
pub(super) const TIMES: [(&str, u64); 6] =
    [("day", 1000), ("noon", 6000), ("night", 13000), ("midnight", 18000), ("roll_village_siege", 18000), ("wake_up_from_sleep", 0)];

pub fn register(c: &mut Commands) {
    c.add("setblock", 2, "Changes a block").on("<pos:pos> <block:block> [mode:replace|keep|destroy|strict]", |c| {
        let (pos, block, dim) = (c.loaded_pos("pos")?, c.block("block"), c.origin().dim);
        if !place(c.s, dim, pos, block, c.word("mode").and_then(Mode::parse).unwrap_or(Mode::Replace)) {
            return Err(tr!("commands.setblock.failed"));
        }
        c.done(tr!("commands.setblock.success", pos.0, pos.1, pos.2), 1)
    });
    c.add("fill", 2, "Fills an area with blocks")
        .on("<from:pos> <to:pos> <block:block> [mode:replace|keep|destroy|hollow|outline|strict]", fill)
        .on("<from:pos> <to:pos> <block:block> replace <filter:blocks> [mode:destroy|hollow|outline|strict]", fill);
    let mut b = c.add("clone", 2, "Copies an area");
    for from in ["", "from <sourceDimension:dimension> "] {
        for to in ["", "to <targetDimension:dimension> "] {
            for strict in ["", "<strict> "] {
                let base = format!("{from}<begin:pos> <end:pos> {to}<destination:pos> {strict}");
                b = b
                    .on(base.trim_end(), clone)
                    .on(&format!("{base}<filtering:replace|masked> [mode:force|move|normal]"), clone)
                    .on(&format!("{base}filtered <filter:blocks> [mode:force|move|normal]"), clone);
            }
        }
    }
    c.add("summon", 2, "Spawns an entity").on("<entity:entity_type@mobs> [pos:vec3] [nbt:nbt]", |c| {
        let id = summon(c, c.id("entity").unwrap_or(0), c.nbt("nbt"), c.vec3("pos").unwrap_or(c.origin().pos))?;
        c.done(tr!("commands.summon.success", c.name(id)), 1)
    });

    let mut b = c.add("time", 2, "Changes or shows the time").on("query gametime", |c| {
        let t = c.s.game_time;
        c.tell(tr!("commands.time.query.gametime", t as i64), (t % i32::MAX as u64) as i32)
    });
    for of in ["", "of <clock:clock> "] {
        b = b
            .on(&format!("{of}set <time:time>"), |c| {
                let (clock, t) = (clock(c)?, c.int("time").unwrap_or(0));
                if c.s.day_time == t as u64 {
                    return Err(tr!("commands.time.set.already_at_time", clock, t));
                }
                set_time(c, t as u64)
            })
            .on(&format!("{of}set <timemarker:id@time_markers>"), |c| {
                let (clock, name) = (clock(c)?, full(c.str("timemarker")));
                let Some((_, at)) = TIMES.iter().find(|t| gourd_data::strip_ns(&name) == t.0) else {
                    return Err(tr!("commands.time.no_time_marker_found", name, clock));
                };
                // onwards to the next time it is that late, so moon and day count never go back
                let next = c.s.day_time - c.s.day_time % 24000 + at;
                let next = if next < c.s.day_time { next + 24000 } else { next };
                if next == c.s.day_time {
                    return Err(tr!("commands.time.set.already_at_time_marker", clock, name));
                }
                move_time(c.s, next);
                c.done(tr!("commands.time.set.time_marker", clock, name), next as i64 % i32::MAX as i64)
            })
            .on(&format!("{of}add <time:time(-2147483648)>"), |c| {
                clock(c)?;
                let t = c.s.day_time.saturating_add_signed(c.int("time").unwrap_or(0) as i64);
                set_time(c, t)
            })
            .on(&format!("{of}<state:pause|resume>"), |c| {
                let (clock, pause) = (clock(c)?, c.word("state") == Some("pause"));
                if c.s.clock.paused == pause {
                    let how = if pause { "already_paused" } else { "already_running" };
                    return Err(tr!(&format!("commands.time.pause.{how}"), clock));
                }
                c.s.clock.paused = pause;
                c.s.broadcast(c.s.time_packet());
                c.done(tr!(if pause { "commands.time.pause" } else { "commands.time.resume" }, clock), 1)
            })
            .on(&format!("{of}rate <rate:float(0.00001..1000)>"), |c| {
                let (clock, rate) = (clock(c)?, c.float("rate").unwrap_or(1.0) as f32);
                if c.s.clock.rate == rate {
                    return Err(tr!("commands.time.rate.already_same", clock, decimal(rate)));
                }
                c.s.clock.rate = rate;
                c.s.broadcast(c.s.time_packet());
                c.done(tr!("commands.time.rate", clock, decimal(rate)), 1)
            })
            .on(&format!("{of}query time"), |c| {
                let (clock, t) = (clock(c)?, c.s.day_time as i64);
                c.tell(tr!("commands.time.query.absolute", clock, t), t % i32::MAX as i64)
            })
            .on(&format!("{of}query <timeline:timeline> [what:=repetition]"), |c| {
                clock(c)?;
                let line = gourd_data::name_of("timeline", c.id("timeline").unwrap_or(0));
                let period = match line {
                    "moon" => 192000,
                    "early_game" => i64::MAX,
                    _ => 24000,
                };
                let t = c.s.day_time as i64;
                let (key, n) = if c.has("what") { ("timeline.repetitions", t / period) } else { ("timeline", t % period) };
                c.tell(tr!(&format!("commands.time.query.{key}"), full(line), n), n % i32::MAX as i64)
            });
    }
    c.add("weather", 2, "Changes the weather").on("<kind:clear|rain|thunder> [duration:time(1)]", |c| {
        let kind = c.word("kind").unwrap_or("clear");
        let duration = c.int("duration");
        crate::weather::set(c.s, kind != "clear", kind == "thunder", duration.unwrap_or(0) as u32);
        c.done(tr!(&format!("commands.weather.set.{kind}")), duration.unwrap_or(-1))
    });
    c.add("difficulty", 2, "Changes or shows the difficulty").on(&format!("[level:{}]", DIFFICULTIES.join("|")), |c| {
        let (old, name) = (c.s.difficulty(), |d: i32| tr!(&format!("options.difficulty.{}", DIFFICULTIES[d as usize])));
        let Some(d) = c.word("level") else { return c.tell(tr!("commands.difficulty.query", name(old)), old) };
        if d == DIFFICULTIES[old as usize] {
            return Err(tr!("commands.difficulty.failure", name(old)));
        }
        c.s.config.persist("difficulty", d);
        c.s.config.difficulty = d.to_owned();
        let level = c.s.difficulty();
        c.s.broadcast(Packet::new(s2c::CHANGE_DIFFICULTY).varint(level).bool(false));
        c.done(tr!("commands.difficulty.success", name(level)), 0)
    });
    let rules = |number| Rules::ALL.iter().filter(|r| r.1 == number).map(|r| r.0).collect::<Vec<_>>().join("|");
    c.add("gamerule", 2, "Changes or shows game rules")
        .on(&format!("<rule:{}> [value:bool]", rules(false)), gamerule)
        .on(&format!("<rule:{}> [value:int(-1..)]", rules(true)), gamerule);
    c.add("seed", 2, "Shows the world seed").on("", |c| {
        let seed = c.s.config.seed.clone();
        let mut t = Text::plain(seed.as_str()).color("green");
        t.0["click_event"] = serde_json::json!({ "action": "copy_to_clipboard", "value": seed });
        c.tell(tr!("commands.seed.success", super::brackets(t)), seed.parse::<i64>().unwrap_or(0) as i32)
    });
    c.add("setworldspawn", 2, "Sets where new players start").on("[pos:pos] [rotation:rotation]", |c| {
        let o = c.origin();
        if o.dim != Dim::Overworld {
            return Err("Can only set the world spawn for overworld".into());
        }
        let pos = c.block_pos("pos").unwrap_or_else(|| crate::entity::block_pos(o.pos));
        if !c.s.world(o.dim).in_height(pos.1) {
            return Err(tr!("argument.pos.outofworld"));
        }
        let (yaw, pitch) = c.rotation("rotation").unwrap_or((0.0, 0.0));
        (c.s.spawn, c.s.spawn_look) = (pos, (yaw, pitch));
        c.s.broadcast(c.s.spawn_packet());
        c.done(tr!("commands.setworldspawn.success", pos.0, pos.1, pos.2, decimal(yaw), decimal(pitch), "minecraft:overworld"), 1)
    });
    let categories = CATEGORIES.join("|");
    c.add("playsound", 2, "Plays a sound").on(
        &format!(
            "<sound:id@sounds> [category:{categories}] [targets:players] [pos:vec3] [volume:float(0..)] [pitch:float(0..2)] [minVolume:float(0..1)]"
        ),
        playsound,
    );
    c.add("particle", 2, "Shows particles")
        .on("<name:particle> [pos:vec3]", particle)
        .on("<name:particle> <pos:vec3> <delta:delta> <speed:float(0..)> <count:int(0..)> [mode:normal|force] [viewers:players]", particle);
}

/// A number the way Java prints it: `1.0`.
pub(super) fn decimal(v: f32) -> String {
    format!("{v:?}")
}

pub fn summonable() -> impl Iterator<Item = &'static gourd_data::Entity> {
    gourd_data::entity_types().iter().filter(|e| !matches!(e.id, entity::PLAYER | entity::FISHING_BOBBER))
}
/// Makes an entity; mobs get random looks and equipment unless their data says otherwise.
pub(super) fn summon(c: &mut Ctx, kind: u16, data: Option<&Nbt>, pos: Vec3) -> Result<EntityId, Text> {
    let dim = c.origin().dim;
    if !summonable().any(|e| e.id == kind) {
        return Err(tr!("entity.not_summonable", full(gourd_data::entity_type(kind).name)));
    }
    if pos[0].abs() > 3e7 || pos[2].abs() > 3e7 || pos[1].abs() > 2e7 {
        return Err(tr!("commands.summon.invalidPosition"));
    }
    let t = gourd_data::entity_type(kind);
    if c.s.difficulty() == 0 && t.category == "monster" && !matches!(kind, entity::SHULKER | entity::PIGLIN) {
        return Err(tr!("commands.summon.failed.peaceful"));
    }
    if !c.s.world(dim).loaded(crate::entity::block_pos(pos)) {
        return Err(tr!("argument.pos.unloaded"));
    }
    let mut n = data.cloned().unwrap_or_else(|| compound! {});
    n.set("id", full(t.name));
    n.set("Pos", pos.map(Nbt::Double).to_vec());
    if kind == entity::LIGHTNING_BOLT {
        crate::weather::lightning(c.s, dim, pos);
        let bolts = c.s.world(dim).entities.values().filter(|e| e.body.kind == kind).map(|e| e.body.id);
        return bolts.max().ok_or_else(|| tr!("commands.summon.failed"));
    }
    let id = crate::mobs::spawn_nbt(c.s, dim, &n).ok_or_else(|| tr!("commands.summon.failed"))?;
    Ok(id)
}

/// The clock of an argument, or of where the command runs. The End's has no use yet and doesn't run.
fn clock(c: &Ctx) -> Result<Text, Text> {
    let end = match c.id("clock") {
        Some(id) => Some(id) != gourd_data::id_of("world_clock", "overworld"),
        None => c.origin().dim == Dim::End,
    };
    if end { Err(tr!("commands.time.no_default_clock", "minecraft:the_end")) } else { Ok("minecraft:overworld".into()) }
}
fn move_time(s: &mut Server, time: u64) {
    s.day_time = time;
    s.broadcast(s.time_packet());
}
fn set_time(c: &mut Ctx, time: u64) -> Outcome {
    move_time(c.s, time);
    c.done(tr!("commands.time.set.absolute", "minecraft:overworld", time as i64), time as i64 % i32::MAX as i64)
}

fn gamerule(c: &mut Ctx) -> Outcome {
    let rule = c.word("rule").unwrap_or_default();
    let number = |v: &str| v.parse().unwrap_or((v == "true") as i32);
    let old = c.s.rules.get(rule).unwrap_or_default();
    match c.word("value") {
        None => c.tell(tr!("commands.gamerule.query", rule, old.as_str()), number(&old)),
        Some(v) if v == old => Err(tr!("commands.gamerule.not_set", rule, v)),
        Some(v) => set_rule(c, rule, v).and(Ok(number(v))),
    }
}
fn set_rule(c: &mut Ctx, rule: &str, value: &str) -> Outcome {
    let low = match rule {
        "fire_spread_radius_around_player" => -1,
        "max_block_modifications" => 1,
        _ => 0,
    };
    if rule == "max_snow_accumulation_height" && value.parse::<i32>().is_ok_and(|v| v > 8) {
        return Err(tr!("argument.integer.big", 8, value));
    }
    if value.parse::<i32>().is_ok_and(|v| v < low) || !c.s.rules.set(rule, value) {
        return Err(tr!("argument.integer.low", low, value));
    }
    if let Err(e) = c.s.rules.save(&*c.s.storage) {
        tracing::error!("could not save the game rules: {e:#}");
    }
    match rule {
        "advance_time" => c.s.broadcast(c.s.time_packet()),
        "immediate_respawn" => {
            let on = c.s.rules.immediate_respawn as i32 as f32;
            c.s.broadcast(Packet::new(s2c::GAME_EVENT).u8(11).f32(on));
        }
        "limited_crafting" => {
            let on = c.s.rules.limited_crafting as i32 as f32;
            c.s.broadcast(Packet::new(s2c::GAME_EVENT).u8(12).f32(on));
        }
        "reduced_debug_info" => {
            let event = if c.s.rules.reduced_debug_info { 22 } else { 23 };
            c.s.players.values().for_each(|p| p.send(Packet::new(s2c::ENTITY_EVENT).i32(p.body.id).u8(event)));
        }
        "pvp" => {
            c.s.config.pvp = c.s.rules.pvp;
            c.s.config.persist("pvp", c.s.rules.pvp);
        }
        _ => {}
    }
    c.done(tr!("commands.gamerule.set", rule, value), 1)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Replace,
    Keep,
    Destroy,
    Hollow,
    Outline,
    Strict,
}
impl Mode {
    pub(super) fn parse(s: &str) -> Option<Mode> {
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
/// Places one block with its data; false if nothing changed.
pub(super) fn place(s: &mut Server, dim: Dim, pos: BlockPos, (block, data): (State, Option<&Nbt>), mode: Mode) -> bool {
    let old = s.block(dim, pos);
    let mut changed = false;
    match mode {
        Mode::Keep if !is_air(old) => return false,
        Mode::Destroy if !is_air(old) => {
            s.destroy_block(dim, pos, true);
            changed = true;
        }
        _ => {}
    }
    // containers are emptied first, or they would drop what is inside
    if old != block
        && let Some(b) = s.world_mut(dim).chunk_at_mut(pos).and_then(|c| c.block_entities.get_mut(&pos))
    {
        b.items.iter_mut().for_each(|i| *i = ItemStack::EMPTY);
    }
    changed |= if mode == Mode::Strict { s.world_mut(dim).set_raw(pos, block) != block } else { s.set_block(dim, pos, block) != block };
    if let Some(n) = data {
        let before = data::block_nbt(s, dim, pos);
        if before.is_none_or(|b| !nbt::matches(n, &b)) {
            changed |= data::set_block_nbt(s, dim, pos, n.clone());
        }
    }
    changed
}

/// A box of blocks, corners included.
#[derive(Clone, Copy)]
pub(super) struct Area {
    pub min: BlockPos,
    pub max: BlockPos,
}
impl Area {
    pub fn new(a: BlockPos, b: BlockPos) -> Self {
        Self { min: (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2)), max: (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)) }
    }
    pub fn size(&self) -> i64 {
        let d = |a: i32, b: i32| b as i64 - a as i64 + 1;
        d(self.min.0, self.max.0).saturating_mul(d(self.min.1, self.max.1)).saturating_mul(d(self.min.2, self.max.2))
    }
    pub fn blocks(self) -> impl Iterator<Item = BlockPos> {
        let Area { min, max } = self;
        (min.1..=max.1).flat_map(move |y| (min.2..=max.2).flat_map(move |z| (min.0..=max.0).map(move |x| (x, y, z))))
    }
    fn on_edge(&self, p: BlockPos) -> bool {
        p.0 == self.min.0 || p.0 == self.max.0 || p.1 == self.min.1 || p.1 == self.max.1 || p.2 == self.min.2 || p.2 == self.max.2
    }
    fn meets(&self, o: &Area) -> bool {
        let apart = |a: (i32, i32), b: (i32, i32)| a.1 < b.0 || b.1 < a.0;
        !(apart((self.min.0, self.max.0), (o.min.0, o.max.0))
            || apart((self.min.1, self.max.1), (o.min.1, o.max.1))
            || apart((self.min.2, self.max.2), (o.min.2, o.max.2)))
    }
    pub fn chunks(&self) -> impl Iterator<Item = (i32, i32)> + use<> {
        let (z0, z1) = (self.min.2 >> 4, self.max.2 >> 4);
        (self.min.0 >> 4..=self.max.0 >> 4).flat_map(move |x| (z0..=z1).map(move |z| (x, z)))
    }
    /// Refuses areas that are too big or not loaded; `key` is the message for the former.
    pub fn check(&self, c: &Ctx, dim: Dim, key: &str) -> Result<(), Text> {
        let (n, max) = (self.size(), c.s.rules.max_block_modifications as i64);
        if n > max {
            return Err(tr!(key, max, n));
        }
        let w = c.s.world(dim);
        if !w.in_height(self.min.1) || !w.in_height(self.max.1) {
            return Err(tr!("argument.pos.outofworld"));
        }
        if self.chunks().all(|p| w.chunks.contains_key(&p)) { Ok(()) } else { Err(tr!("argument.pos.unloaded")) }
    }
}
/// The area between two arguments.
pub(super) fn area(c: &Ctx, from: &str, to: &str) -> Area {
    Area::new(c.block_pos(from).unwrap_or_default(), c.block_pos(to).unwrap_or_default())
}

fn fill(c: &mut Ctx) -> Outcome {
    let (area, dim, (block, data)) = (area(c, "from", "to"), c.origin().dim, c.block("block"));
    area.check(c, dim, "commands.fill.toobig")?;
    let (mode, filter) = (c.word("mode").and_then(Mode::parse).unwrap_or(Mode::Replace), c.filter("filter"));
    let inside = match mode {
        Mode::Replace | Mode::Strict => Some((block, data)),
        Mode::Hollow => Some((state::AIR, None)),
        _ => None,
    };
    let inside = inside.filter(|b| b.1.is_none() && filter.is_none());
    let quick = inside.and_then(|b| super::bulk::fill_inside(c.s, dim, area, b.0, |s, p| place(s, dim, p, b, mode)));
    let mut n = quick.unwrap_or(0);
    for p in area.blocks().filter(|p| quick.is_none() || area.on_edge(*p)) {
        let block = match mode {
            Mode::Outline if !area.on_edge(p) => continue,
            Mode::Hollow if !area.on_edge(p) => (state::AIR, None),
            _ => (block, data),
        };
        if filter.is_none_or(|f| f.matches_at(c.s.world(dim), p)) && place(c.s, dim, p, block, mode) {
            n += 1;
        }
    }
    if n == 0 { Err(tr!("commands.fill.failed")) } else { c.done(tr!("commands.fill.success", n), n) }
}

fn clone(c: &mut Ctx) -> Outcome {
    let here = c.origin().dim;
    let (dim, to_dim) = (c.dim("sourceDimension").unwrap_or(here), c.dim("targetDimension").unwrap_or(here));
    let (from, to) = (area(c, "begin", "end"), c.block_pos("destination").unwrap_or_default());
    let d = (to.0 - from.min.0, to.1 - from.min.1, to.2 - from.min.2);
    let shift = |p: BlockPos| (p.0 + d.0, p.1 + d.1, p.2 + d.2);
    let target = Area { min: to, max: shift(from.max) };
    let (mode, strict) = (c.word("mode").unwrap_or("normal"), c.has("strict"));
    if mode == "normal" && dim == to_dim && from.meets(&target) {
        return Err(tr!("commands.clone.overlap"));
    }
    from.check(c, dim, "commands.clone.toobig")?;
    target.check(c, to_dim, "commands.clone.toobig")?;
    let (masked, filter) = (c.word("filtering") == Some("masked"), c.filter("filter"));
    // read everything first, the areas may overlap
    let w = c.s.world(dim);
    let copy: Vec<_> = from
        .blocks()
        .filter(|p| !(masked && is_air(w.get(*p))) && filter.is_none_or(|f| f.matches_at(w, *p)))
        .map(|p| (p, w.get(p), data::block_nbt(c.s, dim, p)))
        .collect();
    let how = if strict { Mode::Strict } else { Mode::Replace };
    if mode == "move" {
        for (p, ..) in &copy {
            place(c.s, dim, *p, (state::AIR, None), how);
        }
    }
    let n = copy.len();
    for (p, s, data) in copy {
        place(c.s, to_dim, shift(p), (s, data.as_ref()), how);
    }
    if n == 0 { Err(tr!("commands.clone.failed")) } else { c.done(tr!("commands.clone.success", n), n) }
}

fn playsound(c: &mut Ctx) -> Outcome {
    let sound = c.str("sound");
    let category = CATEGORIES.iter().position(|n| Some(*n) == c.word("category")).unwrap_or(0);
    let float = |n: &str, d: f64| c.float(n).unwrap_or(d) as f32;
    let (volume, pitch, min_volume) = (float("volume", 1.0), float("pitch", 1.0), float("minVolume", 0.0));
    let (dim, at) = (c.origin().dim, c.vec3("pos").unwrap_or(c.origin().pos));
    let range = 16.0 * volume.max(1.0) as f64;
    let mut heard = vec![];
    for id in c.targets("targets")? {
        let Some(p) = c.s.players.get(&id).filter(|p| p.body.dim == dim) else { continue };
        let ear = p.body.pos;
        let far = crate::entity::distance(ear, at);
        let (mut pos, mut volume) = (at, volume);
        if far > range {
            if min_volume <= 0.0 {
                continue;
            }
            // too far away: play it quietly from the right direction
            pos = std::array::from_fn(|i| ear[i] + (at[i] - ear[i]) / far * 2.0);
            volume = min_volume;
        }
        let k = Packet::new(s2c::SOUND);
        let k = match gourd_data::id_of("sound_event", sound) {
            Some(i) => k.varint(i as i32 + 1),
            None => k.varint(0).string(&full(sound)).bool(false),
        };
        let [x, y, z] = pos.map(|v| (v * 8.0) as i32);
        p.send(k.varint(category as i32).i32(x).i32(y).i32(z).f32(volume).f32(pitch).i64(rand::random()));
        heard.push(id);
    }
    if heard.is_empty() {
        return Err(tr!("commands.playsound.failed"));
    }
    let (many, who) = c.who(&heard);
    c.done(tr!(&format!("commands.playsound.success.{many}"), full(sound), who), heard.len())
}

fn particle(c: &mut Ctx) -> Outcome {
    let Some(Value::Particle(bytes)) = c.value("name") else { return Ok(0) };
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
    let viewers = if c.has("viewers") { c.targets("viewers")? } else { c.s.players.keys().copied().collect() };
    let range = if force { 512.0 } else { 32.0 };
    let near = viewers.iter().filter_map(|i| c.s.players.get(i));
    let near = near.filter(|p| p.body.dim == dim && crate::entity::distance(p.body.pos, pos) <= range);
    let seen = near.map(|p| p.conn.send_bytes(packet.clone())).count();
    let name = c.word("name").unwrap_or("").split('{').next().unwrap_or("");
    if seen == 0 { Err(tr!("commands.particle.failed")) } else { c.done(tr!("commands.particle.success", full(name)), seen) }
}
