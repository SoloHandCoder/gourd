//! Commands about where things are: finding, spreading and loading places, and the world border.
use super::world::area;
use super::{Commands, Ctx, Outcome, brackets, functions::full};
use crate::border::{Border, MAX_CENTER, MAX_SIZE};
use crate::entity::{EntityId, Vec3};
use crate::net::NetEvent;
use crate::server::Server;
use gourd_data::{State, block_in_tag, strip_ns};
use gourd_protocol::Text;
use gourd_world::chunk::Cells;
use gourd_world::{BlockPos, ChunkPos, Dim};
use gourd_worldgen::Flip;
use gourd_worldgen::place::{Refusal, Setting, What};
use std::collections::BTreeSet;

pub fn register(c: &mut Commands) {
    c.add("locate", 2, "Finds the nearest structure, biome or point of interest")
        .on("structure <structure:structures>", |c| {
            let (name, o) = (c.str("structure").to_owned(), c.origin());
            let (dim, from) = (o.dim, crate::entity::block_pos(o.pos));
            let world = c.s.generator.clone();
            search(c, "structure", name, move |n| world.locate(dim, n, from, 100).map(|p| (p, None)))
        })
        .on("biome <biome:biomes>", |c| {
            let (name, o) = (c.word("biome").unwrap_or("").to_owned(), c.origin());
            let (ids, from) = (c.ids("biome").unwrap_or(&[]).to_vec(), crate::entity::block_pos(o.pos));
            let world = c.s.generator.clone();
            search(c, "biome", name, move |_| {
                let (id, pos) = world.find_biome(o.dim, &ids, from, 6400)?;
                Some((pos, Some(gourd_data::name_of("worldgen/biome", id))))
            })
        })
        .on("poi <poi:pois>", |c| {
            let found = nearest_poi(c.s, c.origin().dim, c.origin().pos, c.ids("poi").unwrap_or(&[]));
            let name = c.word("poi").unwrap_or("");
            located(c.origin().pos, "poi", name, found).and_then(|(t, n)| c.tell(t, n))
        });
    c.add("place", 2, "Places a feature, structure or template")
        .on("<what:=feature> <feature:feature> [pos:pos]", |c| {
            put(c, "pos", &|c| What::Feature(c.json("feature").and_then(|j| j.as_str()).unwrap_or("")))
        })
        .on("<what:=jigsaw> <pool:pool> <target:id> <max_depth:int(1..20)> [position:pos]", |c| {
            put(c, "position", &|c| What::Jigsaw { pool: c.str("pool"), target: c.str("target"), depth: c.int("max_depth").unwrap_or(1) })
        })
        .on("<what:=structure> <structure:structure> [pos:pos]", |c| put(c, "pos", &|c| What::Structure(c.str("structure"))))
        .on("<what:=template> <template:id> [pos:pos] [rotation:turn] [mirror:mirror] [integrity:float(0..1)] [seed:int] [strict:=strict]", |c| {
            put(c, "pos", &|c| What::Template {
                name: c.str("template"),
                turn: ["none", "clockwise_90", "180", "counterclockwise_90"].iter().position(|t| Some(*t) == c.word("rotation")).unwrap_or(0) as i32,
                flip: match c.word("mirror") {
                    Some("left_right") => Flip::NorthSouth,
                    Some("front_back") => Flip::WestEast,
                    _ => Flip::None,
                },
                integrity: c.float("integrity").unwrap_or(1.0) as f32,
                strict: c.has("strict"),
            })
        });
    c.add("fillbiome", 2, "Changes the biome of an area")
        .on("<from:pos> <to:pos> <biome:biome>", fill_biome)
        .on("<from:pos> <to:pos> <biome:biome> replace <filter:biomes>", fill_biome);
    c.add("forceload", 2, "Keeps chunks loaded")
        .on("add <from:column> [to:column]", |c| force(c, true))
        .on("remove <from:column> [to:column]", |c| force(c, false))
        .on("remove <all>", |c| {
            let dim = c.origin().dim;
            c.s.world_mut(dim).forced.clear();
            c.done(tr!("commands.forceload.removed.all", full(dim.name())), 0)
        })
        .on("query", |c| {
            let dim = c.origin().dim;
            let all: Vec<ChunkPos> = c.s.world(dim).forced.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
            let list = all.iter().map(|p| chunk(*p)).collect::<Vec<_>>().join(", ");
            match all.len() {
                0 => Err(tr!("commands.forceload.added.none", full(dim.name()))),
                1 => c.tell(tr!("commands.forceload.list.single", full(dim.name()), list), 1),
                n => c.tell(tr!("commands.forceload.list.multiple", n, full(dim.name()), list), n),
            }
        })
        .on("query <pos:column>", |c| {
            let (dim, (at, _)) = (c.origin().dim, chunks(c, "pos", "pos")?);
            if !c.s.world(dim).forced.contains(&at) {
                return Err(tr!("commands.forceload.query.failure", chunk(at), full(dim.name())));
            }
            c.tell(tr!("commands.forceload.query.success", chunk(at), full(dim.name())), 1)
        });
    c.add("spreadplayers", 2, "Teleports entities to random places")
        .on("<center:vec2> <spreadDistance:float(0..)> <maxRange:float(1..)> <respectTeams:bool> <targets:entities>", spread)
        .on("<center:vec2> <spreadDistance:float(0..)> <maxRange:float(1..)> under <maxHeight:int> <respectTeams:bool> <targets:entities>", spread);
    let size = "<distance:double(-59999968..59999968)> [time:time]";
    c.add("worldborder", 2, "Changes the world border")
        .on("get", |c| {
            let size = c.s.world(c.origin().dim).border.size();
            c.tell(tr!("commands.worldborder.get", format!("{size:.0}")), (size + 0.5).floor() as i32)
        })
        .on(&format!("set {size}"), |c| resize(c, false))
        .on(&format!("add {size}"), |c| resize(c, true))
        .on("center <pos:vec2>", |c| {
            let (x, z) = c.vec2("pos").unwrap_or_default();
            if x.abs() > MAX_CENTER || z.abs() > MAX_CENTER {
                return Err(tr!("commands.worldborder.set.failed.far", format!("{MAX_CENTER:?}")));
            }
            let text = tr!("commands.worldborder.center.success", format!("{x:.2}"), format!("{z:.2}"));
            edit(c, "center", |b| (b.center() != (x, z)).then(|| b.set_center(x, z)), text, 0)
        })
        .on("damage amount <damagePerBlock:float(0..)>", |c| {
            let v = c.float("damagePerBlock").unwrap_or(0.0);
            let text = tr!("commands.worldborder.damage.amount.success", format!("{v:.2}"));
            edit(c, "damage.amount", |b| (b.damage != v).then(|| b.damage = v), text, v as i32)
        })
        .on("damage buffer <distance:float(0..)>", |c| {
            let v = c.float("distance").unwrap_or(0.0);
            let text = tr!("commands.worldborder.damage.buffer.success", format!("{v:.2}"));
            edit(c, "damage.buffer", |b| (b.safe_zone != v).then(|| b.safe_zone = v), text, v as i32)
        })
        .on("warning distance <distance:int(0..)>", |c| {
            let v = c.int("distance").unwrap_or(0);
            edit(
                c,
                "warning.distance",
                |b| (b.warning().0 != v).then(|| b.set_warning_blocks(v)),
                tr!("commands.worldborder.warning.distance.success", v),
                v,
            )
        })
        .on("warning time <time:time>", |c| {
            let v = c.int("time").unwrap_or(0);
            let text = tr!("commands.worldborder.warning.time.success", seconds(v as i64));
            edit(c, "warning.time", |b| (b.warning().1 != v).then(|| b.set_warning_time(v)), text, v)
        });
}

