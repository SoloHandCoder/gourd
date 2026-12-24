//! Data packs: functions with their tags, and the predicates, loot tables and item modifiers commands refer to.
//!
//! Functions are parsed when they are loaded. Those with macro lines are parsed again for new arguments, and the last
//! few results are kept. The commands here are `/function`, `/return`, `/schedule`, `/reload` and `/datapack`.
use super::engine::{self, Stack, Then};
use super::select::Origin;
use super::tree::{Commands, Parsed, Step, Target};
use super::{Ctx, Outcome, Source, brackets, data, join};
use crate::config::Config;
use crate::server::Server;
use gourd_data::strip_ns;
use gourd_protocol::{Nbt, Text, compound};
use serde_json::Value as Json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Level of the commands a function may use.
const LEVEL: i32 = 2;
/// How many results of a macro are kept.
const KEPT: usize = 8;
/// Folders with JSON files, and what their lists are called for completion.
const JSON: [(&str, &str); 3] = [("loot_table", "loot_tables"), ("predicate", "predicates"), ("item_modifier", "modifiers")];
/// Pack that is always there, for `/datapack`.
const VANILLA: &str = "vanilla";

/// Name with namespace.
pub fn full(id: &str) -> String {
    match id.strip_prefix('#') {
        Some(tag) => format!("#{}", full(tag)),
        None if id.contains(':') => id.to_owned(),
        None => format!("minecraft:{id}"),
    }
}

/// A function ready to run.
pub(super) struct Compiled {
    pub id: String,
    pub commands: Vec<Arc<Parsed>>,
}
/// What a function file says.
struct Function {
    lines: Vec<Line>,
    /// Names of all macro arguments.
    params: Vec<String>,
    /// Without macro lines there is only one, with them the last used are at the end.
    ready: Vec<(Vec<String>, Arc<Compiled>)>,
}
#[derive(Clone, Debug, PartialEq)]
enum Line {
    Plain(String),
    /// (text before, argument), and the text at the end
    Macro(Vec<(String, String)>, String),
}

fn read_lines(text: &str) -> Result<Vec<Line>, String> {
    let mut out = vec![];
    let mut lines = text.lines().enumerate();
    while let Some((n, line)) = lines.next() {
        let mut line = line.trim().to_owned();
        while let Some(start) = line.strip_suffix('\\') {
            let next = lines.next().ok_or("Line continuation at end of file")?.1;
            line = format!("{start}{}", next.trim());
        }
        match line.chars().next() {
            None | Some('#') => {}
            Some('/') => return Err(format!("Line {}: commands are written without '/', comments start with '#'", n + 1)),
            Some('$') => out.push(macro_line(&line[1..]).map_err(|e| format!("Line {}: {e}", n + 1))?),
            _ => out.push(Line::Plain(line)),
        }
    }
    Ok(out)
}
fn macro_line(mut line: &str) -> Result<Line, String> {
    let mut parts = vec![];
    while let Some((before, rest)) = line.split_once("$(") {
        let (name, after) = rest.split_once(')').ok_or("Unterminated macro variable")?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(format!("Invalid macro variable name '{name}'"));
        }
        parts.push((before.to_owned(), name.to_owned()));
        line = after;
    }
    if parts.is_empty() { Err("No variables in macro".into()) } else { Ok(Line::Macro(parts, line.to_owned())) }
}
/// The text a macro argument is replaced with.
fn plain(n: &Nbt) -> String {
    match n {
        Nbt::String(s) => s.clone(),
        Nbt::Float(_) | Nbt::Double(_) => n.as_f64().unwrap_or(0.0).to_string(),
        n => n.as_i64().map_or_else(|| super::nbt::text(n), |i| i.to_string()),
    }
}

