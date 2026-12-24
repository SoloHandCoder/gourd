//! `/data` and what it works on: entities, block entities and storages, all as NBT. Also `/compute`.
use super::nbt::{self, Path};
use super::{Commands, Ctx, Number, Outcome, functions::full};
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::DATA_VERSION;
use gourd_protocol::{Nbt, Text, compound};
use gourd_world::{BlockPos, Dim, Storage};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Data of functions that belongs to nothing in the world, by namespace as in vanilla's files.
#[derive(Default)]
pub struct Storages {
    files: Option<Arc<dyn Storage>>,
    loaded: std::cell::RefCell<BTreeMap<String, Space>>,
}
#[derive(Clone, Default)]
struct Space {
    entries: BTreeMap<String, Nbt>,
    changed: bool,
}
impl Storages {
    pub fn new(files: Arc<dyn Storage>) -> Self {
        Self { files: Some(files), ..Default::default() }
    }
    fn file(space: &str) -> String {
        format!("data/{space}/command_storage.dat")
    }
    fn within<T>(&self, id: &str, f: impl FnOnce(&mut Space, &str) -> T) -> T {
        let (space, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let mut all = self.loaded.borrow_mut();
        let entry = all.entry(space.to_owned()).or_insert_with(|| {
            // dots would lead out of the folder
            let read = self.files.as_ref().filter(|_| !space.contains("..")).map(|s| s.read_file(&Self::file(space)));
            let saved = read.and_then(|r| r.inspect_err(|e| tracing::error!("could not read storage {space}: {e:#}")).ok().flatten());
            let entries = saved.and_then(|n| n.get("data")?.get("contents").cloned());
            Space { entries: if let Some(Nbt::Compound(c)) = entries { c.into_iter().collect() } else { BTreeMap::new() }, changed: false }
        });
        f(entry, path)
    }
    /// An empty compound for storages nobody used yet.
    pub fn get(&self, id: &str) -> Nbt {
        self.within(id, |s, path| s.entries.get(path).cloned()).unwrap_or(Nbt::Compound(vec![]))
    }
    pub fn set(&mut self, id: &str, n: Nbt) {
        self.within(id, |s, path| {
            s.changed = true;
            if matches!(&n, Nbt::Compound(c) if c.is_empty()) { s.entries.remove(path) } else { s.entries.insert(path.to_owned(), n) }
        });
    }
    /// The number at a path, for number providers.
    pub fn number(&self, id: &str, path: &str) -> Option<f64> {
        let path = Path::parse(&mut super::args::Cursor { line: path, at: 0 }).ok()?;
        self.within(gourd_data::strip_ns(id), |s, id| path.find(s.entries.get(id)?).first()?.as_f64())
    }
    pub(super) fn names(&self) -> Vec<String> {
        self.loaded.borrow().iter().flat_map(|(space, s)| s.entries.keys().map(move |k| format!("{space}:{k}"))).collect()
    }
    pub(crate) fn save(&self) -> anyhow::Result<()> {
        let Some(files) = &self.files else { return Ok(()) };
        for (space, s) in self.loaded.borrow_mut().iter_mut().filter(|(space, s)| s.changed && !space.contains("..")) {
            let contents = Nbt::Compound(s.entries.clone().into_iter().collect());
            files.write_file(&Self::file(space), compound! { "data" => compound! { "contents" => contents }, "DataVersion" => DATA_VERSION })?;
            s.changed = false;
        }
        Ok(())
    }
}

/// Everything there is to know about an entity.
pub fn entity_nbt(s: &Server, id: EntityId) -> Option<Nbt> {
    match s.players.get(&id) {
        Some(p) => Some(crate::playerdata::describe(p)),
        None => s.entity(id).map(crate::mobs::describe),
    }
}
/// Changes an entity to match; false for players and things that are gone.
pub fn set_entity_nbt(s: &mut Server, id: EntityId, n: &Nbt) -> bool {
    crate::mobs::change(s, id, n)
}
pub fn block_nbt(s: &Server, dim: Dim, pos: BlockPos) -> Option<Nbt> {
    let mut n = s.world(dim).chunk_at(pos)?.block_entities.get(&pos)?.to_nbt(pos);
    n.remove("keepPacked");
    Some(n)
}
/// Replaces the data of a block that has some; `id` and position stay.
pub(super) fn set_block_nbt(s: &mut Server, dim: Dim, pos: BlockPos, mut n: Nbt) -> bool {
    crate::containers::block_entity(s, dim, pos);
    let state = s.block(dim, pos);
    let Some(chunk) = s.world_mut(dim).chunk_at_mut(pos) else { return false };
    let kind = match chunk.block_entities.get(&pos) {
        Some(b) => b.kind,
        None => match gourd_data::block_entity_of(state) {
            Some(k) => k,
            None => return false,
        },
    };
    n.set("id", full(gourd_data::name_of("block_entity_type", kind)));
    (n.set("x", pos.0), n.set("y", pos.1), n.set("z", pos.2));
    let Some((_, new)) = gourd_world::BlockEntity::from_nbt(n) else { return false };
    chunk.block_entities.insert(pos, new);
    chunk.dirty = true;
    s.block_entity_changed(dim, pos);
    crate::redstone::container_changed(s, dim, pos);
    true
}
pub(crate) fn block_pos(n: &Nbt) -> Option<BlockPos> {
    let v: Vec<i32> = nbt::items(n).filter_map(|c| Some(c.as_i64()? as i32)).collect();
    if let [x, y, z] = v[..] { Some((x, y, z)) } else { None }
}

/// Something with data.
#[derive(Clone)]
enum Place {
    Entity(EntityId),
    Block(Dim, BlockPos),
    Storage(String),
}
impl Place {
    /// `which` is `target` or `source`, as in the command specs.
    fn of(c: &Ctx, which: &str) -> Result<Place, Text> {
        let pos = format!("{which}Pos");
        if c.has(&pos) {
            return Ok(Place::Block(c.origin().dim, c.loaded_pos(&pos)?));
        }
        if c.selector(which).is_some() { Ok(Place::Entity(c.target(which)?)) } else { Ok(Place::Storage(c.str(which).to_owned())) }
    }
    fn read(&self, s: &mut Server) -> Result<Nbt, Text> {
        match self {
            Place::Entity(id) => entity_nbt(s, *id).ok_or_else(|| tr!("argument.entity.notfound.entity")),
            Place::Block(dim, pos) => {
                crate::containers::block_entity(s, *dim, *pos);
                block_nbt(s, *dim, *pos).ok_or_else(|| tr!("commands.data.block.invalid"))
            }
            Place::Storage(id) => Ok(s.storages.get(id)),
        }
    }
    fn write(&self, s: &mut Server, n: Nbt) -> Result<(), Text> {
        match self {
            Place::Entity(id) if !set_entity_nbt(s, *id, &n) => Err(tr!("commands.data.entity.invalid")),
            Place::Block(dim, pos) if !set_block_nbt(s, *dim, *pos, n.clone()) => Err(tr!("commands.data.block.invalid")),
            Place::Storage(id) => {
                s.storages.set(id, n);
                Ok(())
            }
            _ => Ok(()),
        }
    }
    /// Kind in message keys, and what they name it by.
    fn names(&self, c: &Ctx) -> (&'static str, Vec<Text>) {
        match self {
            Place::Entity(id) => ("entity", vec![c.name(*id)]),
            Place::Block(_, (x, y, z)) => ("block", vec![(*x).into(), (*y).into(), (*z).into()]),
            Place::Storage(id) => ("storage", vec![full(id).into()]),
        }
    }
    fn message(&self, c: &Ctx, what: &str, before: Vec<Text>, after: Vec<Text>) -> Text {
        let (kind, names) = self.names(c);
        Text::translate(&format!("commands.data.{kind}.{what}"), before.into_iter().chain(names).chain(after))
    }
    /// Saves new data and says so.
    fn change(&self, c: &mut Ctx, n: Nbt, result: i32) -> Outcome {
        self.write(c.s, n)?;
        let t = self.message(c, "modified", vec![], vec![]);
        c.done(t, result)
    }
}
/// Data of the `source` of a command.
pub(super) fn source(c: &mut Ctx) -> Result<Nbt, Text> {
    Place::of(c, "source")?.read(c.s)
}
/// The only value at a path.
pub(super) fn single(p: &Path, n: &Nbt) -> Result<Nbt, Text> {
    match &p.get(n)?[..] {
        [one] => Ok(one.clone().into_owned()),
        _ => Err(tr!("commands.data.get.multiple")),
    }
}
/// A value as a result: the number itself, or how much is in there.
pub(super) fn measure(n: &Nbt) -> i32 {
    match n {
        Nbt::Compound(c) => c.len().number(),
        Nbt::String(s) => s.encode_utf16().count().number(),
        n => nbt::len(n).map_or_else(|| n.as_f64().unwrap_or(0.0).floor() as i32, |l| l.number()),
    }
}
/// How often the path is there, for `/execute if data`.
pub(super) fn count(c: &mut Ctx) -> Outcome {
    let n = source(c)?;
    Ok(c.path("path").map_or(0, |p| p.find(&n).len()).number())
}
/// Where `/execute store` puts a result: remembers target, path, type and scale.
pub(super) fn keep(c: &Ctx) -> Result<impl Fn(&mut Server, i32) + 'static, Text> {
    let (place, path) = (Place::of(c, "target")?, c.path("path").cloned());
    let (scale, kind) = (c.float("scale").unwrap_or(1.0), c.word("type").unwrap_or("int").to_owned());
    Ok(move |s: &mut Server, result: i32| {
        let v = result as f64 * scale;
        let value = match kind.as_str() {
            "byte" => Nbt::Byte(v as i32 as i8),
            "short" => Nbt::Short(v as i32 as i16),
            "long" => Nbt::Long(v as i64),
            "float" => Nbt::Float(v as f32),
            "double" => Nbt::Double(v),
            _ => Nbt::Int(v as i32),
        };
        if let (Some(path), Ok(mut n)) = (&path, place.read(s))
            && path.set(&mut n, &value).is_ok()
        {
            let _ = place.write(s, n);
        }
    })
}

