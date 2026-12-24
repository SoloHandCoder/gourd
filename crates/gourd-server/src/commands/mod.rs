//! Commands from chat, console, command blocks, functions and plugins.
//!
//! [`tree`] knows which commands exist and turns a line into something that can run again and again, [`engine`] runs it.
//! What a handler gets is a [`Ctx`]; it returns a number for `/execute store`, or why it failed.

/// A text of the game by its key, with anything that turns into a text filled in.
macro_rules! tr {
    ($key:expr) => { gourd_protocol::Text::translate($key, []) };
    ($key:expr, $($with:expr),+ $(,)?) => { gourd_protocol::Text::translate($key, [$(gourd_protocol::Text::from($with)),+]) };
}

mod admin;
mod advancement;
pub mod args;
mod bulk;
mod data;
mod engine;
mod execute;
pub mod functions;
mod items;
mod misc;
pub mod nbt;
mod places;
mod player;
mod scores;
pub mod select;
mod tree;
mod world;

pub use data::{Storages, block_nbt, entity_nbt, set_entity_nbt};
pub use engine::Stack;
pub use items::{entity_slot, set_entity_slot};
pub use misc::sprint_report;
pub use tree::{ArgKind, Command, Commands, DynamicHandler, send_tree, suggest};

use crate::entity::{EntityId, Vec3};
use crate::player::GameMode;
use crate::server::Server;
use args::{BlockFilter, Holders, ItemFilter, Value};
use engine::Then;
use gourd_protocol::{ItemStack, Nbt, Text};
use gourd_world::{BlockPos, Dim};
use select::{Coord, Origin, Range, Selector};
use serde_json::Value as Json;
use std::collections::HashMap;
use std::sync::Arc;

/// Where a command came from and where answers go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Console,
    Player(EntityId),
    /// A command block, see `command_block.rs`.
    Block(Dim, BlockPos),
    Minecart(EntityId),
}

/// A number for `/execute store`, or what went wrong.
pub type Outcome = Result<i32, Text>;
/// One argument the way it was parsed: name, typed text, value (`None` for a chosen word).
type Given = (String, String, Option<Value>);

