//! Commands from chat, console and plugins.
//!
//! A command is described by specs such as `give <targets:players> <item:item> [count:int(1..)]`:
//! `<name:type>` is an argument (types: [`Arg::from_spec`]), `[name:type]` one that may be missing together with
//! everything after it, `a|b` a choice of words and `<name:a|b>` a choice that is stored like an argument.
//! `<name:type@list>` completes from a list only the server knows, see [`server_list`].
mod admin;
mod advancement;
pub mod args;
mod player;
pub mod select;
mod world;

use crate::entity::{EntityId, Vec3};
use crate::player::GameMode;
use crate::server::Server;
use args::{Arg, BlockFilter, Cursor, ParseError, Value};
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{ItemStack, Packet, Text};
use gourd_world::{BlockPos, Dim};
use select::{Coord, Origin};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Console,
    Player(EntityId),
}

pub type Outcome = Result<(), Text>;
type Handler = Arc<dyn Fn(&mut Ctx) -> Outcome + Send + Sync>;
/// Runs a plugin command with the arguments as typed.
pub type DynamicHandler = Arc<dyn Fn(&mut Server, Source, Vec<String>) + Send + Sync>;

/// Argument types for commands registered at runtime.
#[derive(Clone, Debug, PartialEq)]
pub enum ArgKind {
    Word,
    /// The rest of the line.
    Text,
    Int,
    Number,
    Bool,
    /// An online player; the handler gets the name, also when a selector such as `@p` was used.
    Player,
    Block,
    Item,
    Choice(Vec<String>),
    /// May be missing, and is then absent from the handler's arguments. Only allowed at the end.
    Optional(Box<ArgKind>),
}

#[derive(Clone, PartialEq)]
enum Kind {
    /// A fixed word; stored under a name if it is one of several choices.
    Literal(Option<String>),
    Arg(Arg),
}
#[derive(Clone)]
struct Node {
    name: String,
    kind: Kind,
    /// List for completion that the client has to ask for.
    list: Option<&'static str>,
    run: Option<Handler>,
    children: Vec<Node>,
}
impl Node {
    fn literal(name: impl Into<String>, store: Option<String>) -> Self {
        Self { name: name.into(), kind: Kind::Literal(store), list: None, run: None, children: vec![] }
    }
    fn arg(name: impl Into<String>, arg: Arg) -> Self {
        Self { name: name.into(), kind: Kind::Arg(arg), list: None, run: None, children: vec![] }
    }
    fn is_word(&self) -> bool {
        matches!(self.kind, Kind::Literal(_))
    }
    /// Adds a path of steps below this node; each step is a list of alternatives. `optional` steps may be left out.
    fn add(&mut self, steps: &[(Vec<Node>, bool)], run: &Handler) {
        let Some(((alternatives, optional), rest)) = steps.split_first() else {
            self.run = Some(run.clone());
            return;
        };
        if *optional {
            self.run = Some(run.clone());
        }
        for a in alternatives {
            let i = self.children.iter().position(|c| c.name == a.name && (c.kind == a.kind || c.is_word() && a.is_word())).unwrap_or_else(|| {
                self.children.push(a.clone());
                self.children.len() - 1
            });
            if let Kind::Literal(Some(_)) = a.kind {
                self.children[i].kind = a.kind.clone();
            }
            self.children[i].add(rest, run);
        }
    }
}

pub struct Command {
    /// Operator level needed, 0 for everyone.
    pub level: i32,
    pub description: String,
    root: Node,
    /// Shares everything with this command.
    alias_of: Option<String>,
}
impl Command {
    /// Every form of the command, e.g. ` <targets> <item> [<count>]`.
    fn usages(&self) -> Vec<String> {
        fn walk(nodes: &[Node], before: &str, optional: bool, out: &mut Vec<String>) {
            let mut words: Vec<&str> = vec![];
            for (i, n) in nodes.iter().enumerate() {
                let last = nodes[i + 1..].iter().all(|m| !same(n, m));
                if matches!(n.kind, Kind::Literal(_)) {
                    words.push(&n.name);
                    if !last {
                        continue;
                    }
                }
                let all = words.join("|");
                let shown = match n.kind {
                    Kind::Arg(_) => format!("<{}>", n.name),
                    _ if words.len() > 8 => "<...>".into(),
                    _ if words.len() > 1 => format!("({all})"),
                    _ => all,
                };
                words.clear();
                let text = if optional { format!("{before} [{shown}]") } else { format!("{before} {shown}") };
                if n.children.is_empty() {
                    out.push(text);
                } else {
                    walk(&n.children, &text, n.run.is_some(), out);
                }
            }
        }
        /// Words that continue the same way share a line.
        fn same(a: &Node, b: &Node) -> bool {
            let names = |n: &Node| n.children.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
            matches!((&a.kind, &b.kind), (Kind::Literal(x), Kind::Literal(y)) if x == y) && names(a) == names(b)
        }
        let mut out = vec![];
        if self.root.children.is_empty() {
            out.push(String::new());
        }
        walk(&self.root.children, "", self.root.run.is_some(), &mut out);
        out
    }
}
#[derive(Default)]
pub struct Commands(BTreeMap<String, Command>, /** What plugins replaced. */ BTreeMap<String, Command>);