impl Function {
    fn compile(&mut self, commands: &Commands, id: &str, args: Option<&Nbt>) -> Result<Arc<Compiled>, Text> {
        let failed = |why: Text| tr!("commands.function.instantiationFailure", full(id), why);
        let mut values = vec![];
        for p in &self.params {
            let args = args.ok_or_else(|| failed(tr!("commands.function.error.missing_arguments", full(id))))?;
            values.push(plain(args.get(p).ok_or_else(|| failed(tr!("commands.function.error.missing_argument", full(id), p.as_str())))?));
        }
        if let Some(i) = self.ready.iter().position(|r| r.0 == values) {
            let found = self.ready.remove(i);
            let out = found.1.clone();
            self.ready.push(found);
            return Ok(out);
        }
        let mut list = vec![];
        for l in &self.lines {
            let line = match l {
                Line::Plain(t) => std::borrow::Cow::Borrowed(t),
                Line::Macro(parts, end) => {
                    let value = |name| self.params.iter().position(|p| p == name).map_or("", |i| values[i].as_str());
                    std::borrow::Cow::Owned(parts.iter().map(|(before, name)| format!("{before}{}", value(name))).collect::<String>() + end)
                }
            };
            let parsed = commands.parse(&line, LEVEL);
            list.push(Arc::new(parsed.map_err(|e| failed(tr!("commands.function.error.parse", full(id), line.as_str(), e.message)))?));
        }
        let c = Arc::new(Compiled { id: full(id), commands: list });
        if self.ready.len() >= KEPT {
            self.ready.remove(0);
        }
        self.ready.push((values, c.clone()));
        Ok(c)
    }
}

/// A function that runs later.
#[derive(Clone, Debug, PartialEq)]
struct Event {
    time: i64,
    /// With `#` for tags.
    id: String,
}

