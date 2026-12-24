//! `/execute`: runs commands as and at somebody else, under conditions, and keeps their results.
use super::engine::Stack;
use super::select::Origin;
use super::tree::{Commands, Mapper, Step, Target};
use super::{Ctx, Number, Outcome, data, items, misc, scores, world};
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos};
use crate::server::Server;
use gourd_data::{flag, info};
use gourd_protocol::Text;
use gourd_world::{BlockPos, Dim};
use std::sync::Arc;

/// Most blocks `if blocks` compares.
const MOST: i64 = 32768;

impl Origin {
    pub fn of(b: &Body) -> Origin {
        Origin { entity: Some(b.id), dim: b.dim, pos: b.pos, yaw: b.yaw, pitch: b.pitch }
    }
}

fn step(fork: bool, map: impl Fn(&mut Ctx, &mut Vec<Stack>) -> Result<(), Text> + Send + Sync + 'static) -> Step {
    Step::Map { fork, map: Arc::new(map) as Mapper }
}
/// One place becomes one other.
fn change(f: impl Fn(&Ctx, &mut Stack) -> Result<(), Text> + Send + Sync + 'static) -> Step {
    step(false, move |c, out| {
        let mut at = c.at.clone();
        f(c, &mut at)?;
        out.push(at);
        Ok(())
    })
}
/// One place for every entity of `targets`.
fn each(f: impl Fn(&mut Stack, &Body) + Send + Sync + 'static) -> Step {
    step(true, move |c, out| {
        for id in c.found("targets") {
            let Some(b) = c.s.body(id) else { continue };
            let mut at = c.at.clone();
            f(&mut at, b);
            out.push(at);
        }
        Ok(())
    })
}

/// Counts what a condition finds; 0 means it does not hold.
type Test = fn(&mut Ctx) -> Outcome;