/// One argument the way it was parsed: name, typed text, value (`None` for a chosen word).
type Given = (String, String, Option<Value>);

impl Commands {
    /// Starts a command; describe its forms with [`Builder::on`].
    fn add(&mut self, name: &str, level: i32, description: &str) -> Builder<'_> {
        let c = Command { level, description: description.into(), root: Node::literal(name, None), alias_of: None };
        self.0.insert(name.into(), c);
        Builder { commands: self, name: name.into() }
    }
    /// Adds or replaces a command at runtime. Call [`Server::resend_commands`] afterwards if players are online.
    /// Registrations with a required argument after an optional one are refused.
    pub fn register_dynamic(&mut self, name: String, description: String, level: i32, args: Vec<(String, ArgKind)>, handler: DynamicHandler) {
        let name = name.trim_start_matches('/').to_lowercase();
        if name.is_empty() || name.contains(char::is_whitespace) {
            tracing::error!("invalid command name '{name}'");
            return;
        }
        let mut steps: Vec<(Vec<Node>, bool)> = vec![];
        for (arg, kind) in args {
            let (kind, optional) = match kind {
                ArgKind::Optional(k) => (*k, true),
                k => (k, false),
            };
            if !optional && steps.last().is_some_and(|s| s.1) {
                tracing::error!("command /{name} not registered: required argument '{arg}' follows an optional one");
                return;
            }
            let of = |a| vec![Node::arg(arg.as_str(), a)];
            let alternatives = match kind {
                ArgKind::Word => of(Arg::Word),
                ArgKind::Text => of(Arg::Text),
                ArgKind::Int => of(Arg::Int(None, None)),
                ArgKind::Number => of(Arg::Float(None, None)),
                ArgKind::Bool => of(Arg::Bool),
                ArgKind::Player => of(Arg::Entity { single: true, players: true }),
                ArgKind::Block => of(Arg::Block),
                ArgKind::Item => of(Arg::Item),
                ArgKind::Choice(words) => words.into_iter().map(|w| Node::literal(w, Some(arg.clone()))).collect(),
                ArgKind::Optional(_) => {
                    tracing::error!("command /{name} not registered: argument '{arg}' is optional twice");
                    return;
                }
            };
            steps.push((alternatives, optional));
        }
        let run: Handler = Arc::new(move |c| {
            let mut out = vec![];
            for i in 0..c.args.len() {
                let (_, text, value) = &c.args[i];
                out.push(match value {
                    Some(Value::Select(sel)) => match sel.find(c.s, &c.origin())[..] {
                        [id, ..] => c.s.name_of(id),
                        [] => return Err("No player was found".into()),
                    },
                    _ => text.clone(),
                });
            }
            handler(c.s, c.src, out);
            Ok(())
        });
        let mut root = Node::literal(name.as_str(), None);
        root.add(&steps, &run);
        self.insert_dynamic(name, Command { level, description, root, alias_of: None });
    }
    /// Another name for a command from [`Self::register_dynamic`].
    pub fn alias_dynamic(&mut self, name: &str, alias: String) {
        let Some(level) = self.0.get(name).map(|c| c.level) else { return };
        let c = Command { level, description: String::new(), root: Node::literal(alias.as_str(), None), alias_of: Some(name.into()) };
        self.insert_dynamic(alias, c);
    }
    fn insert_dynamic(&mut self, name: String, c: Command) {
        if let Some(old) = self.0.insert(name.clone(), c) {
            self.1.entry(name).or_insert(old);
        }
    }
    /// Removes a command and its aliases, and puts back what they had replaced. Returns their names.
    pub fn unregister(&mut self, name: &str) -> Vec<String> {
        let gone: Vec<String> = self.0.iter().filter(|(n, c)| *n == name || c.alias_of.as_deref() == Some(name)).map(|(n, _)| n.clone()).collect();
        for n in &gone {
            self.0.remove(n);
            if let Some(old) = self.1.remove(n) {
                self.0.insert(n.clone(), old);
            }
        }
        gone
    }
    /// Follows aliases.
    fn find(&self, name: &str, level: i32) -> Option<&Command> {
        let c = self.0.get(name).filter(|c| c.level <= level)?;
        c.alias_of.as_ref().map_or(Some(c), |a| self.0.get(a))
    }
    /// Name, command, for everything a level may use.
    pub fn list(&self, level: i32) -> impl Iterator<Item = (&str, &Command)> {
        self.0.iter().filter(move |(_, c)| c.level <= level && c.alias_of.is_none()).map(|(n, c)| (n.as_str(), c))
    }
}

