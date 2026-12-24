use crate::rt::{Registered, Variant, act, new_id, request, rt};
use crate::{Error, GameMode, Item, Outcome, Player, Result, World, find_item, find_player};
use gourd_plugin_types::{ArgKind, ArgSpec, CommandSpec, Request};
use std::fmt::Display;

/// A command that is being set up, from [`Setup::command`](crate::Setup::command).
pub struct Command {
    pub(crate) pattern: String,
    pub(crate) description: String,
    pub(crate) level: i32,
    pub(crate) permission: Option<String>,
    pub(crate) aliases: Vec<String>,
    pub(crate) handler: crate::rt::CommandHandler,
}
/// Makes a command while the plugin runs, not only in `main`. It exists after [`Command::add`], and players see it at once.
/// The pattern is the same as in [`Setup::command`](crate::Setup::command).
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f() -> Result {
/// let handle = new_command("vote <number:int>", |ctx| ctx.reply("&aThank you!")).description("Vote now").alias("v").add()?;
/// after(minutes(5), move || handle.remove());
/// # Ok(()) }
/// ```
pub fn new_command<R: Outcome>(pattern: &str, f: impl FnMut(&mut Ctx) -> R + 'static) -> Command {
    Command { pattern: pattern.into(), description: String::new(), level: 0, permission: None, aliases: vec![], handler: boxed(f) }
}
/// Adds several commands at once. Those that begin with the same word become one command with subcommands.
pub fn add_commands(commands: Vec<Command>) -> Result<Vec<CommandHandle>> {
    try_register(commands)?.into_iter().map(|r| r.map_err(Error::from)).collect()
}
/// A command that was added with [`Command::add`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandHandle {
    id: u32,
    name: String,
}
impl CommandHandle {
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Takes it away, with its aliases. If the server has a command of its own with this name, that works again.
    pub fn remove(&self) {
        let known = rt(|r| r.commands.remove(&self.id).is_some() || r.running == self.id && r.removed.insert(self.id));
        if known {
            act(Request::UnregisterCommand(self.name.clone()));
        }
    }
}
impl Command {
    /// Another name for the whole command: `.alias("tp")`.
    pub fn alias(&mut self, name: impl Display) -> &mut Self {
        self.aliases.push(name.to_string());
        self
    }
    /// Adds a command made with [`new_command`]. Fails if the name is taken or the pattern has a mistake.
    pub fn add(&mut self) -> Result<CommandHandle> {
        let c = std::mem::replace(self, new_command("", |_| ()));
        add_commands(vec![c])?.pop().ok_or_else(|| "this command was added already".into())
    }
    /// Shown in `/help`.
    pub fn description(&mut self, text: impl Display) -> &mut Self {
        self.description = text.to_string();
        self
    }
    /// Only operators can use it.
    pub fn op(&mut self) -> &mut Self {
        self.level = 2;
        self
    }
    /// Only operators of at least this level (1 to 4) can use it.
    pub fn op_level(&mut self, level: i32) -> &mut Self {
        self.level = level;
        self
    }
    /// Only operators and players with this permission can use it, see [`Player::has_permission`].
    pub fn permission(&mut self, permission: impl Display) -> &mut Self {
        self.permission = Some(permission.to_string());
        self
    }
}

/// Who runs a command, and with which arguments.
pub struct Ctx {
    player: Option<Player>,
    specs: Vec<ArgSpec>,
    /// Same length as `specs`.
    values: Vec<Option<String>>,
}
impl Ctx {
    /// The player who runs the command. With `?` the console gets told that only players can do that.
    pub fn player(&self) -> Result<Player> {
        self.player.ok_or_else(|| "Only players can use this command".into())
    }
    pub fn is_console(&self) -> bool {
        self.player.is_none()
    }
    /// Name of the player, or `Console`.
    pub fn sender(&self) -> String {
        self.player.map_or("Console".into(), |p| p.name())
    }
    /// Answers whoever runs the command.
    pub fn reply(&self, text: impl Display) {
        match self.player {
            Some(p) => p.message(text),
            None => crate::rt::log(2, &text.to_string()),
        }
    }
    /// An argument by its name in the pattern. The type you ask for decides what you get: `Player`, `Item`, `World`,
    /// `GameMode`, `i32`, `f64`, `bool`, `String`..., or an `Option` of these for `[optional]` arguments.
    ///
    /// Use it with `?`: if the argument is missing or wrong, the sender gets a helpful message.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.command("heal [player]", |ctx| {
    ///     let who = match ctx.arg("player")? {
    ///         Some(player) => player,
    ///         None => ctx.player()?,
    ///     };
    ///     let _: Player = who;
    ///     who.restore();
    ///     Ok(())
    /// });
    /// # }
    /// ```
    #[track_caller]
    pub fn arg<T: FromArg>(&self, name: &str) -> Result<T> {
        let Some(i) = self.specs.iter().position(|a| a.name == name) else {
            let have: Vec<_> = self.specs.iter().map(|a| a.name.as_str()).collect();
            let at = std::panic::Location::caller();
            panic!("{at}: this command has no argument `{name}`, only: {}", have.join(", "));
        };
        match &self.values[i] {
            Some(v) => T::from_arg(v),
            None => T::missing(name),
        }
    }
    /// Which of the words of `<a|b|c>` was used, or any other argument as text; empty if it's missing.
    #[track_caller]
    pub fn text(&self, name: &str) -> String {
        self.arg::<Option<String>>(name).ok().flatten().unwrap_or_default()
    }
}