/// Everything that was read from data packs, and the functions waiting to run.
#[derive(Default)]
pub struct Library {
    functions: HashMap<String, Function>,
    tags: HashMap<String, Vec<String>>,
    json: HashMap<&'static str, HashMap<String, Json>>,
    /// Functions of `#minecraft:tick`.
    every_tick: Vec<Arc<Compiled>>,
    /// `#minecraft:load` has to run.
    fresh: bool,
    /// Version of the commands everything was parsed with.
    version: u64,
    /// Sorted by time.
    events: Vec<Event>,
}
impl Library {
    /// Reads the packs in this order, later ones win.
    fn read(config: &Config, packs: &[String]) -> Library {
        let mut l = Library { fresh: true, ..Default::default() };
        for p in packs.iter().filter_map(|p| p.strip_prefix("file/")) {
            match pack_files(&folder(config).join(p)) {
                Ok(files) => files.into_iter().for_each(|(name, bytes)| l.file(p, &name, &bytes)),
                Err(e) => tracing::error!("can't read data pack {p}: {e:#}"),
            }
        }
        l
    }
    fn file(&mut self, pack: &str, name: &str, bytes: &[u8]) {
        let Some((space, path)) = name.strip_prefix("data/").and_then(|n| n.split_once('/')) else { return };
        let id = |rest: &str| strip_ns(&format!("{space}:{rest}")).to_owned();
        let within = |folder: &str, end: &str| path.strip_prefix(folder)?.strip_prefix('/')?.strip_suffix(end).map(id);
        let json = || {
            let read = serde_json::from_slice::<Json>(bytes);
            read.inspect_err(|e| tracing::error!("data pack {pack}: {name}: {e}")).ok()
        };
        if let Some(id) = within("function", ".mcfunction") {
            match read_lines(&String::from_utf8_lossy(bytes)) {
                Ok(lines) => {
                    let mut params: Vec<String> = vec![];
                    for (_, p) in lines.iter().flat_map(|l| if let Line::Macro(parts, _) = l { &parts[..] } else { &[] }) {
                        if !params.contains(p) {
                            params.push(p.clone());
                        }
                    }
                    self.functions.insert(id, Function { lines, params, ready: vec![] });
                }
                Err(e) => tracing::error!("data pack {pack}: function {}: {e}", full(&id)),
            }
        } else if let Some(id) = within("tags/function", ".json") {
            let Some(j) = json() else { return };
            let tag = self.tags.entry(id).or_default();
            if j["replace"] == true {
                tag.clear();
            }
            for v in j["values"].as_array().into_iter().flatten().filter_map(|v| v.as_str().or(v["id"].as_str())) {
                let v = v.strip_prefix('#').map_or(strip_ns(v).to_owned(), |t| format!("#{}", strip_ns(t)));
                if !tag.contains(&v) {
                    tag.push(v);
                }
            }
        } else if let Some((id, list)) = JSON.iter().find_map(|(folder, list)| Some((within(folder, ".json")?, *list)))
            && let Some(j) = json()
        {
            self.json.entry(list).or_default().insert(id, j);
        }
    }
    /// Parses all functions that have no arguments; broken ones are gone afterwards.
    fn compile(&mut self, commands: &Commands) {
        self.version = commands.version;
        self.functions.retain(|id, f| {
            f.ready.clear();
            let ok = if f.params.is_empty() { f.compile(commands, id, None).map(drop) } else { Ok(()) };
            ok.inspect_err(|e| tracing::error!("{}", e.to_plain())).is_ok()
        });
        self.every_tick = self.find(commands, "#tick", None).unwrap_or_default();
    }
    /// Names of the functions in a tag, each once.
    fn members(&self, tag: &str) -> Vec<String> {
        fn go(l: &Library, tag: &str, seen: &mut Vec<String>, out: &mut Vec<String>) {
            seen.push(tag.to_owned());
            for m in l.tags.get(tag).into_iter().flatten() {
                match m.strip_prefix('#') {
                    Some(t) if !seen.iter().any(|s| s == t) => go(l, t, seen, out),
                    None if !out.contains(m) => out.push(m.clone()),
                    _ => {}
                }
            }
        }
        let mut out = vec![];
        go(self, tag, &mut vec![], &mut out);
        out
    }
    /// The function with a name, or those of a `#tag`.
    fn find(&mut self, commands: &Commands, name: &str, args: Option<&Nbt>) -> Result<Vec<Arc<Compiled>>, Text> {
        if self.version != commands.version {
            self.compile(commands);
        }
        let Some(tag) = name.strip_prefix('#') else {
            let f = self.functions.get_mut(name).ok_or_else(|| tr!("arguments.function.unknown", full(name)))?;
            return Ok(vec![f.compile(commands, name, args)?]);
        };
        if !self.tags.contains_key(tag) {
            return Err(tr!("arguments.function.tag.unknown", full(tag)));
        }
        let members = self.members(tag);
        members.iter().filter_map(|m| Some(self.functions.get_mut(m)?.compile(commands, m, args))).collect()
    }
    /// A loot table, predicate or item modifier of a pack.
    pub fn json(&self, list: &str, id: &str) -> Option<&Json> {
        self.json.get(list)?.get(strip_ns(id))
    }
    /// For completion.
    pub(super) fn names(&self, list: &str) -> Vec<String> {
        match list {
            "functions" => self.functions.keys().map(|f| full(f)).chain(self.tags.keys().map(|t| format!("#{}", full(t)))).collect(),
            "schedules" => self.events.iter().map(|e| full(&e.id)).collect(),
            _ => {
                let own = self.json.get(list).into_iter().flat_map(|m| m.keys());
                let vanilla = gourd_data::LOOT_TABLES.as_object().filter(|_| list == "loot_tables");
                own.chain(vanilla.into_iter().flat_map(|t| t.keys())).map(|k| full(k)).collect()
            }
        }
    }

    pub(crate) fn save_events(&self) -> Nbt {
        let one = |e: &Event| {
            let kind = if e.id.starts_with('#') { "minecraft:function_tag" } else { "minecraft:function" };
            let id = full(&e.id);
            let call = compound! { "type" => kind, "id" => id.trim_start_matches('#') };
            compound! { "trigger_time" => e.time, "id" => id, "callback" => call }
        };
        compound! { "events" => self.events.iter().map(one).collect::<Vec<_>>() }
    }
    pub(crate) fn load_events(&mut self, saved: Option<Nbt>) {
        for e in saved.as_ref().and_then(|n| n.get("events")).map_or(&[][..], Nbt::as_list) {
            let call = e.get("callback");
            let (Some(time), Some(id)) = (e.i64("trigger_time"), call.and_then(|c| c.str("id"))) else { continue };
            let tag = call.and_then(|c| c.str("type")).map(strip_ns) == Some("function_tag");
            self.schedule(Event { time, id: format!("{}{}", if tag { "#" } else { "" }, strip_ns(id)) });
        }
    }
    fn schedule(&mut self, e: Event) {
        if !self.events.contains(&e) {
            let at = self.events.partition_point(|o| o.time <= e.time);
            self.events.insert(at, e);
        }
    }
}