pub(super) fn register(c: &mut Commands) {
    let mut b = c
        .add("execute", 2, "Runs commands as somebody else, elsewhere or under conditions")
        .then("run", change(|_, _| Ok(())), Target::Root)
        .then("as <targets:entities>", each(|at, b| at.at.entity = Some(b.id)), Target::Execute)
        .then("at <targets:entities>", each(|at, b| at.at = Origin { entity: at.at.entity, ..Origin::of(b) }), Target::Execute)
        .then(
            "positioned as <targets:entities>",
            each(|at, b| {
                at.at.pos = b.pos;
                at.eyes = false;
            }),
            Target::Execute,
        )
        .then("rotated as <targets:entities>", each(|at, b| (at.at.yaw, at.at.pitch) = (b.yaw, b.pitch)), Target::Execute)
        .then(
            "positioned <pos:vec3>",
            change(|c, at| {
                at.at.pos = c.vec3("pos").unwrap_or(at.at.pos);
                at.eyes = false;
                Ok(())
            }),
            Target::Execute,
        )
        .then(
            "positioned over <heightmap:heightmap>",
            change(|c, at| {
                let (x, _, z) = block_pos(at.at.pos);
                let Some(chunk) = c.s.world(at.at.dim).chunk_at((x, 0, z)) else { return Err(tr!("argument.pos.unloaded")) };
                at.at.pos[1] = height(chunk, c.str("heightmap"), x, z) as f64;
                at.eyes = false;
                Ok(())
            }),
            Target::Execute,
        )
        .then(
            "rotated <rot:rotation>",
            change(|c, at| {
                (at.at.yaw, at.at.pitch) = c.rotation("rot").unwrap_or_default();
                Ok(())
            }),
            Target::Execute,
        )
        .then(
            "facing <pos:vec3>",
            change(|c, at| {
                (at.at.yaw, at.at.pitch) = towards(c.anchor().pos, c.vec3("pos").unwrap_or_default());
                Ok(())
            }),
            Target::Execute,
        )
        .then(
            "facing entity <targets:entities> <anchor:anchor>",
            step(true, |c, out| {
                let from = c.anchor().pos;
                for b in c.found("targets").into_iter().filter_map(|id| c.s.body(id)) {
                    let mut at = c.at.clone();
                    (at.at.yaw, at.at.pitch) = towards(from, if c.bool("anchor") == Some(true) { b.eye() } else { b.pos });
                    out.push(at);
                }
                Ok(())
            }),
            Target::Execute,
        )
        .then(
            "align <axes:swizzle>",
            change(|c, at| {
                let axes = c.int("axes").unwrap_or(0);
                (0..3).filter(|i| axes >> i & 1 != 0).for_each(|i| at.at.pos[i] = at.at.pos[i].floor());
                Ok(())
            }),
            Target::Execute,
        )
        .then(
            "anchored <anchor:anchor>",
            change(|c, at| {
                at.eyes = c.bool("anchor") == Some(true);
                Ok(())
            }),
            Target::Execute,
        )
        .then(
            "in <dimension:dimension>",
            change(|c, at| {
                let to = c.dim("dimension").unwrap_or(at.at.dim);
                let scale = |d: Dim| if d == Dim::Nether { 8.0 } else { 1.0 };
                let factor = scale(at.at.dim) / scale(to);
                (at.at.pos[0], at.at.pos[2]) = (at.at.pos[0] * factor, at.at.pos[2] * factor);
                at.at.dim = to;
                Ok(())
            }),
            Target::Execute,
        )
        .then("on <relation:attacker|controller|leasher|origin|owner|passengers|target|vehicle>", step(true, related), Target::Execute)
        .then(
            "summon <entity:entity_type@summonable>",
            step(false, |c, out| {
                let id = world::summon(c, c.id("entity").unwrap_or(0), None, c.origin().pos)?;
                let mut at = c.at.clone();
                at.at.entity = Some(id);
                out.push(at);
                Ok(())
            }),
            Target::Execute,
        );

    let [in_block, in_entity, in_storage] = data::places("source");
    let compare = "score <target:holder> <targetObjective:objective>";
    let tests: [(String, bool, Test); 15] = [
        ("block <pos:pos> <block:blocks>".into(), false, |c| {
            let (p, dim) = (c.loaded_pos("pos")?, c.origin().dim);
            Ok(c.filter("block").is_some_and(|f| f.matches_at(c.s.world(dim), p)) as i32)
        }),
        ("blocks <start:pos> <end:pos> <destination:pos> <mode:all|masked>".into(), true, blocks),
        ("biome <pos:pos> <biome:biomes>".into(), false, |c| {
            let (p, dim) = (c.loaded_pos("pos")?, c.origin().dim);
            let here = c.s.world(dim).chunk_at(p).map(|c| c.biome(p.0, p.1, p.2));
            Ok(here.is_some_and(|b| c.ids("biome").is_some_and(|l| l.contains(&b))) as i32)
        }),
        ("loaded <pos:pos>".into(), false, |c| {
            let p = c.block_pos("pos").unwrap_or_default();
            Ok(c.s.world(c.origin().dim).loaded(p) as i32)
        }),
        ("dimension <dimension:dimension>".into(), false, |c| Ok((c.dim("dimension") == Some(c.origin().dim)) as i32)),
        (format!("data {in_block} <path:path>"), true, data::count),
        (format!("data {in_entity} <path:path>"), true, data::count),
        (format!("data {in_storage} <path:path>"), true, data::count),
        ("entity <entities:entities>".into(), true, |c| Ok(c.found("entities").len().number())),
        (format!("{compare} matches <range:int_range>"), false, |c| {
            let v = scores::value(c, "target", "targetObjective")?;
            Ok(v.is_some_and(|v| c.range("range").has(v as f64)) as i32)
        }),
        (format!("{compare} <operation:<|<=|=|>|>=> <source:holder> <sourceObjective:objective>"), false, |c| {
            let (a, b) = (scores::value(c, "target", "targetObjective")?, scores::value(c, "source", "sourceObjective")?);
            let (Some(a), Some(b)) = (a, b) else { return Ok(0) };
            Ok(match c.word("operation") {
                Some("<") => a < b,
                Some("<=") => a <= b,
                Some(">") => a > b,
                Some(">=") => a >= b,
                _ => a == b,
            } as i32)
        }),
        ("predicate <predicate:predicate>".into(), false, |c| {
            let o = c.origin();
            let Some(p) = c.json("predicate") else { return Ok(0) };
            if let Some(name) = p.as_str().filter(|n| c.s.functions.json("predicates", n).is_none()) {
                return Err(tr!("argument.resource_or_id.no_such_element", super::functions::full(name), "minecraft:predicate"));
            }
            let this = o.entity.and_then(|e| c.s.body(e));
            Ok(crate::predicate::test(p, &crate::predicate::scene(c.s, this, o.dim, o.pos)) as i32)
        }),
        ("items block <pos:pos> <slots:slots> <item_predicate:items>".into(), true, items::count),
        ("items entity <entities:entities> <slots:slots> <item_predicate:items>".into(), true, items::count),
        ("stopwatch <id:id@stopwatches> <range:float_range>".into(), false, |c| {
            let time = misc::stopwatch(c)?;
            Ok(c.range("range").has(time) as i32)
        }),
    ];
    for (word, want) in [("if", true), ("unless", false)] {
        b = b.then(&format!("{word} function <name:function>"), Step::Function(want), Target::Execute);
        for (spec, counts, f) in &tests {
            let (spec, counts, f) = (format!("{word} {spec}"), *counts, *f);
            let filter = step(true, move |c, out| {
                if (f(c)? > 0) == want {
                    out.push(c.at.clone());
                }
                Ok(())
            });
            // a condition can also be the end of the line; it then says what it found
            b = b.then(&spec, filter, Target::Execute).on(&spec, move |c| match (f(c)?, want) {
                (0, true) => Err(tr!("commands.execute.conditional.fail")),
                (0, false) => c.tell(tr!("commands.execute.conditional.pass"), 1),
                (n, true) if counts => c.tell(tr!("commands.execute.conditional.pass_count", n), n),
                (_, true) => c.tell(tr!("commands.execute.conditional.pass"), 1),
                (n, false) if counts => Err(tr!("commands.execute.conditional.fail_count", n)),
                _ => Err(tr!("commands.execute.conditional.fail")),
            });
        }
    }

    for what in ["result", "success"] {
        /// Where a number goes.
        type Put = Box<dyn Fn(&mut Server, i32)>;
        let store = move |place: fn(&Ctx) -> Result<Put, Text>| {
            change(move |c, at| {
                let put = place(c)?;
                *at = c.at.on_result(move |s, ok, result| put(s, if what == "result" { result } else { ok as i32 }));
                Ok(())
            })
        };
        let into_score: fn(&Ctx) -> Result<Put, Text> = |c| {
            let (names, objective) = (c.holders("targets")?, scores::writable(c, "objective")?.to_owned());
            Ok(Box::new(move |s, v| names.iter().for_each(|n| s.scoreboard.set(n, &objective, v))))
        };
        let into_bar: fn(&Ctx) -> Result<Put, Text> = |c| {
            let (id, max) = (scores::bar(c, "id")?, c.word("value") == Some("max"));
            Ok(Box::new(move |s, v| {
                if let Some(b) = s.bossbars.get_mut(id) {
                    let (value, most) = b.custom.as_ref().map_or((0, 100), |c| (c.value, c.max));
                    if max { b.set_value(value, v) } else { b.set_value(v, most) }
                }
            }))
        };
        b = b.then(&format!("store {what} score <targets:holders> <objective:objective>"), store(into_score), Target::Execute).then(
            &format!("store {what} bossbar <id:id@bossbars> <value:value|max>"),
            store(into_bar),
            Target::Execute,
        );
        for to in data::places("target") {
            let spec = format!("store {what} {to} <path:path> <type:int|float|short|long|double|byte> <scale:double>");
            b = b.then(&spec, store(|c| Ok(Box::new(data::keep(c)?))), Target::Execute);
        }
    }
}