struct Builder<'a> {
    commands: &'a mut Commands,
    name: String,
}
impl Builder<'_> {
    /// Adds a form of the command; see the module docs for the syntax.
    fn on(self, spec: &str, run: impl Fn(&mut Ctx) -> Outcome + Send + Sync + 'static) -> Self {
        let step = |word: &str| {
            let (inner, optional) = match (word.strip_prefix('<'), word.strip_prefix('[')) {
                (Some(w), _) => (w.strip_suffix('>').expect("missing >"), false),
                (_, Some(w)) => (w.strip_suffix(']').expect("missing ]"), true),
                _ => return (word.split('|').map(|w| Node::literal(w, None)).collect(), false),
            };
            let Some((name, ty)) = inner.split_once(':') else { return (vec![Node::literal(inner, Some(inner.into()))], optional) };
            if ty.contains('|') {
                return (ty.split('|').map(|w| Node::literal(w, Some(name.into()))).collect(), optional);
            }
            let (ty, list) = ty.split_once('@').map_or((ty, None), |(t, l)| (t, Some(&*l.to_owned().leak())));
            (vec![Node { list, ..Node::arg(name, Arg::from_spec(ty)) }], optional)
        };
        let steps: Vec<_> = spec.split_whitespace().map(step).collect();
        self.commands.0.get_mut(&self.name).expect("just added").root.add(&steps, &(Arc::new(run) as Handler));
        self
    }
    fn alias(self, name: &str) -> Self {
        let level = self.commands.0[&self.name].level;
        let c = Command { level, description: String::new(), root: Node::literal(name, None), alias_of: Some(self.name.clone()) };
        self.commands.0.insert(name.into(), c);
        self
    }
}