fn folder(config: &Config) -> PathBuf {
    Path::new(&config.world_dir).join("datapacks")
}
/// Names of all packs in the world's folder.
fn available(config: &Config) -> Vec<String> {
    if !config.persistent() {
        return vec![];
    }
    let is_pack = |p: &Path| p.join("pack.mcmeta").is_file() || p.is_file() && p.extension().is_some_and(|e| e == "zip");
    let all = std::fs::read_dir(folder(config)).into_iter().flatten().flatten().filter(|f| is_pack(&f.path()));
    let mut all: Vec<String> = all.filter_map(|f| Some(format!("file/{}", f.file_name().to_str()?))).collect();
    all.sort();
    all
}
/// Every file of a pack: a folder or a zip file.
fn pack_files(path: &Path) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    fn walk(dir: &Path, name: &str, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
        for f in std::fs::read_dir(dir)? {
            let f = f?;
            let name = format!("{name}/{}", f.file_name().to_string_lossy());
            if f.path().is_dir() { walk(&f.path(), &name, out)? } else { out.push((name, std::fs::read(f.path())?)) }
        }
        Ok(())
    }
    if path.is_file() {
        return unzip(&std::fs::read(path)?);
    }
    let mut out = vec![];
    if path.join("data").is_dir() {
        walk(&path.join("data"), "data", &mut out)?;
    }
    // so that tags always come out the same
    out.sort();
    Ok(out)
}
/// Contents of a zip file, as far as they belong to a data pack.
fn unzip(zip: &[u8]) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    use anyhow::{Context, bail};
    use std::io::Read;
    /// Unpacked size at which a file is refused.
    const LARGEST: u64 = 64 << 20;
    let number = |at: usize, n: usize| -> anyhow::Result<usize> {
        let b = zip.get(at..at + n).context("cut off")?;
        Ok(b.iter().rev().fold(0, |v, b| v << 8 | *b as usize))
    };
    let end = zip.windows(4).rposition(|w| w == b"PK\x05\x06").context("not a zip file")?;
    let (count, mut at) = (number(end + 10, 2)?, number(end + 16, 4)?);
    let mut out = vec![];
    for _ in 0..count {
        if zip.get(at..at + 4) != Some(b"PK\x01\x02") {
            bail!("broken directory");
        }
        let (method, size, name_len) = (number(at + 10, 2)?, number(at + 20, 4)?, number(at + 28, 2)?);
        let (skip, local) = (number(at + 30, 2)? + number(at + 32, 2)?, number(at + 42, 4)?);
        let name = String::from_utf8_lossy(zip.get(at + 46..at + 46 + name_len).context("cut off")?).into_owned();
        at += 46 + name_len + skip;
        if !name.starts_with("data/") || name.ends_with('/') {
            continue;
        }
        let start = local + 30 + number(local + 26, 2)? + number(local + 28, 2)?;
        let packed = zip.get(start..start + size).context("cut off")?;
        let mut bytes = vec![];
        match method {
            0 => bytes.extend(packed),
            8 => drop(flate2::read::DeflateDecoder::new(packed).take(LARGEST).read_to_end(&mut bytes)?),
            m => bail!("{name} uses the unsupported compression {m}"),
        }
        out.push((name, bytes));
    }
    out.sort();
    Ok(out)
}