/// Types [`Ctx::arg`] can make.
#[diagnostic::on_unimplemented(
    message = "a command argument can't be a `{Self}`",
    label = "use Player, Item, World, GameMode, String, bool, a number type, or an Option of these"
)]
pub trait FromArg: Sized {
    fn from_arg(s: &str) -> Result<Self>;
    #[doc(hidden)]
    fn missing(name: &str) -> Result<Self> {
        Err(format!("Missing: {name}").into())
    }
}
impl<T: FromArg> FromArg for Option<T> {
    fn from_arg(s: &str) -> Result<Self> {
        T::from_arg(s).map(Some)
    }
    fn missing(_: &str) -> Result<Self> {
        Ok(None)
    }
}
impl FromArg for String {
    fn from_arg(s: &str) -> Result<Self> {
        Ok(s.into())
    }
}
impl FromArg for Player {
    fn from_arg(s: &str) -> Result<Self> {
        find_player(s).ok_or_else(|| format!("{s} is not online").into())
    }
}
impl FromArg for Item {
    fn from_arg(s: &str) -> Result<Self> {
        find_item(s)
    }
}
impl FromArg for World {
    fn from_arg(s: &str) -> Result<Self> {
        match s.trim_start_matches("minecraft:") {
            "overworld" | "world" => Ok(crate::overworld()),
            "the_nether" | "nether" => Ok(crate::nether()),
            "the_end" | "end" => Ok(crate::the_end()),
            _ => Err(format!("{s} is not a world").into()),
        }
    }
}
impl FromArg for GameMode {
    fn from_arg(s: &str) -> Result<Self> {
        Ok(match s {
            "survival" => GameMode::Survival,
            "creative" => GameMode::Creative,
            "adventure" => GameMode::Adventure,
            "spectator" => GameMode::Spectator,
            _ => return Err(format!("{s} is not a game mode").into()),
        })
    }
}
impl FromArg for bool {
    fn from_arg(s: &str) -> Result<Self> {
        match s {
            "true" | "yes" | "on" => Ok(true),
            "false" | "no" | "off" => Ok(false),
            _ => Err(format!("{s} should be true or false").into()),
        }
    }
}
macro_rules! numbers {
    ($($t:ty),*) => { $(impl FromArg for $t {
        fn from_arg(s: &str) -> Result<Self> {
            s.parse().map_err(|_| format!("{s} is not a number that works here").into())
        }
    })* };
}
numbers!(i32, i64, u8, u16, u32, u64, usize, f32, f64);