/// A running command: the server, who runs it where, and its arguments.
pub struct Ctx<'a> {
    pub s: &'a mut Server,
    pub src: Source,
    at: Stack,
    args: &'a [Given],
    then: Then,
}
impl<'a> Ctx<'a> {
    fn value(&self, name: &str) -> Option<&'a Value> {
        self.args.iter().rev().find(|a| a.0 == name)?.2.as_ref()
    }
    fn has(&self, name: &str) -> bool {
        self.args.iter().any(|a| a.0 == name)
    }
    /// The chosen word or typed text of an argument.
    fn word(&self, name: &str) -> Option<&'a str> {
        self.args.iter().rev().find(|a| a.0 == name).map(|a| a.1.as_str())
    }
    /// Text arguments; those that are always there may as well be empty.
    fn str(&self, name: &str) -> &'a str {
        if let Some(Value::Str(s)) = self.value(name) { s } else { "" }
    }
    fn int(&self, name: &str) -> Option<i32> {
        if let Some(Value::Int(i)) = self.value(name) { Some(*i) } else { None }
    }
    fn float(&self, name: &str) -> Option<f64> {
        if let Some(Value::Float(f)) = self.value(name) { Some(*f) } else { None }
    }
    fn bool(&self, name: &str) -> Option<bool> {
        if let Some(Value::Bool(b)) = self.value(name) { Some(*b) } else { None }
    }
    fn item(&self, name: &str) -> Option<&'a ItemStack> {
        if let Some(Value::Item(i)) = self.value(name) { Some(i) } else { None }
    }
    fn item_filter(&self, name: &str) -> Option<&'a ItemFilter> {
        if let Some(Value::ItemFilter(f)) = self.value(name) { Some(f) } else { None }
    }
    fn block(&self, name: &str) -> (gourd_data::State, Option<&'a Nbt>) {
        if let Some(Value::Block(b, n)) = self.value(name) { (*b, n.as_ref()) } else { (gourd_data::state::AIR, None) }
    }
    fn filter(&self, name: &str) -> Option<&'a BlockFilter> {
        if let Some(Value::BlockFilter(b)) = self.value(name) { Some(b) } else { None }
    }
    fn text(&self, name: &str) -> Option<&'a Text> {
        if let Some(Value::Text(t)) = self.value(name) { Some(t) } else { None }
    }
    /// A text argument with everything it refers to filled in: names, scores, data.
    fn shown_text(&mut self, name: &str) -> Text {
        self.text(name).map_or_else(|| Text::plain(""), |t| data::resolve(self, &t.0))
    }
    fn nbt(&self, name: &str) -> Option<&'a Nbt> {
        if let Some(Value::Nbt(n)) = self.value(name) { Some(n) } else { None }
    }
    fn path(&self, name: &str) -> Option<&'a nbt::Path> {
        if let Some(Value::Path(p)) = self.value(name) { Some(p) } else { None }
    }
    fn json(&self, name: &str) -> Option<&'a Json> {
        if let Some(Value::Json(j)) = self.value(name) { Some(j) } else { None }
    }
    fn range(&self, name: &str) -> Range {
        if let Some(Value::Range(r)) = self.value(name) { *r } else { Range::default() }
    }
    fn mode(&self, name: &str) -> GameMode {
        if let Some(Value::GameMode(m)) = self.value(name) { *m } else { GameMode::Survival }
    }
    fn dim(&self, name: &str) -> Option<Dim> {
        if let Some(Value::Dim(d)) = self.value(name) { Some(*d) } else { None }
    }
    /// Ids of a registry entry or tag.
    fn ids(&self, name: &str) -> Option<&'a [u16]> {
        if let Some(Value::Entries(e)) = self.value(name) { Some(e) } else { None }
    }
    fn id(&self, name: &str) -> Option<u16> {
        self.ids(name)?.first().copied()
    }

    fn origin(&self) -> Origin {
        self.at.at
    }
    /// Where the command runs; `^ ^ ^` starts at the eyes after `anchored eyes`.
    fn anchor(&self) -> Origin {
        let mut o = self.at.at;
        if self.at.eyes
            && let Some(b) = o.entity.and_then(|e| self.s.body(e))
        {
            o.pos[1] += b.eye()[1] - b.pos[1];
        }
        o
    }
    fn vec3(&self, name: &str) -> Option<Vec3> {
        let Some(Value::Pos(p)) = self.value(name) else { return None };
        let local = matches!(p[0], Coord::Local(_));
        Some(Coord::resolve(p, &if local { self.anchor() } else { self.origin() }))
    }
    fn vec2(&self, name: &str) -> Option<(f64, f64)> {
        let Some(Value::Pos2([x, z])) = self.value(name) else { return None };
        let o = self.origin();
        Some((x.on(o.pos[0]), z.on(o.pos[2])))
    }
    fn block_pos(&self, name: &str) -> Option<BlockPos> {
        self.vec3(name).map(crate::entity::block_pos)
    }
    /// A position in a loaded chunk within the world's height.
    fn loaded_pos(&self, name: &str) -> Result<BlockPos, Text> {
        self.loaded_in(self.origin().dim, name)
    }
    fn loaded_in(&self, dim: Dim, name: &str) -> Result<BlockPos, Text> {
        let p = self.block_pos(name).unwrap_or_default();
        let w = self.s.world(dim);
        match (w.loaded(p), w.in_height(p.1)) {
            (false, _) => Err(tr!("argument.pos.unloaded")),
            (_, false) => Err(tr!("argument.pos.outofworld")),
            _ => Ok(p),
        }
    }
    /// Yaw and pitch.
    fn rotation(&self, name: &str) -> Option<(f32, f32)> {
        let Some(Value::Pos2([yaw, pitch])) = self.value(name) else { return None };
        let o = self.origin();
        Some((yaw.on(o.yaw as f64) as f32, pitch.on(o.pitch as f64) as f32))
    }

    /// The player running the command.
    fn player(&self) -> Result<EntityId, Text> {
        self.origin().entity.filter(|id| self.s.players.contains_key(id)).ok_or_else(|| tr!("permissions.requires.player"))
    }
    fn entity(&self) -> Result<EntityId, Text> {
        self.origin().entity.ok_or_else(|| tr!("permissions.requires.entity"))
    }
    fn selector(&self, name: &str) -> Option<&'a Selector> {
        if let Some(Value::Select(sel)) = self.value(name) { Some(sel) } else { None }
    }
    /// Entities of a selector argument, maybe none.
    fn found(&self, name: &str) -> Vec<EntityId> {
        self.selector(name).map_or(vec![], |sel| sel.find(self.s, &self.origin()))
    }
    /// The same, or the player running the command if it was left out. Never empty.
    fn targets(&self, name: &str) -> Result<Vec<EntityId>, Text> {
        let Some(sel) = self.selector(name) else { return self.player().map(|p| vec![p]) };
        match sel.find(self.s, &self.origin()) {
            v if v.is_empty() => Err(tr!(if sel.players_only() { "argument.entity.notfound.player" } else { "argument.entity.notfound.entity" })),
            v => Ok(v),
        }
    }
    fn target(&self, name: &str) -> Result<EntityId, Text> {
        self.targets(name).map(|t| t[0])
    }
    /// Score holders of an argument.
    fn holders(&self, name: &str) -> Result<Vec<String>, Text> {
        match self.value(name) {
            Some(Value::Holders(Holders::Name(n))) => Ok(vec![n.clone()]),
            Some(Value::Holders(Holders::Everyone)) => Ok(self.s.scoreboard.owners().into_iter().map(str::to_owned).collect()),
            Some(Value::Holders(Holders::Select(sel))) => match sel.find(self.s, &self.origin()) {
                v if v.is_empty() => Err(tr!("argument.entity.notfound.entity")),
                v => Ok(v.into_iter().map(|id| self.s.score_name(id)).collect()),
            },
            _ => Ok(vec![]),
        }
    }
    /// The rest of a line as a message: selectors become names for those who may use them.
    fn message(&self, name: &str) -> Text {
        let line = self.str(name);
        let (mut out, mut from) = (Text::plain(""), 0);
        for (at, _) in line.match_indices('@').filter(|_| self.at.level >= 2) {
            if at < from {
                continue;
            }
            let mut c = args::Cursor { line, at };
            if let Ok(sel) = Selector::parse(&mut c, 2, false, false) {
                out = out.append(line[from..at].into()).append(self.list(&sel.find(self.s, &self.origin())));
                from = c.at;
            }
        }
        if from == 0 { line.into() } else { out.append(line[from..].into()) }
    }

    /// `single` and the name of the only one, or `multiple` and how many there are: the endings of many keys.
    fn who(&self, ids: &[EntityId]) -> (&'static str, Text) {
        match ids {
            [one] => ("single", self.name(*one)),
            _ => ("multiple", ids.len().into()),
        }
    }
    fn name(&self, id: EntityId) -> Text {
        crate::survival::display_name(self.s, id)
    }
    /// All names with commas between.
    fn list(&self, ids: &[EntityId]) -> Text {
        join(ids.iter().map(|id| self.name(*id)))
    }
    fn source_name(&self) -> Text {
        self.at.name(self.s)
    }
    /// Answers only the one who ran the command.
    fn tell(&self, t: impl Into<Text>, result: impl Number) -> Outcome {
        succeed(self.s, &self.at, t.into(), false);
        Ok(result.number())
    }
    /// Reports a change to whoever ran the command, and to the other operators.
    fn done(&self, t: impl Into<Text>, result: impl Number) -> Outcome {
        succeed(self.s, &self.at, t.into(), true);
        Ok(result.number())
    }
}