type Found = Option<(BlockPos, Option<&'static str>)>;

/// Looks for something far away. That takes a while, so typed commands get their answer later; others need it now.
fn search(c: &mut Ctx, kind: &'static str, name: String, find: impl FnOnce(&str) -> Found + Send + 'static) -> Outcome {
    let from = c.origin().pos;
    if !c.s.commands.line.trim_start().starts_with("locate") {
        return located(from, kind, &name, find(&name)).and_then(|(t, n)| c.tell(t, n));
    }
    let (events, src) = (c.s.net.events.clone(), c.src);
    std::thread::spawn(move || {
        let answer = located(from, kind, &name, find(&name));
        let _ = events.send(NetEvent::Answer { src, text: answer.map_or_else(|e| e.color("red"), |a| a.0) });
    });
    Ok(1)
}
/// The message about a place, and how far away it is.
fn located(from: Vec3, kind: &str, name: &str, found: Found) -> Result<(Text, i32), Text> {
    let shown = |n: &str| n.strip_prefix('#').map_or_else(|| full(n), |t| format!("#{}", full(strip_ns(t))));
    let Some((p, what)) = found else { return Err(tr!(&format!("commands.locate.{kind}.not_found"), shown(name))) };
    let name = match what {
        Some(w) if name.starts_with('#') => format!("{} ({})", shown(name), full(w)),
        _ => shown(name),
    };
    // the height of structures means nothing
    let height = if kind == "biome" { p.1.to_string() } else { "~".into() };
    let d = [p.0 as f64 - from[0].floor(), if kind == "biome" { p.1 as f64 - from[1].floor() } else { 0.0 }, p.2 as f64 - from[2].floor()];
    let distance = d.iter().map(|v| v * v).sum::<f64>().sqrt() as i32;
    let mut at = brackets(tr!("chat.coordinates", p.0, height.as_str(), p.2)).color("green");
    at.0["click_event"] = serde_json::json!({ "action": "suggest_command", "command": format!("/tp @s {} {height} {}", p.0, p.2) });
    at.0["hover_event"] = serde_json::json!({ "action": "show_text", "value": tr!("chat.coordinates.tooltip").0 });
    Ok((tr!(&format!("commands.locate.{kind}.success"), name, at, distance), distance))
}

/// Which kind of point of interest a block is.
fn poi(s: State) -> Option<&'static str> {
    if let Some(job) = crate::mobs::trade::profession_of(s) {
        return Some(gourd_data::name_of("villager_profession", job));
    }
    let name = gourd_data::block_of(s).name;
    match name {
        "bell" => Some("meeting"),
        "beehive" | "bee_nest" | "nether_portal" | "lodestone" => Some(name),
        n if n.ends_with("lightning_rod") => Some("lightning_rod"),
        n if n.ends_with("_bed") => (gourd_data::prop(s, "part") == Some("head")).then_some("home"),
        _ => None,
    }
}
/// The nearest one in loaded chunks.
fn nearest_poi(s: &Server, dim: Dim, from: Vec3, kinds: &[u16]) -> Found {
    let wanted = |b: State| poi(b).filter(|n| gourd_data::id_of("point_of_interest_type", n).is_some_and(|id| kinds.contains(&id)));
    let known = std::cell::RefCell::new(gourd_data::fast::HashMap::default());
    let known = |b: State| *known.borrow_mut().entry(b).or_insert_with(|| wanted(b));
    let mut best: Option<(f64, BlockPos, &'static str)> = None;
    let center = ((from[0] as i32) >> 4, (from[2] as i32) >> 4);
    for c in s.world(dim).chunks.values().filter(|c| (c.pos.0 - center.0).abs() <= 16 && (c.pos.1 - center.1).abs() <= 16) {
        for (i, section) in c.sections.iter().enumerate() {
            let cells = &section.states;
            if matches!(cells, Cells::Uniform(_)) || !cells.may_have(|b| known(b).is_some()) {
                continue;
            }
            let mut last = (0, None);
            for (n, b) in cells.iter().enumerate() {
                if b != last.0 {
                    last = (b, known(b));
                }
                let Some(kind) = last.1 else { continue };
                let (x, y, z) = (n as i32 & 15, n as i32 >> 8, n as i32 >> 4 & 15);
                let p = (c.pos.0 * 16 + x, dim.min_y() + i as i32 * 16 + y, c.pos.1 * 16 + z);
                let d = crate::entity::distance(from, [p.0 as f64, p.1 as f64, p.2 as f64]);
                if d <= 256.0 && best.is_none_or(|b| d < b.0) {
                    best = Some((d, p, kind));
                }
            }
        }
    }
    best.map(|b| (b.1, Some(b.2)))
}

/// World generation can only make whole chunks so far.
fn put(c: &mut Ctx, pos: &str, what: &dyn for<'a> Fn(&'a Ctx) -> What<'a>) -> Outcome {
    let (dim, at) = (c.origin().dim, if c.has(pos) { c.loaded_pos(pos)? } else { crate::entity::block_pos(c.origin().pos) });
    let ground = (c.s.config.world_type == "flat" && dim == Dim::Overworld).then(|| c.s.generator.spawn().1);
    let random = c.int("seed").filter(|s| *s != 0).map_or_else(rand::random, i64::from);
    let build = |c: &Ctx| {
        let w = c.s.world(dim);
        let setting = Setting { seed: c.s.seed, dim, ground, chunk: &|p| w.chunks.get(&p) };
        gourd_worldgen::place::place(&setting, &what(c), at, random)
    };
    let mut built = build(c);
    let what = what(c);
    let (kind, name) = match &what {
        What::Feature(n) => ("feature", full(n)),
        What::Structure(n) => ("structure", full(n)),
        What::Template { name, .. } => ("template", full(name)),
        What::Jigsaw { .. } => ("jigsaw", String::new()),
    };
    // nobody can tell how far a jigsaw gets
    if kind == "jigsaw"
        && let Err(Refusal::Unloaded(missing)) = &built
    {
        missing.iter().for_each(|p| c.s.request_chunk(dim, *p));
        missing.iter().for_each(|p| c.s.load_chunk_now(dim, *p));
        built = build(c);
    }
    let built = built.map_err(|e| match (e, kind) {
        (Refusal::Unloaded(_), _) => tr!("argument.pos.unloaded"),
        (Refusal::Unknown, "template") => tr!("commands.place.template.invalid", name.clone()),
        _ => tr!(&format!("commands.place.{kind}.failed")),
    })?;
    // nothing falls or breaks before all of it is there
    for (p, block) in &built.blocks {
        super::world::place(c.s, dim, *p, (*block, None), super::world::Mode::Strict);
    }
    for (p, e) in &built.entities {
        super::data::set_block_nbt(c.s, dim, *p, e.to_nbt(*p));
    }
    for m in &built.mobs {
        crate::mobs::spawn_nbt(c.s, dim, m);
    }
    for p in built.flows {
        crate::fluids::schedule(c.s, dim, p);
    }
    let key = format!("commands.place.{kind}.success");
    let text = if name.is_empty() { tr!(&key, at.0, at.1, at.2) } else { tr!(&key, name, at.0, at.1, at.2) };
    c.done(text, 1)
}