/// A running command: the server, who ran it, and its arguments.
pub struct Ctx<'a> {
    pub s: &'a mut Server,
    pub src: Source,
    /// The command as typed, without slash.
    line: String,
    args: Vec<Given>,
}
impl Ctx<'_> {
    fn value(&self, name: &str) -> Option<&Value> {
        self.args.iter().rev().find(|a| a.0 == name)?.2.as_ref()
    }
    /// The chosen word or typed text of an argument.
    fn word(&self, name: &str) -> Option<&str> {
        self.args.iter().rev().find(|a| a.0 == name).map(|a| a.1.as_str())
    }
    fn str(&self, name: &str) -> Option<String> {
        if let Some(Value::Str(s)) = self.value(name) { Some(s.clone()) } else { None }
    }
    fn int(&self, name: &str) -> Option<i32> {
        if let Some(Value::Int(i)) = self.value(name) { Some(*i) } else { None }
    }
    fn float(&self, name: &str) -> Option<f64> {
        if let Some(Value::Float(f)) = self.value(name) { Some(*f) } else { None }
    }
    fn item(&self, name: &str) -> Option<ItemStack> {
        if let Some(Value::Item(i)) = self.value(name) { Some(i.clone()) } else { None }
    }
    fn block(&self, name: &str) -> Option<gourd_data::State> {
        if let Some(Value::Block(b)) = self.value(name) { Some(*b) } else { None }
    }
    fn filter(&self, name: &str) -> Option<BlockFilter> {
        if let Some(Value::BlockFilter(b)) = self.value(name) { Some(b.clone()) } else { None }
    }
    fn text(&self, name: &str) -> Option<Text> {
        if let Some(Value::Text(t)) = self.value(name) { Some(t.clone()) } else { None }
    }
    fn mode(&self, name: &str) -> Option<GameMode> {
        if let Some(Value::GameMode(m)) = self.value(name) { Some(*m) } else { None }
    }
    /// Ids of a registry entry or tag.
    fn ids(&self, name: &str) -> Option<Vec<u16>> {
        if let Some(Value::Entries(e) | Value::ItemFilter(e)) = self.value(name) { Some(e.clone()) } else { None }
    }
    fn id(&self, name: &str) -> Option<u16> {
        self.ids(name)?.first().copied()
    }

    fn origin(&self) -> Origin {
        if let Source::Player(id) = self.src
            && let Some(b) = self.s.body(id)
        {
            return Origin { entity: Some(id), dim: b.dim, pos: b.pos, yaw: b.yaw, pitch: b.pitch };
        }
        let (x, y, z) = self.s.spawn;
        Origin { entity: None, dim: Dim::Overworld, pos: [x as f64 + 0.5, y as f64, z as f64 + 0.5], yaw: 0.0, pitch: 0.0 }
    }
    fn vec3(&self, name: &str) -> Option<Vec3> {
        if let Some(Value::Pos(p)) = self.value(name) { Some(Coord::resolve(p, &self.origin())) } else { None }
    }
    /// A position in a loaded chunk within the world's height.
    fn loaded_pos(&self, name: &str) -> Result<BlockPos, Text> {
        let p = self.block_pos(name).ok_or("Expected a position")?;
        let w = self.s.world(self.origin().dim);
        if !w.in_height(p.1) {
            return Err("That position is out of this world!".into());
        }
        if w.loaded(p) { Ok(p) } else { Err("That position is not loaded".into()) }
    }
    fn block_pos(&self, name: &str) -> Option<BlockPos> {
        self.vec3(name).map(crate::entity::block_pos)
    }
    fn rotation(&self, name: &str) -> Option<(f32, f32)> {
        let Some(Value::Rotation([yaw, pitch])) = self.value(name) else { return None };
        let o = self.origin();
        Some((yaw.on(o.yaw as f64) as f32, pitch.on(o.pitch as f64).clamp(-90.0, 90.0) as f32))
    }
    /// The player running the command.
    fn player(&self) -> Result<EntityId, Text> {
        match self.src {
            Source::Player(id) if self.s.players.contains_key(&id) => Ok(id),
            _ => Err("Only a player can do that; name a target".into()),
        }
    }
    /// Entities of a selector argument, or the player running the command if it was left out. Never empty.
    fn targets(&self, name: &str) -> Result<Vec<EntityId>, Text> {
        match self.value(name) {
            Some(Value::Select(sel)) => match sel.find(self.s, &self.origin()) {
                v if v.is_empty() => Err("No matching player or entity was found".into()),
                v => Ok(v),
            },
            _ => self.player().map(|p| vec![p]),
        }
    }
    fn target(&self, name: &str) -> Result<EntityId, Text> {
        self.targets(name).map(|t| t[0])
    }
    /// `Alice`, or `3 players`.
    fn names(&self, ids: &[EntityId]) -> String {
        match ids {
            [one] => self.s.name_of(*one),
            _ if ids.iter().all(|i| self.s.players.contains_key(i)) => format!("{} players", ids.len()),
            _ => format!("{} entities", ids.len()),
        }
    }
    fn source_name(&self) -> String {
        match self.src {
            Source::Console => "Server".into(),
            Source::Player(id) => self.s.name_of(id),
        }
    }
    /// Answers only the one who ran the command.
    fn tell(&self, t: impl Into<Text>) -> Outcome {
        self.s.reply(self.src, t);
        Ok(())
    }
    /// Reports a change to whoever ran the command, and to the other operators.
    fn done(&self, t: impl Into<Text>) -> Outcome {
        let t = t.into();
        if self.s.rules.send_command_feedback || self.src == Source::Console {
            self.s.reply(self.src, t.clone());
        }
        if self.s.rules.log_admin_commands {
            let mut note = Text::plain(format!("[{}: ", self.source_name())).color("gray").append(t).append("]".into());
            note.0["italic"] = true.into();
            for p in self.s.players.values().filter(|p| p.op_level >= 2 && Source::Player(p.body.id) != self.src) {
                p.message(note.clone());
            }
            if self.src != Source::Console {
                tracing::info!("{}", note.to_plain());
            }
        }
        Ok(())
    }
}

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
        "mobs" => world::summonable().map(|e| format!("minecraft:{}", e.name)).collect(),
        _ => vec![],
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
        }
    }
    /// Runs a command as the console and returns what it printed.
    pub fn run_captured(&mut self, line: &str) -> String {
        *self.captured.borrow_mut() = Some(String::new());
        run(self, Source::Console, line);
        self.captured.take().unwrap_or_default()
    }
    /// Tells every client which commands exist now.
    pub fn resend_commands(&mut self) {
        let ids: Vec<EntityId> = self.players.keys().copied().collect();
        ids.into_iter().for_each(|id| send_tree(self, id));
    }
    fn command_level(&self, src: Source) -> i32 {
        match src {
            Source::Console => 4,
            Source::Player(id) => self.players.get(&id).map_or(0, |p| p.op_level),
        }
    }
}