/// Enabled packs in the order they are read. New ones in the folder are enabled at the end.
fn enabled(s: &Server) -> Vec<String> {
    let list =
        |k: &str| s.level.get("DataPacks").and_then(|d| d.get(k)).map_or(vec![], |l| l.as_list().iter().filter_map(Nbt::as_str).collect::<Vec<_>>());
    let there = available(&s.config);
    let mut out: Vec<String> = vec![VANILLA.into()];
    out.extend(list("Enabled").into_iter().filter(|p| there.iter().any(|t| t == p)).map(str::to_owned));
    let off = list("Disabled");
    let new: Vec<String> = there.into_iter().filter(|p| !out.contains(p) && !off.contains(&p.as_str())).collect();
    out.extend(new);
    out
}
/// Remembers which packs are on, and reads them.
fn load_packs(s: &mut Server, on: Vec<String>) {
    // also those that aren't there: vanilla lists its experiments
    let old = s.level.get("DataPacks").and_then(|d| d.get("Disabled")).map_or(&[][..], Nbt::as_list).iter().filter_map(Nbt::as_str);
    let mut off: Vec<String> = old.map(str::to_owned).chain(available(&s.config)).filter(|p| !on.contains(p)).collect();
    off.sort();
    off.dedup();
    let off: Vec<Nbt> = off.into_iter().map(Nbt::from).collect();
    let mut new = Library::read(&s.config, &on);
    s.level.set("DataPacks", compound! { "Enabled" => on.into_iter().map(Nbt::from).collect::<Vec<_>>(), "Disabled" => off });
    new.events = std::mem::take(&mut s.functions.events);
    new.compile(&s.commands);
    if !new.functions.is_empty() {
        tracing::info!("Loaded {} functions", new.functions.len());
    }
    s.functions = new;
}
/// Reads the data packs of the world, at the start and for `/reload`.
pub fn reload(s: &mut Server) {
    load_packs(s, enabled(s));
}

/// Who runs functions that nobody called.
fn nobody(s: &Server) -> Stack {
    let at = Origin { entity: None, ..Stack::of(s, Source::Console).at };
    let mut stack = Stack::new(Source::Console, at, LEVEL);
    stack.silent = true;
    stack
}
/// Runs the functions of the load and tick tags and those that are due.
pub fn tick(s: &mut Server) {
    if !s.ticking.runs() {
        return;
    }
    if s.functions.fresh {
        s.functions.fresh = false;
        call(s, "#load");
    }
    if s.functions.version != s.commands.version {
        s.functions.compile(&s.commands);
    }
    if !s.functions.every_tick.is_empty() {
        engine::call(s, s.functions.every_tick.clone(), nobody(s));
    }
    while s.functions.events.first().is_some_and(|e| e.time <= s.game_time as i64) {
        let e = s.functions.events.remove(0);
        call(s, &e.id);
    }
}
fn call(s: &mut Server, name: &str) {
    if let Ok(f) = s.functions.find(&s.commands, name, None) {
        engine::call(s, f, nobody(s));
    }
}

impl Ctx<'_> {
    /// The functions of an argument, with arguments for those that are macros.
    pub(super) fn functions(&mut self, name: &str, args: Option<&Nbt>) -> Result<Vec<Arc<Compiled>>, Text> {
        self.s.functions.find(&self.s.commands, self.str(name), args)
    }
}

