//! Which commands exist: their forms, parsing, completion, and what clients are told about them.
//!
//! A command is described by specs such as `give <targets:players> <item:item> [count:int(1..)]`:
//! `<name:type>` is an argument (types: [`Arg::from_spec`]), `[name:type]` one that may be missing together with
//! everything after it, `a|b` a choice of words and `<name:a|b>` a choice that is stored like an argument
//! (`<name:=a>` if there is only one, `<a>` if its name is the same).
//! `<name:type@list>` completes from a list only the server knows, see [`super::server_list`].
use super::args::{Arg, Cursor, ParseError, Value};
use super::engine::Stack;
use super::{Ctx, Given, Outcome, Source, server_list};
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Packet, Text};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) type Handler = Arc<dyn Fn(&mut Ctx) -> Outcome + Send + Sync>;
/// Runs a plugin command with the arguments as typed.
pub type DynamicHandler = Arc<dyn Fn(&mut Server, Source, Vec<String>) + Send + Sync>;
/// Turns where a command runs into any number of places where the rest of it runs.
pub(super) type Mapper = Arc<dyn Fn(&mut Ctx, &mut Vec<Stack>) -> Result<(), Text> + Send + Sync>;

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

/// How a command goes on after one of its parts, like `as @a` of `/execute`.
#[derive(Clone)]
pub(super) enum Step {
    /// With `fork`, errors of what follows are not reported.
    Map { fork: bool, map: Mapper },
    /// `if function`, or `unless function`.
    Function(bool),
    /// `return run`
    Return,
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Target {
    /// Any command.
    Root,
    /// More parts of `/execute`.
    Execute,
}
/// What may happen where the words of a form end.
#[derive(Clone, Default)]
struct End {
    run: Option<Handler>,
    next: Option<(Step, Target)>,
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
    end: End,
    children: Vec<Node>,
}
impl Node {
    fn literal(name: impl Into<String>, store: Option<String>) -> Self {
        Self { name: name.into(), kind: Kind::Literal(store), list: None, end: End::default(), children: vec![] }
    }
    fn arg(name: impl Into<String>, arg: Arg) -> Self {
        Self { kind: Kind::Arg(arg), ..Self::literal(name, None) }
    }
    fn is_word(&self) -> bool {
        matches!(self.kind, Kind::Literal(_))
    }
    /// Adds a path of steps below this node; each step is a list of alternatives. `optional` steps may be left out.
    fn add(&mut self, steps: &[(Vec<Node>, bool)], end: &End) {
        let rest = steps.split_first();
        if rest.is_none_or(|(first, _)| first.1) {
            self.end.run = end.run.clone().or(self.end.run.take());
            self.end.next = end.next.clone().or(self.end.next.take());
        }
        let Some(((alternatives, _), rest)) = rest else { return };
        for a in alternatives {
            let i = self.children.iter().position(|c| c.name == a.name && (c.kind == a.kind || c.is_word() && a.is_word())).unwrap_or_else(|| {
                self.children.push(a.clone());
                self.children.len() - 1
            });
            if let Kind::Literal(Some(_)) = a.kind {
                self.children[i].kind = a.kind.clone();
            }
            self.children[i].add(rest, end);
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
    /// Knows completions of its own.
    asks: Option<Asker>,
    /// Registered at runtime, by a plugin.
    dynamic: bool,
}
/// Gets the words after the command's name, the last one unfinished, and tells what it could be. `None`: as usual.
pub type Asker = Arc<dyn Fn(&mut Server, EntityId, Vec<String>) -> Option<Vec<String>> + Send + Sync>;
impl Command {
    /// Every form of the command, e.g. ` <targets> <item> [<count>]`.
    pub(super) fn usages(&self) -> Vec<String> {
        fn walk(nodes: &[Node], before: &str, optional: bool, out: &mut Vec<String>) {
            let mut words: Vec<&str> = vec![];
            for (i, n) in nodes.iter().enumerate() {
                let last = nodes[i + 1..].iter().all(|m| !same(n, m));
                if n.is_word() {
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
                if n.end.next.is_some() {
                    out.push(format!("{text} ..."));
                } else if n.children.is_empty() {
                    out.push(text.clone());
                }
                walk(&n.children, &text, n.end.run.is_some(), out);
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
        walk(&self.root.children, "", self.root.end.run.is_some(), &mut out);
        out
    }
}

#[derive(Default)]
pub struct Commands {
    all: BTreeMap<String, Command>,
    /// The server's own commands that plugins replaced.
    replaced: BTreeMap<String, Command>,
    /// Goes up with every change, so that parsed commands can be thrown away.
    pub(super) version: u64,
    /// What was typed, while it runs: for commands that have to wait for an answer from elsewhere and run again.
    pub(super) line: String,
}
impl Commands {
    /// Starts a command; describe its forms with [`Builder::on`].
    pub(super) fn add(&mut self, name: &str, level: i32, description: &str) -> Builder<'_> {
        self.insert(
            name.into(),
            Command { level, description: description.into(), root: Node::literal(name, None), alias_of: None, asks: None, dynamic: false },
        );
        Builder { commands: self, name: name.into() }
    }
    fn insert(&mut self, name: String, c: Command) {
        self.version += 1;
        self.all.insert(name, c);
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
            for (_, text, value) in c.args {
                out.push(match value {
                    Some(Value::Select(sel)) => match sel.find(c.s, &c.origin())[..] {
                        [id, ..] => c.s.name_of(id),
                        [] => return Err(Text::translate("argument.entity.notfound.player", [])),
                    },
                    _ => text.clone(),
                });
            }
            handler(c.s, c.src, out);
            Ok(1)
        });
        let mut root = Node::literal(name.as_str(), None);
        root.add(&steps, &End { run: Some(run), next: None });
        self.insert_dynamic(name, Command { level, description, root, alias_of: None, asks: None, dynamic: true });
    }
    /// Another name for a command from [`Self::register_dynamic`].
    pub fn alias_dynamic(&mut self, name: &str, alias: String) {
        let Some(level) = self.all.get(name).map(|c| c.level) else { return };
        let c = Command {
            level,
            description: String::new(),
            root: Node::literal(alias.as_str(), None),
            alias_of: Some(name.into()),
            asks: None,
            dynamic: true,
        };
        self.insert_dynamic(alias, c);
    }
    /// Lets a command complete its arguments itself.
    pub fn ask(&mut self, name: &str, asker: Asker) {
        if let Some(c) = self.all.get_mut(name) {
            c.asks = Some(asker);
            self.version += 1;
        }
    }
    fn insert_dynamic(&mut self, name: String, c: Command) {
        self.version += 1;
        if let Some(old) = self.all.insert(name.clone(), c) {
            self.replaced.entry(name).or_insert(old);
        }
    }
    /// Removes a command and its aliases, and puts back what they had replaced. Returns their names.
    pub fn unregister(&mut self, name: &str) -> Vec<String> {
        self.version += 1;
        let gone: Vec<String> = self.all.iter().filter(|(n, c)| *n == name || c.alias_of.as_deref() == Some(name)).map(|(n, _)| n.clone()).collect();
        for n in &gone {
            self.all.remove(n);
            if let Some(old) = self.replaced.remove(n) {
                self.all.insert(n.clone(), old);
            }
        }
        gone
    }
    /// Follows aliases.
    pub(super) fn find(&self, name: &str, level: i32) -> Option<&Command> {
        let c = self.all.get(name).filter(|c| c.level <= level)?;
        c.alias_of.as_ref().map_or(Some(c), |a| self.all.get(a))
    }
    /// Name, command, for everything a level may use.
    pub fn list(&self, level: i32) -> impl Iterator<Item = (&str, &Command)> {
        self.all.iter().filter(move |(_, c)| c.level <= level && c.alias_of.is_none()).map(|(n, c)| (n.as_str(), c))
    }

    /// A line as it may appear in the log. What follows a plugin's command can be a password, and so can what follows an
    /// unknown one, which may be mistyped.
    pub fn loggable(&self, line: &str) -> String {
        let (mut shown, mut before) = (vec![], None);
        for word in line.split(' ') {
            shown.push(word);
            let command = before.is_none_or(|b| b == "run") && !word.is_empty();
            let own = |c: &Command| !c.dynamic || matches!(word, "plugin" | "plugins");
            if command && !self.all.get(word).is_some_and(own) {
                if shown.join(" ").len() < line.trim_end().len() {
                    shown.push("...");
                }
                break;
            }
            if !word.is_empty() {
                before = Some(word);
            }
        }
        shown.join(" ")
    }

    /// Understands a whole line without slash.
    pub(super) fn parse(&self, line: &str, level: i32) -> Result<Parsed, ParseError> {
        let mut c = Cursor { line, at: 0 };
        let mut stages = vec![];
        let mut target = Target::Root;
        loop {
            let start = c;
            let command = match target {
                Target::Root => self.find(c.word(), level),
                // the space before the next part is still there
                Target::Execute => self.all.get("execute"),
            };
            let Some(command) = command else { return start.fail(Text::translate("command.unknown.command", [])) };
            let mut args = vec![];
            match walk(&command.root, c, level, &mut args)? {
                Found::Run(run) => return Ok(Parsed { stages, run, args }),
                Found::Next(step, to, rest) => {
                    stages.push(Stage { step, args });
                    (c, target) = (rest, to);
                    if to == Target::Root {
                        c.eat(' ');
                    }
                }
            }
        }
    }
}

/// A command ready to run any number of times.
pub(super) struct Parsed {
    pub stages: Vec<Stage>,
    pub run: Handler,
    pub args: Vec<Given>,
}
pub(super) struct Stage {
    pub step: Step,
    pub args: Vec<Given>,
}

enum Found<'a> {
    Run(Handler),
    /// The command goes on elsewhere from the cursor, which is at a space.
    Next(Step, Target, Cursor<'a>),
}
/// Finds the form that fits the rest of the line. On failure, the error of the form that got furthest.
fn walk<'a>(node: &Node, c: Cursor<'a>, level: i32, given: &mut Vec<Given>) -> Result<Found<'a>, ParseError> {
    let incomplete = |c: Cursor| c.fail(Text::translate("command.unknown.command", []));
    let ended = |c: Cursor| node.end.run.clone().map_or_else(|| incomplete(c), |r| Ok(Found::Run(r)));
    if c.rest().is_empty() {
        return ended(c);
    }
    let mut next = c;
    if !next.eat(' ') {
        return c.fail(Text::translate("command.expected.separator", []));
    }
    if next.rest().is_empty() {
        return ended(next);
    }
    if let Some((step, to)) = &node.end.next {
        return Ok(Found::Next(step.clone(), *to, c));
    }
    let mut worst = ParseError { message: Text::translate("command.unknown.argument", []), at: next.at };
    let kept = given.len();
    let words = node.children.iter().filter(|n| n.is_word());
    let args = node.children.iter().filter(|n| !n.is_word());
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
        match walk(child, after, level, given) {
            Ok(found) => return Ok(found),
            Err(e) if e.at > worst.at => worst = e,
            Err(_) => {}
        }
        given.truncate(kept);
    }
    Err(worst)
}