pub fn register(s: &mut Server) {
    let c = &mut s.commands;
    admin::register(c);
    advancement::register(c);
    player::register(c);
    world::register(c);
}

/// Finds the form that fits the rest of the line. On failure, the error of the form that got furthest.
fn parse(node: &Node, c: Cursor, level: i32, given: &mut Vec<Given>) -> Result<Handler, ParseError> {
    if c.rest().is_empty() {
        return node.run.clone().map_or_else(|| c.fail("Incomplete command"), Ok);
    }
    let mut next = c;
    if !next.eat(' ') {
        return c.fail("Expected a space");
    }
    if next.rest().is_empty() && node.run.is_some() {
        return Ok(node.run.clone().unwrap());
    }
    let mut worst = ParseError { message: if next.rest().is_empty() { "Incomplete command" } else { "Incorrect argument" }.into(), at: next.at };
    let kept = given.len();
    let words = node.children.iter().filter(|n| matches!(n.kind, Kind::Literal(_)));
    let args = node.children.iter().filter(|n| matches!(n.kind, Kind::Arg(_)));
    for child in words.chain(args) {
        let mut after = next;
        match &child.kind {
            Kind::Literal(store) => {
                if after.word() != child.name {
                    continue;
                }
                given.extend(store.as_ref().map(|s| (s.clone(), child.name.clone(), None)));
            }
            Kind::Arg(a) => match a.parse(&mut after, level) {
                Ok(v) => given.push((child.name.clone(), c.line[next.at..after.at].to_owned(), Some(v))),
                Err(e) => {
                    if e.at >= worst.at {
                        worst = e;
                    }
                    continue;
                }
            },
        }
        match parse(child, after, level, given) {
            Ok(run) => return Ok(run),
            Err(e) if e.at > worst.at => worst = e,
            Err(_) => {}
        }
        given.truncate(kept);
    }
    Err(worst)
}

pub fn run(s: &mut Server, src: Source, line: &str) {
    let mut c = Cursor { line, at: 0 };
    let name = c.word();
    if name.is_empty() {
        return;
    }
    let level = s.command_level(src);
    let Some(command) = s.commands.find(name, level) else {
        return s.reply(src, Text::plain(format!("Unknown command '{name}'. Type /help for a list.")).color("red"));
    };
    let mut args = vec![];
    let error = match parse(&command.root, c, level, &mut args) {
        Ok(run) => match run(&mut Ctx { s, src, line: line.to_owned(), args }) {
            Ok(()) => return,
            Err(t) => t,
        },
        Err(e) => {
            // the end of what was understood, then the rest marked
            let from = line[..e.at].char_indices().rev().nth(9).map_or(0, |(i, _)| i);
            let dots = if from > 0 { "..." } else { "" };
            let mut rest = Text::plain(&line[e.at..]).color("red");
            rest.0["underlined"] = true.into();
            let mut here = Text::plain("<--[HERE]").color("red");
            here.0["italic"] = true.into();
            s.reply(src, Text::plain(e.message).color("red"));
            Text::plain("").append(Text::plain(format!("{dots}{}", &line[from..e.at])).color("gray")).append(rest).append(here)
        }
    };
    s.reply(src, if error.0.get("color").is_none() { error.color("red") } else { error });
}

/// Tells the client which commands exist and its operator level.
pub fn send_tree(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    s.send_level(id);
    p.send(tree_packet(&s.commands, p.op_level));
}