pub(super) fn register(c: &mut Commands) {
    c.add("function", 2, "Runs functions of a data pack")
        .on("<name:function> [arguments:nbt]", |c| {
            let args = c.nbt("arguments");
            function(c, args)
        })
        .on("<name:function> with block <sourcePos:pos> [path:path]", |c| with(c))
        .on("<name:function> with entity <source:entity> [path:path]", |c| with(c))
        .on("<name:function> with storage <source:id@storages> [path:path]", |c| with(c));
    c.add("return", 2, "Ends a function and sets its result")
        .on("<value:int>", |c| {
            let n = c.int("value").unwrap_or(0);
            c.then = Then::Return(true, n);
            Ok(n)
        })
        .on("fail", |c| {
            c.then = Then::Return(false, 0);
            Ok(0)
        })
        .then("run", Step::Return, Target::Root);
    c.add("schedule", 2, "Runs a function later").on("function <function:function> <time:time> [mode:append|replace]", schedule).on(
        "clear <id:function@schedules>",
        |c| {
            let id = c.str("id");
            let before = c.s.functions.events.len();
            c.s.functions.events.retain(|e| e.id != id);
            match before - c.s.functions.events.len() {
                0 => Err(tr!("commands.schedule.cleared.failure", full(id))),
                n => c.done(tr!("commands.schedule.cleared.success", n, full(id)), n),
            }
        },
    );
    c.add("reload", 2, "Reads the data packs again").on("", |c| {
        c.done(tr!("commands.reload.success"), 0)?;
        reload(c.s);
        Ok(0)
    });
    c.add("datapack", 2, "Turns data packs on and off")
        .on("enable <name:quoted@packs_off> [place:first|last]", |c| enable(c))
        .on("enable <name:quoted@packs_off> <place:before|after> <existing:quoted@packs_on>", |c| enable(c))
        .on("disable <name:quoted@packs_on>", |c| {
            let (name, mut on) = (known(c, "name")?, enabled(c.s));
            if !on.contains(&name) || name == VANILLA {
                return Err(tr!("commands.datapack.disable.failed", name));
            }
            on.retain(|p| *p != name);
            c.done(tr!("commands.datapack.modify.disable", brackets(name)), on.len())?;
            load_packs(c.s, on);
            Ok(0)
        })
        .on("create <id:quoted> <description:component>", create)
        .on("list [which:available|enabled]", |c| {
            let on = enabled(c.s);
            let off: Vec<String> = available(&c.s.config).into_iter().filter(|p| !on.contains(p)).collect();
            let mut total = 0;
            for (which, list) in [("enabled", on), ("available", off)] {
                if c.word("which").is_some_and(|w| w != which) {
                    continue;
                }
                total += match list.len() {
                    0 => c.tell(tr!(&format!("commands.datapack.list.{which}.none")), 0)?,
                    n => c.tell(tr!(&format!("commands.datapack.list.{which}.success"), n, join(list.into_iter().map(brackets))), n)?,
                };
            }
            Ok(total)
        });
}
/// Packs for completion.
pub(super) fn pack_names(s: &Server, on: bool) -> Vec<String> {
    let active = enabled(s);
    let all = if on { active } else { available(&s.config).into_iter().filter(|p| !active.contains(p)).collect() };
    all.into_iter().map(|p| format!("{p:?}")).collect()
}
fn known(c: &Ctx, name: &str) -> Result<String, Text> {
    let name = c.str(name);
    let found = name == VANILLA || available(&c.s.config).iter().any(|p| p == name);
    if found { Ok(name.to_owned()) } else { Err(tr!("commands.datapack.unknown", name)) }
}
fn enable(c: &mut Ctx) -> Outcome {
    let (name, mut on) = (known(c, "name")?, enabled(c.s));
    if on.contains(&name) {
        return Err(tr!("commands.datapack.enable.failed", name));
    }
    let place = c.word("place").unwrap_or("last");
    let at = match place {
        "first" => 1,
        "last" => on.len(),
        _ => {
            let other = known(c, "existing")?;
            let i = on.iter().position(|p| *p == other).ok_or_else(|| tr!("commands.datapack.disable.failed", other))?;
            (i + (place == "after") as usize).max(1)
        }
    };
    on.insert(at, name.clone());
    c.done(tr!("commands.datapack.modify.enable", brackets(name)), on.len())?;
    load_packs(c.s, on);
    Ok(0)
}
fn create(c: &mut Ctx) -> Outcome {
    if c.at.level < 4 {
        return Err(tr!("command.unknown.command"));
    }
    let name = c.str("id");
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_- ".contains(&b)) {
        return Err(tr!("commands.datapack.create.invalid_name", name));
    }
    let path = folder(&c.s.config).join(name);
    if !c.s.config.persistent() {
        return Err(tr!("commands.datapack.create.io_failure", name));
    }
    if path.exists() {
        return Err(tr!("commands.datapack.create.already_exists", name));
    }
    let format = gourd_data::DATA_PACK_FORMAT;
    let meta = serde_json::json!({ "pack": { "description": c.shown_text("description").0, "min_format": format, "max_format": format } });
    let made = std::fs::create_dir_all(path.join("data")).and_then(|()| std::fs::write(path.join("pack.mcmeta"), format!("{meta:#}")));
    if let Err(e) = made {
        tracing::error!("could not create {}: {e}", path.display());
        return Err(tr!("commands.datapack.create.io_failure", name));
    }
    c.done(tr!("commands.datapack.create.success", name), 1)
}