/// Texts with commas between.
fn join(texts: impl IntoIterator<Item = Text>) -> Text {
    texts.into_iter().enumerate().fold(Text::plain(""), |out, (i, t)| if i > 0 { out.append(", ".into()).append(t) } else { out.append(t) })
}
/// In square brackets, as names of things are shown.
fn brackets(t: impl Into<Text>) -> Text {
    tr!("chat.square_brackets", t.into())
}
/// `[Stone]`
fn item_name(i: &ItemStack) -> Text {
    use crate::components::ItemExt;
    use gourd_data::component;
    brackets(match i.data(component::CUSTOM_NAME) {
        Some(n) => {
            let mut t = Text::from_nbt(&n);
            t.0["italic"] = true.into();
            t
        }
        None => i.data(component::ITEM_NAME).map_or_else(|| i.name().into(), |n| Text::from_nbt(&n)),
    })
}

/// Counts of all kinds as results.
trait Number {
    fn number(self) -> i32;
}
macro_rules! number {
    ($($t:ty)*) => { $( impl Number for $t { fn number(self) -> i32 { self.try_into().unwrap_or(i32::MAX) } } )* };
}
number!(i32 usize u64 i64);

/// Names for completion that clients can't know.
fn server_list(s: &Server, list: &str) -> Vec<String> {
    let a = &s.access;
    let online = || s.players.values().map(|p| &p.profile);
    match list {
        "not_op" => online().filter(|p| a.op(p.uuid).is_none()).map(|p| p.name.clone()).collect(),
        "ops" => a.ops.iter().map(|o| o.user.name.clone()).collect(),
        "banned" => a.bans.iter().map(|b| b.who.name.clone()).collect(),
        "banned_ips" => a.ip_bans.iter().map(|b| b.who.ip.clone()).collect(),
        "not_listed" => online().filter(|p| !a.whitelisted(p.uuid)).map(|p| p.name.clone()).collect(),
        "whitelist" => a.whitelist.iter().map(|u| u.name.clone()).collect(),
        "commands" => s.commands.list(4).map(|c| c.0.to_owned()).collect(),
        "advancements" => crate::progress::TREE.all.iter().map(|a| format!("minecraft:{}", a.id)).collect(),
        "sounds" => gourd_data::registry("sound_event").iter().map(|n| format!("minecraft:{n}")).collect(),
        "mobs" | "summonable" => world::summonable().map(|e| format!("minecraft:{}", e.name)).collect(),
        "bossbars" => s.bossbars.custom().keys().map(|k| k.to_string()).collect(),
        "holders" => s.scoreboard.owners().into_iter().filter(|n| !n.starts_with('#')).map(str::to_owned).collect(),
        "triggers" => s.scoreboard.objectives().iter().filter(|o| o.1.criteria == "trigger").map(|o| o.0.clone()).collect(),
        "tags" => {
            let tags = |b: &crate::entity::Body| b.tags().map(str::to_owned).collect::<Vec<_>>();
            let all = s.players.values().map(|p| &p.body).chain(s.worlds.iter().flat_map(|w| w.entities.values()).map(|e| &e.body));
            all.flat_map(tags).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
        }
        "structures" | "template_pools" | "features" => {
            let names = &gourd_data::NAMES[list.trim_end_matches('s')];
            names.as_array().into_iter().flatten().filter_map(Json::as_str).map(functions::full).collect()
        }
        "modifiers" => {
            let all = s.players.values().map(|p| &p.body).chain(s.worlds.iter().flat_map(|w| w.entities.values()).map(|e| &e.body));
            all.flat_map(|b| &b.living.modifiers).map(|m| functions::full(&m.id)).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
        }
        "recipes" => gourd_data::RECIPES.as_object().into_iter().flat_map(|r| r.keys()).map(|r| functions::full(r)).collect(),
        "packs_on" => functions::pack_names(s, true),
        "packs_off" => functions::pack_names(s, false),
        "storages" => s.storages.names(),
        "sequences" => s.sequences.names().cloned().collect(),
        "stopwatches" => s.stopwatches.keys().cloned().collect(),
        "time_markers" => world::TIMES.iter().map(|t| functions::full(t.0)).collect(),
        "tick_rates" => vec!["20".into()],
        "tick_steps" => vec!["1t".into(), "1s".into()],
        "tick_sprints" => ["60s", "1d", "3d"].map(Into::into).to_vec(),
        _ => s.functions.names(list),
    }
}