/// Yaw and pitch from one point to another.
pub(super) fn towards(from: Vec3, to: Vec3) -> (f32, f32) {
    let d: Vec3 = std::array::from_fn(|i| to[i] - from[i]);
    ((d[2].atan2(d[0]).to_degrees() - 90.0) as f32, -d[1].atan2(d[0].hypot(d[2])).to_degrees() as f32)
}
/// The y of a heightmap: the first position above everything it counts.
pub(super) fn height(c: &gourd_world::Chunk, map: &str, x: i32, z: i32) -> i32 {
    match map {
        "world_surface" => c.height(x, z, |s| !info(s).is(flag::AIR)),
        "ocean_floor" => c.height(x, z, |s| gourd_data::block_in_tag(s, "blocks_motion_in_heightmap")),
        "motion_blocking_no_leaves" => c.height(x, z, |s| {
            (info(s).fluid != 0 || gourd_data::block_in_tag(s, "blocks_motion_in_heightmap")) && !gourd_data::block_in_tag(s, "leaves")
        }),
        _ => c.surface(x, z),
    }
}

/// `on`: entities that have to do with this one.
fn related(c: &mut Ctx, out: &mut Vec<Stack>) -> Result<(), Text> {
    let Some(b) = c.origin().entity.and_then(|e| c.s.body(e)) else { return Ok(()) };
    let e = c.s.entity(b.id);
    let mob = e.and_then(|e| e.mob());
    let by_uuid = |u: uuid::Uuid| {
        let all = c.s.players.values().map(|p| &p.body).chain(c.s.worlds.iter().flat_map(|w| w.entities.values()).map(|e| &e.body));
        all.into_iter().find(|b| b.uuid == u).map(|b| b.id)
    };
    let found: Vec<EntityId> = match c.word("relation") {
        Some("passengers") => b.passengers.clone(),
        Some("vehicle") => b.vehicle.into_iter().collect(),
        Some("controller") => b.passengers.first().copied().into_iter().collect(),
        Some("attacker") => b.living.last_attacker.filter(|a| b.age.saturating_sub(a.1) <= 100).map(|a| a.0).into_iter().collect(),
        Some("target") => mob.and_then(|m| m.target).into_iter().collect(),
        Some("owner") => mob.and_then(|m| by_uuid(m.owner?)).into_iter().collect(),
        Some("origin") => match e.map(|e| &e.kind) {
            Some(Kind::Projectile(p)) => p.owner.into_iter().collect(),
            Some(Kind::Tnt { owner, .. }) => owner.iter().copied().collect(),
            _ => vec![],
        },
        Some("leasher") => b.leash.map(|l| l.holder).into_iter().collect(),
        _ => vec![],
    };
    for id in found.into_iter().filter(|id| c.s.body(*id).is_some()) {
        let mut at = c.at.clone();
        at.at.entity = Some(id);
        out.push(at);
    }
    Ok(())
}