fn fill_biome(c: &mut Ctx) -> Outcome {
    let (mut a, dim, biome) = (area(c, "from", "to"), c.origin().dim, c.id("biome").unwrap_or(0));
    // clients and the game only know the biomes of 4x4x4 cells
    (a.min, a.max) = ((a.min.0 & !3, a.min.1 & !3, a.min.2 & !3), (a.max.0 & !3, a.max.1 & !3, a.max.2 & !3));
    a.check(c, dim, "commands.fillbiome.toobig")?;
    let only = c.ids("filter");
    let mut n = 0;
    let world = c.s.world_mut(dim);
    for at in a.chunks() {
        world.encoded.remove(&at);
        let Some(chunk) = world.chunks.get_mut(&at) else { continue };
        let within = |min: i32, max: i32, c: i32| (min.max(c * 16)..=max.min(c * 16 + 15)).step_by(4);
        for x in within(a.min.0, a.max.0, at.0) {
            for z in within(a.min.2, a.max.2, at.1) {
                for y in (a.min.1..=a.max.1).step_by(4) {
                    let old = chunk.biome(x, y, z);
                    if old == biome || only.is_some_and(|o| !o.contains(&old)) {
                        continue;
                    }
                    n += 1;
                    for i in 0..64 {
                        chunk.set_biome(x + (i & 3), y + (i >> 2 & 3), z + (i >> 4), biome);
                    }
                }
            }
        }
        chunk.dirty = true;
    }
    c.s.resend_chunks(dim, a.chunks());
    let ((x0, y0, z0), (x1, y1, z1)) = (a.min, a.max);
    c.done(tr!("commands.fillbiome.success.count", n, x0, y0, z0, x1, y1, z1), n)
}