impl Stack {
    /// The place a command starts from.
    pub fn of(s: &Server, src: Source) -> Stack {
        let (x, y, z) = s.spawn;
        let spawn = Origin { entity: None, dim: Dim::Overworld, pos: [x as f64 + 0.5, y as f64, z as f64 + 0.5], yaw: 0.0, pitch: 0.0 };
        let at = match src {
            Source::Console => spawn,
            Source::Player(id) | Source::Minecart(id) => s.body(id).map_or(spawn, Origin::of),
            Source::Block(dim, pos) => {
                let yaw = match gourd_data::prop(s.block(dim, pos), "facing") {
                    Some("west") => 90.0,
                    Some("north") => 180.0,
                    Some("east") => -90.0,
                    _ => 0.0,
                };
                Origin { entity: None, dim, pos: [pos.0 as f64 + 0.5, pos.1 as f64 + 0.5, pos.2 as f64 + 0.5], yaw, pitch: 0.0 }
            }
        };
        Stack::new(src, at, s.command_level(src))
    }
    /// Who `/say` and the notes to operators name.
    fn name(&self, s: &Server) -> Text {
        match (self.at.entity, self.src) {
            (_, Source::Block(..)) | (None, Source::Minecart(_)) => crate::command_block::name(s, self.src),
            (Some(id), _) => crate::survival::display_name(s, id),
            (None, _) => "Server".into(),
        }
    }
}