/// The three kinds of places in a spec: `at` names the argument.
pub(super) fn places(at: &str) -> [String; 3] {
    [format!("block <{at}Pos:pos>"), format!("entity <{at}:entity>"), format!("storage <{at}:id@storages>")]
}
pub(super) fn register(c: &mut Commands) {
    let mut b = c.add("data", 2, "Reads and changes data of entities, blocks and storages");
    for to in places("target") {
        b = b
            .on(&format!("merge {to} <nbt:nbt>"), |c| {
                let to = Place::of(c, "target")?;
                let old = to.read(c.s)?;
                let mut new = old.clone();
                nbt::merge(&mut new, c.nbt("nbt").unwrap_or(&old));
                if nbt::same(&old, &new) { Err(tr!("commands.data.merge.failed")) } else { to.change(c, new, 1) }
            })
            .on(&format!("get {to} [path:path] [scale:double]"), get)
            .on(&format!("remove {to} <path:path>"), |c| {
                let to = Place::of(c, "target")?;
                let mut n = to.read(c.s)?;
                match c.path("path").map_or(0, |p| p.remove(&mut n)) {
                    0 => Err(tr!("commands.data.merge.failed")),
                    removed => to.change(c, n, removed),
                }
            });
        for how in ["<how:append|prepend|set|merge>", "<how:=insert> <index:int>"] {
            let start = format!("modify {to} <targetPath:path> {how}");
            b = b.on(&format!("{start} <with:=value> <value:tag>"), modify);
            for from in places("source") {
                b = b
                    .on(&format!("{start} <with:=from> {from} [sourcePath:path]"), modify)
                    .on(&format!("{start} <with:=string> {from} [sourcePath:path] [start:int] [end:int]"), modify);
            }
            for (at, _) in SCENES {
                b = b
                    .on(&format!("{start} <with:=compute> {at} <kind:=float> <provider:float_provider({})>", context(at)), modify)
                    .on(&format!("{start} <with:=compute> {at} <kind:=integer> <provider:int_provider({})>", context(at)), modify);
            }
        }
    }
    let mut b = c.add("compute", 2, "Shows the result of a number provider");
    for (at, _) in SCENES {
        b = b
            .on(&format!("{at} <kind:=float> <provider:float_provider({})> [scale:double]", context(at)), |c| {
                let n = compute(c)?.as_f64().unwrap_or(0.0);
                let scaled = n * c.float("scale").unwrap_or(1.0);
                c.tell(tr!("commands.compute.result.unnamed.exact", n), scaled.floor() as i32)
            })
            .on(&format!("{at} <kind:=integer> <provider:int_provider({})>", context(at)), |c| {
                let n = compute(c)?.as_i64().unwrap_or(0) as i32;
                c.tell(tr!("commands.compute.result.unnamed.exact", n), n)
            });
    }
}
/// Where number providers are computed, and the name of what is known there.
const SCENES: [(&str, &str); 3] = [("default", "default"), ("entity <computeTarget:entity>", "entity"), ("block <computePos:pos>", "position")];
fn context(at: &str) -> &'static str {
    SCENES.iter().find(|s| s.0 == at).map_or("default", |s| s.1)
}
fn compute(c: &Ctx) -> Result<Nbt, Text> {
    let o = c.origin();
    let (this, pos) = match (c.selector("computeTarget"), c.has("computePos")) {
        (Some(_), _) => (Some(c.target("computeTarget")?), None),
        (_, true) => (None, Some(crate::blocks::center(c.loaded_pos("computePos")?))),
        _ => (o.entity, None),
    };
    let this = this.and_then(|e| c.s.body(e));
    let dim = if c.has("computeTarget") { this.map_or(o.dim, |b| b.dim) } else { o.dim };
    let scene = crate::predicate::scene(c.s, this, dim, pos.or(this.filter(|_| c.has("computeTarget")).map(|b| b.pos)).unwrap_or(o.pos));
    let n = crate::predicate::number(c.json("provider").unwrap_or(&Json::Null), &scene);
    Ok(if c.word("kind") == Some("float") { Nbt::Float(n as f32) } else { Nbt::Int(n as i32) })
}