/// Splits `team add <player> [reason:text]` into name, fixed words and arguments.
fn parse(pattern: &str) -> Result<(String, Vec<String>, Vec<ArgSpec>)> {
    let mut words = pattern.trim().trim_start_matches('/').split_whitespace();
    let name = words.next().ok_or("a command needs a name")?;
    if !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c)) {
        return Err("command names use only a-z, 0-9, _ and -".into());
    }
    let (mut literals, mut args) = (vec![], Vec::<ArgSpec>::new());
    for w in words {
        let optional = w.starts_with('[');
        let inner = w.strip_prefix('<').and_then(|w| w.strip_suffix('>')).or_else(|| w.strip_prefix('[').and_then(|w| w.strip_suffix(']')));
        let Some(inner) = inner else {
            if w.contains(['<', '>', '[', ']']) {
                return Err(format!("`{w}` should look like <name>, <name:type> or [name:type]").into());
            }
            if !args.is_empty() {
                return Err(format!("the word `{w}` must come before the arguments").into());
            }
            literals.push(w.to_owned());
            continue;
        };
        let (name, kind) = inner.split_once(':').unwrap_or((inner, inner));
        let kind = match kind {
            "word" => ArgKind::Word,
            "text" => ArgKind::Text,
            "int" => ArgKind::Int,
            "number" => ArgKind::Number,
            "bool" => ArgKind::Bool,
            "player" => ArgKind::Player,
            "block" => ArgKind::Block,
            "item" => ArgKind::Item,
            k if k.contains('|') => ArgKind::Choice(k.split('|').map(str::to_owned).collect()),
            _ if !inner.contains(':') => ArgKind::Word,
            k => return Err(format!("`{k}` is not a type; use word, text, int, number, bool, player, block, item or a|b|c").into()),
        };
        if args.last().is_some_and(|a| a.kind == ArgKind::Text) {
            return Err("a text argument takes the rest of the line, so it must be the last one".into());
        }
        if !optional && args.last().is_some_and(|a| a.optional) {
            return Err(format!("<{name}> can't come after an [optional] argument").into());
        }
        args.push(ArgSpec { name: name.into(), kind, optional });
    }
    Ok((name.into(), literals, args))
}

/// Tells the server about all commands, one per name.
pub(crate) fn register(commands: Vec<Command>) {
    let all = try_register(commands).unwrap_or_else(|e| panic!("{}", e.message()));
    all.into_iter().filter_map(std::result::Result::err).for_each(|e| crate::rt::log(0, &e));
}
fn try_register(commands: Vec<Command>) -> Result<Vec<Result<CommandHandle, String>>> {
    let mut roots: Vec<(CommandSpec, Vec<Variant>)> = vec![];
    let mut aliases: Vec<(String, String)> = vec![];
    for c in commands {
        let (name, literals, args) = parse(&c.pattern).map_err(|e| format!("command \"{}\": {}", c.pattern, e.message()))?;
        aliases.extend(c.aliases.into_iter().map(|a| (name.clone(), a)));
        let v = Variant { pattern: c.pattern, literals, args, level: c.level, permission: c.permission.clone(), handler: c.handler };
        match roots.iter_mut().find(|r| r.0.name == name) {
            Some((spec, list)) => {
                // the server checks the least strict rule, `run` the exact one
                if !c.description.is_empty() {
                    spec.description = c.description;
                }
                spec.level = spec.level.min(c.level);
                if spec.permission != c.permission {
                    spec.permission = None;
                }
                list.push(v);
            }
            None => roots.push((CommandSpec { name, description: c.description, level: c.level, permission: c.permission, args: vec![] }, vec![v])),
        }
    }
    let add = |(mut spec, variants): (CommandSpec, Vec<Variant>)| {
        let grouped = variants.len() > 1;
        spec.args = merge(&variants);
        let handle = CommandHandle { id: new_id(), name: spec.name.clone() };
        request::<()>(&Request::RegisterCommand(handle.id, spec))?;
        rt(|r| r.commands.insert(handle.id, Registered { variants, grouped }));
        for (_, alias) in aliases.iter().filter(|a| a.0 == handle.name) {
            // the command itself is more important
            if let Err(e) = request::<()>(&Request::CommandAlias { name: handle.name.clone(), alias: alias.clone() }) {
                crate::rt::log(1, &format!("/{}: {e}", handle.name));
            }
        }
        Ok(handle)
    };
    Ok(roots.into_iter().map(add).collect())
}

/// Arguments the server should offer so that every variant fits.
fn merge(variants: &[Variant]) -> Vec<ArgSpec> {
    let full: Vec<Vec<ArgSpec>> = variants
        .iter()
        .map(|v| {
            let words = v.literals.iter().map(|l| ArgSpec { name: "action".into(), kind: ArgKind::Choice(vec![l.clone()]), optional: false });
            words.chain(v.args.clone()).collect()
        })
        .collect();
    let mut out: Vec<ArgSpec> = vec![];
    for i in 0..full.iter().map(Vec::len).max().unwrap_or(0) {
        let here: Vec<&ArgSpec> = full.iter().filter_map(|v| v.get(i)).collect();
        let mut kind = here[0].kind.clone();
        for a in &here[1..] {
            kind = match (kind, &a.kind) {
                (k, o) if k == *o => k,
                (ArgKind::Choice(mut a), ArgKind::Choice(b)) => {
                    a.extend(b.iter().filter(|b| !a.contains(b)).cloned().collect::<Vec<_>>());
                    ArgKind::Choice(a)
                }
                _ => ArgKind::Text,
            };
        }
        let optional = here.len() < full.len() || here.iter().any(|a| a.optional);
        let text = kind == ArgKind::Text;
        out.push(ArgSpec { name: here[0].name.clone(), kind, optional });
        if text {
            break;
        }
    }
    out
}