/// Compares two areas: how many blocks they have in common if they are the same, else 0.
fn blocks(c: &mut Ctx) -> Outcome {
    let (a, b, to) = (c.loaded_pos("start")?, c.loaded_pos("end")?, c.loaded_pos("destination")?);
    let area = world::Area::new(a, b);
    if area.size() > MOST {
        return Err(tr!("commands.execute.blocks.toobig", MOST, area.size()));
    }
    let (w, masked) = (c.s.world(c.origin().dim), c.word("mode") == Some("masked"));
    let d = (to.0 - area.min.0, to.1 - area.min.1, to.2 - area.min.2);
    let entity = |p: BlockPos| w.chunk_at(p).and_then(|c| c.block_entities.get(&p));
    let mut n = 0;
    for p in area.blocks() {
        let (q, state) = ((p.0 + d.0, p.1 + d.1, p.2 + d.2), w.get(p));
        if masked && info(state).is(flag::AIR) {
            continue;
        }
        let same = match (entity(p), entity(q)) {
            (None, _) => true,
            (Some(a), Some(b)) => super::nbt::same(&a.to_nbt(p), &b.to_nbt(p)),
            _ => false,
        };
        if w.get(q) != state || !same {
            return Ok(0);
        }
        n += 1;
    }
    Ok(n)
}