fn get(c: &mut Ctx) -> Outcome {
    let from = Place::of(c, "target")?;
    let n = from.read(c.s)?;
    let Some(path) = c.path("path") else {
        let t = from.message(c, "query", vec![], vec![nbt::pretty(&n)]);
        return c.tell(t, 1);
    };
    let found = single(path, &n)?;
    let Some(scale) = c.float("scale") else {
        let t = from.message(c, "query", vec![], vec![nbt::pretty(&found)]);
        return c.tell(t, measure(&found));
    };
    let Some(v) = found.as_f64() else { return Err(tr!("commands.data.get.invalid", &path.text)) };
    let result = (v * scale).floor() as i32;
    let t = from.message(c, "get", vec![Text::plain(&*path.text)], vec![format!("{scale:.2}").into(), result.into()]);
    c.tell(t, result)
}
fn modify(c: &mut Ctx) -> Outcome {
    let to = Place::of(c, "target")?;
    let values = match c.word("with") {
        Some("value") => vec![c.nbt("value").cloned().unwrap_or(Nbt::Byte(0))],
        Some("compute") => vec![compute(c)?],
        with => {
            let n = source(c)?;
            let found = match c.path("sourcePath") {
                Some(p) => p.get(&n)?.into_iter().map(|v| v.into_owned()).collect(),
                None => vec![n],
            };
            if with == Some("string") { found.iter().map(|v| part(c, v)).collect::<Result<_, _>>()? } else { found }
        }
    };
    let mut n = to.read(c.s)?;
    let Some(path) = c.path("targetPath") else { return Ok(0) };
    let object = |v: &Nbt| if matches!(v, Nbt::Compound(_)) { Ok(()) } else { Err(tr!("commands.data.modify.expected_object", nbt::text(v))) };
    let changed = match c.word("how") {
        Some("append") => path.insert(&mut n, -1, &values)?,
        Some("prepend") => path.insert(&mut n, 0, &values)?,
        Some("insert") => path.insert(&mut n, c.int("index").unwrap_or(0), &values)?,
        Some("merge") => {
            let mut all = Nbt::Compound(vec![]);
            for v in &values {
                object(v)?;
                nbt::merge(&mut all, v);
            }
            let (mut changed, mut wrong) = (0, None);
            path.change(&mut n, &|| Nbt::Compound(vec![]), &mut |t| {
                if let Err(e) = object(t) {
                    wrong = Some(e);
                    return;
                }
                let old = t.clone();
                nbt::merge(t, &all);
                changed += !nbt::same(&old, t) as i32;
            });
            wrong.map_or(Ok(changed), Err)?
        }
        _ => path.set(&mut n, values.last().unwrap_or(&Nbt::Byte(0)))?,
    };
    if changed == 0 { Err(tr!("commands.data.merge.failed")) } else { to.change(c, n, changed) }
}
/// `string`: a value as text, maybe only a part of it.
fn part(c: &Ctx, v: &Nbt) -> Result<Nbt, Text> {
    let text = match v {
        Nbt::String(s) => s.clone(),
        Nbt::Compound(_) => return Err(tr!("commands.data.modify.expected_value", nbt::text(v))),
        v if nbt::len(v).is_some() => return Err(tr!("commands.data.modify.expected_value", nbt::text(v))),
        v => nbt::text(v),
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let at = |name: &str, default: usize| c.int(name).map_or(default as i32, |i| if i < 0 { i + units.len() as i32 } else { i });
    let (start, end) = (at("start", 0), at("end", units.len()));
    match (usize::try_from(start), usize::try_from(end)) {
        (Ok(a), Ok(b)) if a <= b && b <= units.len() => Ok(Nbt::String(String::from_utf16_lossy(&units[a..b]))),
        _ => Err(tr!("commands.data.modify.invalid_substring", start, end)),
    }
}

/// Fills in what a text refers to: names behind selectors, scores, stored data.
pub(super) fn resolve(c: &mut Ctx, t: &Json) -> Text {
    match t {
        Json::Object(o) => {
            let separator = o.get("separator").map_or_else(|| Text::plain(", ").color("gray"), |s| resolve(c, s));
            let joined = |all: Vec<Text>| {
                all.into_iter()
                    .enumerate()
                    .fold(Text::plain(""), |out, (i, t)| if i > 0 { out.append(separator.clone()).append(t) } else { out.append(t) })
            };
            let text = |k: &str| o.get(k).and_then(Json::as_str);
            let replaced = if let Some(line) = text("selector") {
                let sel = super::Selector::parse(&mut super::args::Cursor { line, at: 0 }, 2, false, false);
                let names = sel.map(|s| s.find(c.s, &c.origin())).unwrap_or_default();
                Some(joined(names.into_iter().map(|id| c.name(id)).collect()))
            } else if let Some(score) = o.get("score") {
                let name = score["name"].as_str().unwrap_or_default();
                let found =
                    super::Selector::parse(&mut super::args::Cursor { line: name, at: 0 }, 2, true, false).ok().filter(|_| name.starts_with('@'));
                let name = found.and_then(|s| s.find(c.s, &c.origin()).first().map(|id| c.s.score_name(*id))).unwrap_or(name.to_owned());
                let name = if name == "*" { c.origin().entity.map_or(name, |e| c.s.score_name(e)) } else { name };
                let value = score["objective"].as_str().and_then(|o| c.s.scoreboard.get(&name, o));
                Some(value.map_or(Text::plain(""), Text::from))
            } else if let Some(line) = text("nbt") {
                let place = place_in_text(c, o);
                let data = place.and_then(|p| p.read(c.s).ok());
                let path = Path::parse(&mut super::args::Cursor { line, at: 0 }).ok();
                let found: Vec<Nbt> = path.zip(data.as_ref()).map_or(vec![], |(p, n)| p.find(n).into_iter().map(|v| v.into_owned()).collect());
                let interpret = o.get("interpret") == Some(&Json::Bool(true));
                let show = |c: &mut Ctx, n: Nbt| match &n {
                    n if interpret => super::args::text_component(&n.to_json()).map_or(Text::plain(""), |t| resolve(c, &t.0)),
                    Nbt::String(s) => Text::plain(&**s),
                    n => Text::plain(nbt::text(n)),
                };
                Some(joined(found.into_iter().map(|n| show(c, n)).collect()))
            } else {
                None
            };
            let mut out = replaced.unwrap_or(Text(Json::Object(Default::default())));
            for (k, v) in o {
                match k.as_str() {
                    "selector" | "score" | "nbt" | "separator" | "block" | "entity" | "storage" | "interpret" => {}
                    "extra" => {
                        for e in v.as_array().into_iter().flatten() {
                            let e = resolve(c, e);
                            out = out.append(e);
                        }
                    }
                    "with" => out.0["with"] = v.as_array().into_iter().flatten().map(|w| resolve(c, w).0).collect(),
                    _ => out.0[k] = v.clone(),
                }
            }
            out
        }
        t => Text(t.clone()),
    }
}
fn place_in_text(c: &Ctx, o: &serde_json::Map<String, Json>) -> Option<Place> {
    let text = |k: &str| o.get(k).and_then(Json::as_str);
    if let Some(id) = text("storage") {
        return Some(Place::Storage(gourd_data::strip_ns(id).to_owned()));
    }
    if let Some(line) = text("entity") {
        let sel = super::Selector::parse(&mut super::args::Cursor { line, at: 0 }, 2, false, false).ok()?;
        return sel.find(c.s, &c.origin()).first().map(|id| Place::Entity(*id));
    }
    let line = text("block")?;
    let at = super::Coord::three(&mut super::args::Cursor { line, at: 0 }, false).ok()?;
    Some(Place::Block(c.origin().dim, crate::entity::block_pos(super::Coord::resolve(&at, &c.origin()))))
}