pub(crate) fn run(cmd: &mut Registered, player: Option<Player>, mut args: Vec<String>) -> Result {
    if cmd.grouped {
        args = args.join(" ").split_whitespace().map(str::to_owned).collect();
    }
    // the most specific words win
    let best = cmd.variants.iter_mut().filter(|v| args.starts_with(&v.literals)).max_by_key(|v| v.literals.len());
    let Some(v) = best else {
        let usage: Vec<_> = cmd.variants.iter().map(|v| format!("/{}", v.pattern)).collect();
        return Err(format!("Usage: {}", usage.join(" or ")).into());
    };
    // subcommands can have stricter rules than the server checked for the whole command
    if let Some(p) = player
        && (v.level > 0 && p.op_level() < v.level || v.permission.as_ref().is_some_and(|needed| !p.has_permission(needed)))
    {
        return Err("You don't have permission to do that".into());
    }
    let mut rest = args.split_off(v.literals.len());
    let usage = || Error::from(format!("Usage: /{}", v.pattern));
    let mut values = vec![];
    for (i, a) in v.args.iter().enumerate() {
        values.push(if rest.is_empty() {
            if !a.optional {
                return Err(usage());
            }
            None
        } else if a.kind == ArgKind::Text && i + 1 == v.args.len() {
            Some(std::mem::take(&mut rest).join(" "))
        } else {
            Some(rest.remove(0))
        });
    }
    if !rest.is_empty() {
        return Err(usage());
    }
    (v.handler)(&mut Ctx { player, specs: v.args.clone(), values })
}

pub(crate) fn boxed<R: Outcome>(mut f: impl FnMut(&mut Ctx) -> R + 'static) -> crate::rt::CommandHandler {
    Box::new(move |c| f(c).into_result())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(p: &str) -> Variant {
        let (_, literals, args) = parse(p).unwrap();
        let name = p.to_owned();
        let handler = move |c: &mut Ctx| -> Result { Err(format!("{name}: {:?}", c.values).into()) };
        Variant { pattern: p.into(), literals, args, level: 0, permission: None, handler: boxed(handler) }
    }
    fn call(cmd: &mut Registered, args: &[&str]) -> String {
        run(cmd, None, args.iter().map(|a| a.to_string()).collect()).unwrap_err().message().to_owned()
    }

    #[test]
    fn patterns() {
        let (name, words, args) = parse("/team add <player> <n:int> [mode:easy|hard] [why:text]").unwrap();
        assert_eq!((name.as_str(), words), ("team", vec!["add".to_string()]));
        assert_eq!(args[0].kind, ArgKind::Player);
        assert_eq!(args[1], ArgSpec { name: "n".into(), kind: ArgKind::Int, optional: false });
        assert_eq!(args[2].kind, ArgKind::Choice(vec!["easy".into(), "hard".into()]));
        assert!(args[3].optional);
        for bad in ["", "Bad", "a <b", "a <x:foo>", "a [x] <y>", "a <x:text> <y>", "a <x> word"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn variants() {
        let mut c = Registered { variants: ["t add <who> [why:text]", "t list", "t"].map(variant).into(), grouped: true };
        assert_eq!(call(&mut c, &["add", "Al", "for fun"]), r#"t add <who> [why:text]: [Some("Al"), Some("for fun")]"#);
        assert_eq!(call(&mut c, &["list"]), "t list: []");
        assert_eq!(call(&mut c, &[]), "t: []");
        assert_eq!(call(&mut c, &["add"]), "Usage: /t add <who> [why:text]");
        let m = merge(&c.variants);
        assert_eq!(m[0].kind, ArgKind::Choice(vec!["add".into(), "list".into()]));
        assert!(m.iter().all(|a| a.optional));
    }
}
