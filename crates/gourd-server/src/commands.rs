//! Commands from chat and console. TODO(commands): argument types, suggestions, the full command set
use crate::entity::EntityId;
use crate::player::GameMode;
use crate::server::Server;
use gourd_protocol::Text;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Console,
    Player(EntityId),
}

pub struct Command {
    /// Operator level needed, 0 for everyone.
    pub level: i32,
    pub run: fn(&mut Server, Source, &[&str]) -> Result<(), String>,
}
#[derive(Default)]
pub struct Commands(pub BTreeMap<&'static str, Command>, BTreeMap<String, Dynamic>);

#[derive(Clone, Debug, PartialEq)]
pub enum ArgKind {
    Word,
    /// The rest of the line.
    Text,
    Int,
    Number,
    Bool,
    Player,
    Block,
    Item,
    Choice(Vec<String>),
    /// Only at the end: the handler gets fewer arguments if it is missing.
    Optional(Box<ArgKind>),
}
pub type DynamicHandler = Arc<dyn Fn(&mut Server, Source, Vec<String>) + Send + Sync>;
#[derive(Clone)]
struct Dynamic {
    level: i32,
    args: Vec<(String, ArgKind)>,
    handler: DynamicHandler,
}
impl Commands {
    /// Adds a command at runtime. Call `Server::resend_commands` afterwards.
    pub fn register_dynamic(&mut self, name: String, _description: String, level: i32, args: Vec<(String, ArgKind)>, handler: DynamicHandler) {
        self.1.insert(name, Dynamic { level, args, handler });
    }
    pub fn unregister(&mut self, name: &str) {
        self.1.remove(name);
    }
}
impl Server {
    /// Sends everyone the current list of commands.
    pub fn resend_commands(&mut self) {
        let ids: Vec<_> = self.players.keys().copied().collect();
        ids.into_iter().for_each(|id| send_tree(self, id));
    }
}

impl Server {
    pub fn reply(&self, to: Source, t: impl Into<Text>) {
        let t = t.into();
        match to {
            Source::Console => tracing::info!("{}", t.to_plain()),
            Source::Player(id) => {
                if let Some(p) = self.players.get(&id) {
                    p.message(t);
                }
            }
        }
    }
}

pub fn register(s: &mut Server) {
    let mut add = |n, level, run| s.commands.0.insert(n, Command { level, run });
    add("stop", 4, |s, _, _| {
        s.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    });
    add("gamemode", 0, |s, src, args| {
        let mode = args.first().and_then(|a| GameMode::parse(a)).ok_or("Usage: /gamemode <mode>")?;
        let Source::Player(id) = src else { return Err("Only players can do that".into()) };
        s.set_gamemode(id, mode);
        Ok(())
    });
}

pub fn run(s: &mut Server, src: Source, line: &str) {
    let mut words = line.split_whitespace();
    let Some(name) = words.next() else { return };
    let args: Vec<&str> = words.collect();
    let level = match src {
        Source::Console => 4,
        Source::Player(id) => s.players.get(&id).map_or(0, |p| p.op_level),
    };
    if let Some(d) = s.commands.1.get(name).filter(|d| d.level <= level).cloned() {
        let mut args = args;
        let rest;
        if let Some((_, ArgKind::Text)) = d.args.last()
            && args.len() > d.args.len()
        {
            rest = args.split_off(d.args.len() - 1).join(" ");
            args.push(&rest);
        }
        let need = d.args.iter().filter(|a| !matches!(a.1, ArgKind::Optional(_))).count();
        if args.len() < need {
            return s.reply(src, Text::plain("Missing arguments").color("red"));
        }
        return (d.handler)(s, src, args.into_iter().map(str::to_owned).collect());
    }
    let result = match s.commands.0.get(name) {
        Some(c) if c.level <= level => (c.run)(s, src, &args),
        _ => Err(format!("Unknown command: {name}")),
    };
    if let Err(e) = result {
        s.reply(src, Text::plain(e).color("red"));
    }
}
/// Tells the client which commands exist.
pub fn send_tree(_s: &mut Server, _id: EntityId) {}
/// Answers a tab completion request.
pub fn suggest(_s: &mut Server, _id: EntityId, _transaction: i32, _text: &str) {}