fn tree_packet(commands: &Commands, level: i32) -> Packet {
    const EXECUTABLE: u8 = 4;
    const REDIRECT: u8 = 8;
    const SUGGESTIONS: u8 = 16;
    const RESTRICTED: u8 = 32;
    fn emit(n: &Node, extra: u8, out: &mut Vec<Packet>) -> i32 {
        let children: Vec<i32> = n.children.iter().map(|c| emit(c, 0, out)).collect();
        let mut flags = extra | if n.run.is_some() { EXECUTABLE } else { 0 };
        flags |= if matches!(n.kind, Kind::Literal(_)) { 1 } else { 2 };
        flags |= if n.list.is_some() { SUGGESTIONS } else { 0 };
        let mut p = Packet::raw().u8(flags).list(children.into_iter(), |p, c| p.varint(c)).string(&n.name);
        if let Kind::Arg(a) = &n.kind {
            p = a.write(p);
        }
        if n.list.is_some() {
            p = p.varint(gourd_data::id_of("command_suggestion_type", "ask_server").unwrap_or(0) as i32);
        }
        out.push(p);
        out.len() as i32 - 1
    }
    let (mut nodes, mut roots) = (vec![], BTreeMap::new());
    let restricted = |c: &Command| if c.level > 0 { RESTRICTED } else { 0 };
    for (name, c) in commands.list(level) {
        roots.insert(name, emit(&c.root, restricted(c), &mut nodes));
    }
    for (name, c) in commands.0.iter().filter(|(_, c)| c.level <= level) {
        let Some(&target) = c.alias_of.as_ref().and_then(|a| roots.get(a.as_str())) else { continue };
        let run = commands.0[c.alias_of.as_ref().unwrap()].root.run.is_some();
        let flags = 1 | REDIRECT | restricted(c) | if run { EXECUTABLE } else { 0 };
        nodes.push(Packet::raw().u8(flags).varint(0).varint(target).string(name));
        roots.insert(name, nodes.len() as i32 - 1);
    }
    nodes.push(Packet::raw().u8(0).list(roots.values(), |p, r| p.varint(*r)));
    let root = nodes.len() as i32 - 1;
    Packet::new(s2c::COMMANDS).list(nodes.iter(), |p, n| p.bytes(&n.buf)).varint(root)
}

/// Completions for the end of a line without slash: where they start, and the texts.
fn complete(s: &Server, src: Source, line: &str) -> (usize, Vec<String>) {
    fn walk(s: &Server, n: &Node, mut c: Cursor, level: i32, best: &mut (usize, Vec<String>)) {
        if !c.eat(' ') {
            return;
        }
        for child in &n.children {
            let mut after = c;
            let fits = match &child.kind {
                Kind::Literal(_) => after.word() == child.name,
                Kind::Arg(a) => a.parse(&mut after, level).is_ok(),
            };
            if fits && !after.rest().is_empty() {
                walk(s, child, after, level, best);
                continue;
            }
            let all = match (&child.kind, child.list) {
                (_, Some(l)) => server_list(s, l),
                (Kind::Literal(_), _) => vec![child.name.clone()],
                (Kind::Arg(a), _) => a.suggest(s),
            };
            offer(all, c, best);
        }
    }
    /// Keeps completions that continue the text at `c`, if no others start further right.
    fn offer(all: Vec<String>, c: Cursor, best: &mut (usize, Vec<String>)) {
        let typed = c.rest().to_lowercase();
        let fits = |t: &String| t.to_lowercase().starts_with(&typed) || t.strip_prefix("minecraft:").is_some_and(|t| t.starts_with(&typed));
        let all: Vec<String> = all.into_iter().filter(fits).collect();
        if all.is_empty() || c.at < best.0 {
            return;
        }
        if c.at > best.0 {
            *best = (c.at, vec![]);
        }
        best.1.extend(all);
    }
    let level = s.command_level(src);
    let mut best = (0, vec![]);
    let start = Cursor { line, at: 0 };
    let mut c = start;
    let name = c.word();
    if c.rest().is_empty() {
        offer(s.commands.0.iter().filter(|c| c.1.level <= level).map(|c| c.0.clone()).collect(), start, &mut best);
    } else if let Some(command) = s.commands.find(name, level) {
        walk(s, &command.root, c, level, &mut best);
    }
    best.1.sort();
    best.1.dedup();
    best.1.truncate(1000);
    best
}

/// Answers a tab completion request.
pub fn suggest(s: &mut Server, id: EntityId, transaction: i32, text: &str) {
    let line = text.strip_prefix('/').unwrap_or(text);
    let (start, found) = complete(s, Source::Player(id), line);
    let start = start + text.len() - line.len();
    let utf16 = |t: &str| t.encode_utf16().count() as i32;
    let p = Packet::new(s2c::COMMAND_SUGGESTIONS).varint(transaction).varint(utf16(&text[..start])).varint(utf16(&text[start..]));
    if let Some(player) = s.players.get(&id) {
        player.send(p.list(found.iter(), |p, t| p.string(t).bool(false)));
    }
}