fn chunk((x, z): ChunkPos) -> String {
    format!("[{x}, {z}]")
}
/// Lowest and highest chunk of two columns.
fn chunks(c: &Ctx, from: &str, to: &str) -> Result<(ChunkPos, ChunkPos), Text> {
    let a = c.vec2(from).unwrap_or_default();
    let b = c.vec2(to).unwrap_or(a);
    if [a.0, a.1, b.0, b.1].iter().any(|v| !(-3e7..3e7).contains(v)) {
        return Err(tr!("argument.pos.outofworld"));
    }
    let at = |v: f64| (v.floor() as i32) >> 4;
    Ok(((at(a.0.min(b.0)), at(a.1.min(b.1))), (at(a.0.max(b.0)), at(a.1.max(b.1)))))
}
fn force(c: &mut Ctx, add: bool) -> Outcome {
    let (dim, (min, max)) = (c.origin().dim, chunks(c, "from", "to")?);
    let n = (max.0 - min.0 + 1) as i64 * (max.1 - min.1 + 1) as i64;
    if n > 256 {
        return Err(tr!("commands.forceload.toobig", 256, n));
    }
    let forced = &mut c.s.world_mut(dim).forced;
    let all = (min.0..=max.0).flat_map(|x| (min.1..=max.1).map(move |z| (x, z)));
    let changed: Vec<ChunkPos> = all.filter(|p| if add { forced.insert(*p) } else { forced.remove(p) }).collect();
    let key = if add { "added" } else { "removed" };
    if add {
        changed.iter().for_each(|p| c.s.request_chunk(dim, *p));
    }
    match changed[..] {
        [] => Err(tr!(&format!("commands.forceload.{key}.failure"))),
        [one] => c.done(tr!(&format!("commands.forceload.{key}.single"), chunk(one), full(dim.name())), 1),
        _ => {
            let n = changed.len();
            c.done(tr!(&format!("commands.forceload.{key}.multiple"), n, full(dim.name()), chunk(min), chunk(max)), n)
        }
    }
}