pub(super) struct Builder<'a> {
    commands: &'a mut Commands,
    name: String,
}
impl Builder<'_> {
    /// Adds a form of the command; see the module docs for the syntax.
    pub fn on(self, spec: &str, run: impl Fn(&mut Ctx) -> Outcome + Send + Sync + 'static) -> Self {
        self.end(spec, End { run: Some(Arc::new(run)), next: None })
    }
    /// Adds a form after which the command goes on.
    pub fn then(self, spec: &str, step: Step, to: Target) -> Self {
        self.end(spec, End { run: None, next: Some((step, to)) })
    }
    fn end(self, spec: &str, end: End) -> Self {
        let step = |word: &str| {
            let (inner, optional) = match (word.strip_prefix('<'), word.strip_prefix('[')) {
                (Some(w), _) => (w.strip_suffix('>').expect("missing >"), false),
                (_, Some(w)) => (w.strip_suffix(']').expect("missing ]"), true),
                _ => return (word.split('|').map(|w| Node::literal(w, None)).collect(), false),
            };
            let Some((name, ty)) = inner.split_once(':') else { return (vec![Node::literal(inner, Some(inner.into()))], optional) };
            if let Some(word) = ty.strip_prefix('=') {
                return (vec![Node::literal(word, Some(name.into()))], optional);
            }
            if ty.contains('|') {
                return (ty.split('|').map(|w| Node::literal(w, Some(name.into()))).collect(), optional);
            }
            let (ty, list) = ty.split_once('@').map_or((ty, None), |(t, l)| (t, Some(&*l.to_owned().leak())));
            (vec![Node { list, ..Node::arg(name, Arg::from_spec(ty)) }], optional)
        };
        let steps: Vec<_> = spec.split_whitespace().map(step).collect();
        self.commands.all.get_mut(&self.name).expect("just added").root.add(&steps, &end);
        self
    }
    pub fn alias(self, name: &str) -> Self {
        let level = self.commands.all[&self.name].level;
        let c = Command {
            level,
            description: String::new(),
            root: Node::literal(name, None),
            alias_of: Some(self.name.clone()),
            asks: None,
            dynamic: false,
        };
        self.commands.insert(name.into(), c);
        self
    }
}