fn with(c: &mut Ctx) -> Outcome {
    let n = data::source(c)?;
    let found = match c.path("path") {
        Some(p) => data::single(p, &n)?,
        None => n,
    };
    if !matches!(found, Nbt::Compound(_)) {
        return Err(tr!("commands.function.error.argument_not_compound", super::nbt::kind(&found)));
    }
    function(c, Some(&found))
}
fn function(c: &mut Ctx, args: Option<&Nbt>) -> Outcome {
    let list = c.functions("name", args)?;
    match &list[..] {
        [] => return Err(tr!("commands.function.scheduled.no_functions", full(c.str("name")))),
        [one] => c.done(tr!("commands.function.scheduled.single", one.id.as_str()), 0)?,
        all => c.done(tr!("commands.function.scheduled.multiple", join(all.iter().map(|f| f.id.as_str().into()))), 0)?,
    };
    c.then = Then::Call(list);
    Ok(0)
}
fn schedule(c: &mut Ctx) -> Outcome {
    let (id, ticks) = (c.str("function"), c.int("time").unwrap_or(0));
    if ticks == 0 {
        return Err(tr!("commands.schedule.same_tick"));
    }
    let l = &mut c.s.functions;
    let kind = match id.strip_prefix('#') {
        Some(tag) if !l.tags.contains_key(tag) => return Err(tr!("arguments.function.tag.unknown", full(tag))),
        Some(_) => "tag",
        None => match l.functions.get(id) {
            None => return Err(tr!("arguments.function.unknown", full(id))),
            Some(f) if !f.params.is_empty() => return Err(tr!("commands.schedule.macro")),
            _ => "function",
        },
    };
    let time = c.s.game_time as i64 + ticks as i64;
    let append = c.word("mode") == Some("append");
    let l = &mut c.s.functions;
    if !append {
        l.events.retain(|e| e.id != id);
    }
    l.schedule(Event { time, id: id.into() });
    c.done(tr!(&format!("commands.schedule.created.{kind}"), full(id).trim_start_matches('#'), ticks, time), time % i32::MAX as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        let read = read_lines("# hi\n  say a\n\nsay b \\\n   c\n$say $(x) and $(y_2)!").unwrap();
        let plain = |t: &str| Line::Plain(t.into());
        let mac = Line::Macro(vec![("say ".into(), "x".into()), (" and ".into(), "y_2".into())], "!".into());
        assert_eq!(read, [plain("say a"), plain("say b c"), mac]);
        for bad in ["/say a", "$say a", "$say $(a b)", "$say $(a", "say \\"] {
            assert!(read_lines(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn packs() {
        let mut l = Library::default();
        l.file("a", "data/x/tags/function/t.json", br##"{"values":["x:one","#x:u",{"id":"tick","required":false}]}"##);
        l.file("b", "data/x/tags/function/t.json", br#"{"values":["x:two"]}"#);
        l.file("b", "data/x/tags/function/u.json", br##"{"values":["#x:t","x:one"]}"##);
        l.file("b", "data/x/predicate/deep/p.json", br#"{"type":"random_chance","chance":1}"#);
        assert_eq!(l.members("x:t"), ["x:one", "tick", "x:two"]);
        assert!(l.json("predicates", "x:deep/p").is_some());
        l.schedule(Event { time: 9, id: "#x:t".into() });
        l.schedule(Event { time: 5, id: "tick".into() });
        let mut back = Library::default();
        back.load_events(Some(l.save_events()));
        assert_eq!(back.events, l.events);
        assert_eq!(back.events[0].time, 5);
    }
    #[test]
    fn zip_files() {
        // one stored file
        let mut zip = vec![];
        let content = b"say hi";
        let name = b"data/a/function/x.mcfunction";
        zip.extend(b"PK\x03\x04");
        zip.extend([0; 22]);
        zip.extend((name.len() as u16).to_le_bytes());
        zip.extend([0, 0]);
        zip.extend(name);
        zip.extend(content);
        let start = zip.len() as u32;
        zip.extend(b"PK\x01\x02");
        zip.extend([0; 16]);
        zip.extend((content.len() as u32).to_le_bytes());
        zip.extend((content.len() as u32).to_le_bytes());
        zip.extend((name.len() as u16).to_le_bytes());
        zip.extend([0; 16]);
        zip.extend(name);
        zip.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
        zip.extend((zip.len() as u32 - start).to_le_bytes());
        zip.extend(start.to_le_bytes());
        zip.extend([0, 0]);
        assert_eq!(unzip(&zip).unwrap(), [("data/a/function/x.mcfunction".to_owned(), b"say hi".to_vec())]);
        assert!(unzip(&zip[..zip.len() - 30]).is_err() && unzip(b"").is_err());
    }
}