/// Where somebody could stand in a column below `top`, and whether that is safe.
fn landing(s: &mut Server, dim: Dim, (x, z): (f64, f64), top: i32) -> (i32, bool) {
    let (x, z) = (x.floor() as i32, z.floor() as i32);
    s.load_chunk_now(dim, (x >> 4, z >> 4));
    let w = s.world(dim);
    let air = |y| gourd_data::info(w.get((x, y, z))).is(gourd_data::flag::AIR);
    let mut y = top + 1;
    let mut free = [air(y), air(y - 1)];
    while y > dim.min_y() {
        y -= 1;
        let below = air(y - 1);
        if !below && free == [true, true] {
            break;
        }
        free = [free[1], below];
    }
    let ground = w.get((x, y - 1, z));
    (y, y < top && y > dim.min_y() && gourd_data::info(ground).fluid == 0 && block_in_tag(ground, "entities_can_teleport_to"))
}
/// Moves points apart until all are `apart` from each other and safe to stand on; `None` if there isn't enough room.
fn scatter(s: &mut Server, dim: Dim, n: usize, (min, max): ((f64, f64), (f64, f64)), apart: f64, top: i32) -> Result<Vec<(f64, f64)>, f64> {
    let random = || (rand::random_range(min.0..=max.0), rand::random_range(min.1..=max.1));
    let clamp = |p: (f64, f64)| (p.0.clamp(min.0, max.0), p.1.clamp(min.1, max.1));
    let mut points: Vec<(f64, f64)> = (0..n).map(|_| random()).collect();
    let mut nearest = f64::MAX;
    // the search may have to generate land, or be about thousands of mobs
    let began = std::time::Instant::now();
    for _ in 0..10000 {
        if began.elapsed().as_secs() >= 5 {
            break;
        }
        let mut settled = true;
        nearest = f64::MAX;
        for i in 0..n {
            let (mut crowd, mut push) = (0, (0.0, 0.0));
            for j in (0..n).filter(|j| *j != i) {
                let d = (points[i].0 - points[j].0, points[i].1 - points[j].1);
                let far = d.0.hypot(d.1);
                nearest = nearest.min(far);
                if far < apart {
                    crowd += 1;
                    push = (push.0 + d.0, push.1 + d.1);
                }
            }
            if crowd > 0 {
                let len = push.0.hypot(push.1);
                points[i] = if len > 0.0 { clamp((points[i].0 + push.0 / len, points[i].1 + push.1 / len)) } else { random() };
                settled = false;
            }
        }
        if settled {
            for p in &mut points {
                if began.elapsed().as_secs() < 5 && !landing(s, dim, *p, top).1 {
                    *p = random();
                    settled = false;
                }
            }
        }
        if settled {
            return Ok(points);
        }
    }
    Err(if nearest == f64::MAX { 0.0 } else { nearest })
}
fn spread(c: &mut Ctx) -> Outcome {
    let (center, dim) = (c.vec2("center").unwrap_or_default(), c.origin().dim);
    let (apart, range) = (c.float("spreadDistance").unwrap_or(0.0), c.float("maxRange").unwrap_or(1.0));
    let (bottom, top) = (dim.min_y(), dim.min_y() + dim.sections() as i32 * 16 - 1);
    let height = c.int("maxHeight").unwrap_or(top);
    if height < bottom {
        return Err(tr!("commands.spreadplayers.failed.invalid.height", height, bottom));
    }
    let targets = c.targets("targets")?;
    // everybody alone, or the members of a team together
    let mut groups: Vec<(Option<String>, Vec<EntityId>)> = vec![];
    let teams = c.bool("respectTeams") == Some(true);
    for id in targets {
        let team = c.s.scoreboard.team_of(&c.s.score_name(id)).map(|t| t.0.to_owned()).filter(|_| teams);
        match groups.iter_mut().find(|g| teams && g.0 == team) {
            Some(g) => g.1.push(id),
            None => groups.push((team, vec![id])),
        }
    }
    let kind = if teams { "teams" } else { "entities" };
    let edge = |c: f64, d: f64| (c.clamp(-3e7, 3e7) + d.clamp(-3e7, 3e7)).clamp(-3e7, 3e7);
    let area = ((edge(center.0, -range), edge(center.1, -range)), (edge(center.0, range), edge(center.1, range)));
    let points = scatter(c.s, dim, groups.len(), area, apart, height.min(top)).map_err(|near| {
        tr!(&format!("commands.spreadplayers.failed.{kind}"), groups.len(), center.0 as i32, center.1 as i32, format!("{near:.2}"))
    })?;
    for ((_, ids), p) in groups.iter().zip(&points) {
        let y = landing(c.s, dim, *p, height.min(top)).0;
        for &id in ids {
            let (yaw, pitch) = c.s.body(id).map_or((0.0, 0.0), |b| (b.yaw, b.pitch));
            super::player::move_entity(c.s, id, dim, [p.0.floor() + 0.5, y as f64, p.1.floor() + 0.5], yaw, pitch);
        }
    }
    let closest = |a: &(f64, f64)| points.iter().filter(|b| *b != a).map(|b| (a.0 - b.0).hypot(a.1 - b.1)).fold(f64::MAX, f64::min);
    let average = if points.len() < 2 { 0.0 } else { points.iter().map(closest).sum::<f64>() / points.len() as f64 };
    let n = points.len();
    c.done(tr!(&format!("commands.spreadplayers.success.{kind}"), n, center.0 as i32, center.1 as i32, format!("{average:.2}")), n)
}