impl Server {
    /// Tells every client which commands exist now.
    pub fn resend_commands(&mut self) {
        let ids: Vec<EntityId> = self.players.keys().copied().collect();
        ids.into_iter().for_each(|id| send_tree(self, id));
    }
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
    struct Out<'a> {
        node: Option<&'a Node>,
        name: &'a str,
        children: Vec<i32>,
        /// Goes on at the root (`None`) or a command.
        redirect: Option<Option<&'a str>>,
        flags: u8,
    }
    fn number<'a>(n: &'a Node, flags: u8, asks: bool, out: &mut Vec<Out<'a>>) -> i32 {
        let i = out.len();
        let flags = if asks && !n.is_word() { flags | SUGGESTIONS } else { flags };
        let redirect = n.end.next.as_ref().map(|(_, to)| (*to == Target::Execute).then_some("execute"));
        out.push(Out { node: Some(n), name: &n.name, children: vec![], redirect, flags });
        let children = n.children.iter().map(|c| number(c, 0, asks, out)).collect();
        out[i].children = children;
        i as i32
    }
    // the root comes first
    let mut nodes = vec![Out { node: None, name: "", children: vec![], redirect: None, flags: 0 }];
    let mut roots = BTreeMap::new();
    let restricted = |c: &Command| if c.level > 0 { RESTRICTED } else { 0 };
    for (name, c) in commands.list(level) {
        roots.insert(name, number(&c.root, restricted(c), c.asks.is_some(), &mut nodes));
    }
    for (name, c) in commands.all.iter().filter(|(_, c)| c.level <= level) {
        let Some(alias) = c.alias_of.as_deref().filter(|a| roots.contains_key(a)) else { continue };
        let run = if commands.all[alias].root.end.run.is_some() { EXECUTABLE } else { 0 };
        nodes.push(Out { node: None, name, children: vec![], redirect: Some(Some(alias)), flags: 1 | restricted(c) | run });
        roots.insert(name, nodes.len() as i32 - 1);
    }
    nodes[0].children = roots.values().copied().collect();
    Packet::new(s2c::COMMANDS)
        .list(nodes.iter(), |p, o| {
            let mut flags = o.flags;
            if let Some(n) = o.node {
                flags |= if n.is_word() { 1 } else { 2 };
                flags |= if n.end.run.is_some() { EXECUTABLE } else { 0 };
                flags |= if n.list.is_some() { SUGGESTIONS } else { 0 };
            }
            let target = o.redirect.and_then(|r| r.map_or(Some(0), |name| roots.get(name).copied()));
            flags |= if target.is_some() { REDIRECT } else { 0 };
            let mut p = p.u8(flags).list(o.children.iter(), |p, c| p.varint(*c));
            p = target.iter().fold(p, |p, t| p.varint(*t));
            if flags & 3 != 0 {
                p = p.string(o.name);
            }
            if let Some(Node { kind: Kind::Arg(a), .. }) = o.node {
                p = a.write(p);
            }
            if flags & SUGGESTIONS != 0 {
                p = p.varint(gourd_data::id_of("command_suggestion_type", "ask_server").unwrap_or(0) as i32);
            }
            p
        })
        .varint(0)
}