/// Shows a success to whoever ran the command, and with `admins` to the other operators too.
fn succeed(s: &Server, at: &Stack, t: Text, admins: bool) {
    let r = &s.rules;
    if at.silent {
        return;
    }
    if r.send_command_feedback || at.src == Source::Console {
        s.reply(at.src, t.clone());
    }
    let quiet = matches!(at.src, Source::Block(..) | Source::Minecart(_)) && !r.command_block_output;
    if !admins || quiet || at.src == Source::Console && !r.send_command_feedback {
        return;
    }
    let mut note = tr!("chat.type.admin", at.name(s), t).color("gray");
    note.0["italic"] = true.into();
    if r.send_command_feedback {
        for p in s.players.values().filter(|p| p.op_level >= 2 && Source::Player(p.body.id) != at.src) {
            p.message(note.clone());
        }
    }
    if r.log_admin_commands && at.src != Source::Console {
        tracing::info!("{}", note.to_plain());
    }
}
fn fail(s: &Server, at: &Stack, t: Text) {
    if !at.silent {
        s.reply(at.src, if t.0.get("color").is_none() { t.color("red") } else { t });
    }
}

impl Server {
    pub fn reply(&self, to: Source, t: impl Into<Text>) {
        let t = t.into();
        match to {
            Source::Console => match &mut *self.captured.borrow_mut() {
                Some(out) => *out += &(t.to_plain() + "\n"),
                None => tracing::info!("{}", t.to_plain()),
            },
            Source::Player(id) => {
                if let Some(p) = self.players.get(&id) {
                    p.message(t);
                }
            }
            Source::Block(..) | Source::Minecart(_) => self.block_output.borrow_mut().push((to, t)),
        }
    }
    /// Runs a command as the console and returns what it printed.
    pub fn run_captured(&mut self, line: &str) -> String {
        *self.captured.borrow_mut() = Some(String::new());
        run(self, Source::Console, line);
        self.captured.take().unwrap_or_default()
    }
    fn command_level(&self, src: Source) -> i32 {
        match src {
            Source::Console => 4,
            Source::Player(id) => self.players.get(&id).map_or(0, |p| p.op_level),
            Source::Block(..) | Source::Minecart(_) => 2,
        }
    }
}

pub fn register(s: &mut Server) {
    let c = &mut s.commands;
    for r in [
        admin::register,
        advancement::register,
        data::register,
        execute::register,
        functions::register,
        items::register,
        misc::register,
        places::register,
        player::register,
        scores::register,
        world::register,
    ] {
        r(c);
    }
}

/// Runs a line without slash.
pub fn run(s: &mut Server, src: Source, line: &str) {
    if line.trim().is_empty() {
        return;
    }
    let at = Stack::of(s, src);
    match s.commands.parse(line, at.level) {
        Ok(command) => {
            s.commands.line = line.to_owned();
            engine::execute(s, Arc::new(command), at);
            s.commands.line.clear();
        }
        Err(e) => explain(s, &at, line, e),
    }
}
/// What command blocks run, parsed: line -> version of the commands it was parsed with, and command or error.
#[derive(Default)]
pub struct ParsedLines(HashMap<String, (u64, ParsedLine)>);
type ParsedLine = Result<Arc<tree::Parsed>, args::ParseError>;

/// Runs the line of a command block and returns how many times it worked.
pub(crate) fn run_block(s: &mut Server, src: Source, line: &str) -> i32 {
    let mut at = Stack::of(s, src);
    let version = s.commands.version;
    let known = s.parsed.0.get(line).filter(|p| p.0 == version).map(|p| p.1.clone());
    let parsed = known.unwrap_or_else(|| {
        let parsed = s.commands.parse(line, at.level).map(Arc::new);
        if s.parsed.0.len() >= 4096 {
            s.parsed.0.clear();
        }
        s.parsed.0.insert(line.to_owned(), (version, parsed.clone()));
        parsed
    });
    let successes = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = successes.clone();
    at = at.on_result(move |_, ok, _| counter.set(counter.get() + ok as i32));
    match parsed {
        Ok(command) => engine::execute(s, command, at),
        Err(e) => explain(s, &at, line, e),
    }
    successes.get()
}
/// Shows what is wrong with a line and where.
fn explain(s: &Server, at: &Stack, line: &str, e: args::ParseError) {
    let end = e.at.min(line.len());
    fail(s, at, e.message);
    // the end of what was understood, then the rest marked
    let from = line[..end].char_indices().rev().nth(9).map_or(0, |(i, _)| i);
    let dots = if from > 0 { "..." } else { "" };
    let mut here = Text::plain("").append(Text::plain(format!("{dots}{}", &line[from..end])).color("gray"));
    if end < line.len() {
        let mut rest = Text::plain(&line[end..]).color("red");
        rest.0["underlined"] = true.into();
        here = here.append(rest);
    }
    let mut mark = tr!("command.context.here").color("red");
    mark.0["italic"] = true.into();
    fail(s, at, here.append(mark).color("red"));
}