fn seconds(ticks: i64) -> String {
    format!("{:.2}", ticks as f64 / 20.0)
}
/// Changes the border; `change` returns nothing if it is like that already.
fn edit(c: &mut Ctx, key: &str, change: impl FnOnce(&mut Border) -> Option<()>, text: Text, result: i32) -> Outcome {
    let dim = c.origin().dim;
    change(&mut c.s.world_mut(dim).border).ok_or_else(|| tr!(&format!("commands.worldborder.{key}.failed")))?;
    c.done(text, result)
}
fn resize(c: &mut Ctx, add: bool) -> Outcome {
    let dim = c.origin().dim;
    let (mut to, mut ticks) = (c.float("distance").unwrap_or(0.0), c.int("time").unwrap_or(0) as i64);
    let border = &mut c.s.world_mut(dim).border;
    let old = border.size();
    if add {
        to += old;
        ticks += if ticks > 0 { border.time_left() } else { 0 };
    }
    let failed = |why: &str| Err(tr!(&format!("commands.worldborder.set.failed.{why}"), format!("{MAX_SIZE:?}")));
    match to {
        _ if to == old => return failed("nochange"),
        ..1.0 => return failed("small"),
        _ if to > MAX_SIZE => return failed("big"),
        _ => border.resize(to, ticks),
    }
    let size = format!("{to:.1}");
    let text = match ticks {
        0 => tr!("commands.worldborder.set.immediate", size),
        _ if to > old => tr!("commands.worldborder.set.grow", size, seconds(ticks)),
        _ => tr!("commands.worldborder.set.shrink", size, seconds(ticks)),
    };
    c.done(text, (to - old) as i32)
}
