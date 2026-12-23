//! Commands from chat and console. TODO(commands): argument types, suggestions, the full command set
use crate::entity::EntityId;
use crate::player::GameMode;
use crate::server::Server;
use gourd_protocol::Text;
use std::collections::BTreeMap;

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
pub struct Commands(pub BTreeMap<&'static str, Command>);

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