/// Completions for the end of a line without slash: where they start, and the texts.
pub(super) fn complete(s: &Server, src: Source, line: &str) -> (usize, Vec<String>) {
    type Goes<'a> = Option<(Target, Cursor<'a>)>;
    /// Returns where the line goes on if it leaves this command.
    fn walk<'a>(s: &Server, n: &Node, mut c: Cursor<'a>, level: i32, best: &mut (usize, Vec<String>)) -> Goes<'a> {
        if let Some((_, to)) = &n.end.next {
            return Some((*to, c));
        }
        if !c.eat(' ') {
            return None;
        }
        let mut goes = None;
        for child in &n.children {
            let mut after = c;
            let fits = match &child.kind {
                Kind::Literal(_) => after.word() == child.name,
                Kind::Arg(a) => a.parse(&mut after, level).is_ok(),
            };
            if fits && !after.rest().is_empty() {
                goes = walk(s, child, after, level, best).or(goes);
                continue;
            }
            let all = match (&child.kind, child.list) {
                (_, Some(l)) => server_list(s, l),
                (Kind::Literal(_), _) => vec![child.name.clone()],
                (Kind::Arg(a), _) => a.suggest(s),
            };
            offer(all, c, best);
        }
        goes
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
    let mut goes = Some((Target::Root, Cursor { line, at: 0 }));
    while let Some((target, mut c)) = goes.take() {
        if target == Target::Execute {
            goes = s.commands.find("execute", level).and_then(|e| walk(s, &e.root, c, level, &mut best));
            continue;
        }
        c.eat(' ');
        let start = c;
        let name = c.word();
        if c.rest().is_empty() {
            offer(s.commands.all.iter().filter(|c| c.1.level <= level).map(|c| c.0.clone()).collect(), start, &mut best);
        } else if let Some(command) = s.commands.find(name, level) {
            goes = walk(s, &command.root, c, level, &mut best);
        }
    }
    best.1.sort();
    best.1.dedup();
    if let Source::Player(viewer) = src {
        let hidden: Vec<&str> = s.players.values().filter(|p| !s.sees(viewer, p.body.id)).map(|p| p.profile.name.as_str()).collect();
        best.1.retain(|t| !hidden.contains(&t.as_str()));
    }
    best.1.truncate(1000);
    best
}

/// Answers a tab completion request.
pub fn suggest(s: &mut Server, id: EntityId, transaction: i32, text: &str) {
    let line = text.strip_prefix('/').unwrap_or(text);
    let own = line.split_once(' ').and_then(|(name, rest)| {
        let ask = s.commands.find(name, s.command_level(Source::Player(id)))?.asks.clone()?;
        let mut found = ask(s, id, rest.split(' ').map(str::to_owned).collect())?;
        let start = line.rfind(' ')? + 1;
        let typed = line[start..].to_lowercase();
        found.retain(|t| t.to_lowercase().starts_with(&typed) && t.len() <= 256);
        found.truncate(1000);
        Some((start, found))
    });
    let (start, found) = own.unwrap_or_else(|| complete(s, Source::Player(id), line));
    let start = start + text.len() - line.len();
    let utf16 = |t: &str| t.encode_utf16().count() as i32;
    let p = Packet::new(s2c::COMMAND_SUGGESTIONS).varint(transaction).varint(utf16(&text[..start])).varint(utf16(&text[start..]));
    if let Some(player) = s.players.get(&id) {
        player.send(p.list(found.iter(), |p, t| p.string(t).bool(false)));
    }
}
