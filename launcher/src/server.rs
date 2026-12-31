//! Runs the server and follows what it prints.
use crate::install::Folder;
use crate::process;
use crate::settings::{FILE, Settings};
use crate::tabs::{News, Order, Running, View, secret};
use crate::upgrade;
use std::collections::{HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// The server stops by itself when its input ends and this is set, so it never outlives a launcher that crashed. The value
/// marks messages about tabs, see [`crate::tabs`].
pub const LAUNCHED: &str = "GOURD_LAUNCHER";
const MAX_LINES: usize = 2000;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Stopped,
    Starting,
    Online {
        ms: u64,
    },
    Stopping,
    Crashed(String),
    /// It didn't start because the world is of an older version of Minecraft.
    Outdated,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Info,
    Warning,
    Error,
    /// Written without a level, like the reason why a start failed.
    Plain,
    /// Typed by the user.
    Input,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub time: String,
    pub kind: Kind,
    pub text: String,
}

/// Wakes the window when there is something new.
pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;

pub struct Server {
    folder: Folder,
    pub wake: Wake,
    pub state: State,
    /// When the current state began.
    pub since: Instant,
    pub lines: VecDeque<Line>,
    /// Who is online, in the order they joined.
    pub players: Vec<String>,
    child: Option<Child>,
    input: Option<ChildStdin>,
    output: Option<Receiver<String>>,
    killed: bool,
    /// What messages about tabs begin with.
    mark: String,
    /// The plugins that run. Servers before 0.2 don't tell.
    pub running: Vec<Running>,
    /// New contents of tabs.
    pub views: Vec<(String, u32, View)>,
}

impl Server {
    pub fn new(folder: Folder, wake: Wake) -> Self {
        Self {
            folder,
            wake,
            state: State::Stopped,
            since: Instant::now(),
            lines: VecDeque::new(),
            players: vec![],
            child: None,
            input: None,
            output: None,
            killed: false,
            mark: format!("\x01{} ", secret()),
            running: vec![],
            views: vec![],
        }
    }

    /// True from start until the process has ended.
    pub fn is_active(&self) -> bool {
        self.child.is_some()
    }

    /// The number of the running process.
    pub fn process(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    fn set(&mut self, state: State) {
        self.state = state;
        self.since = Instant::now();
    }

    pub fn start(&mut self) {
        if self.is_active() {
            return;
        }
        self.players.clear();
        self.lines.clear();
        let mut command = process::hidden(&self.folder.server(), &self.folder.path);
        command
            .env("NO_COLOR", "1")
            .env(LAUNCHED, self.mark.trim_matches(['\x01', ' ']))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match process::spawn(&mut command) {
            Ok(c) => c,
            Err(e) => return self.set(State::Crashed(format!("The server file can't be started. ({e})"))),
        };
        let (to, from) = channel();
        if let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) {
            self.follow(out, to.clone());
            self.follow(err, to);
        }
        self.input = child.stdin.take();
        self.output = Some(from);
        self.child = Some(child);
        self.killed = false;
        self.set(State::Starting);
    }

    fn follow(&self, from: impl Read + Send + 'static, to: Sender<String>) {
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let mut from = BufReader::new(from);
            let mut line = vec![];
            while from.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                if to.send(String::from_utf8_lossy(&line).trim_end().to_owned()).is_err() {
                    return;
                }
                line.clear();
                wake();
            }
            drop(to);
            wake();
        });
    }

    /// Takes in new output. Call it often.
    pub fn poll(&mut self) {
        while let Some(line) = self.output.as_ref().and_then(|o| o.try_recv().ok()) {
            self.read(&line);
        }
        let Some(status) = self.child.as_mut().and_then(|c| c.try_wait().ok().flatten()) else { return };
        // what it said last may still be on its way
        while let Some(line) = self.output.as_ref().and_then(|o| o.recv_timeout(Duration::from_secs(1)).ok()) {
            self.read(&line);
        }
        (self.child, self.input, self.output) = (None, None, None);
        self.players.clear();
        self.running.clear();
        self.views.clear();
        if status.success() || self.killed {
            self.set(State::Stopped);
        } else if status.code() == Some(upgrade::EXIT_CODE) {
            self.set(State::Outdated);
        } else {
            let why = self.explain(status.code());
            self.set(State::Crashed(why));
        }
    }

    fn read(&mut self, raw: &str) {
        if let Some(json) = raw.strip_prefix(&self.mark) {
            match serde_json::from_str(json) {
                Ok(News::Plugins(all)) => self.running = all,
                Ok(News::Tab { plugin, tab, view }) => self.views.push((plugin, tab, view)),
                // of a newer server
                Err(_) => {}
            }
            return;
        }
        let (kind, text) = parse(raw);
        if kind == Kind::Info {
            if let Some(ms) = text.strip_prefix("Done! Online in ").and_then(|t| t.strip_suffix(" ms")?.parse().ok()) {
                if self.state == State::Starting {
                    self.set(State::Online { ms });
                }
            } else if text == "Stopping" {
                if self.state != State::Stopping {
                    self.set(State::Stopping);
                }
            } else {
                self.follow_players(&text);
            }
        }
        self.push(kind, text);
    }

    fn follow_players(&mut self, text: &str) {
        if let Some((name, _)) = text.split_once(" joined from ").filter(|(n, _)| is_name(n)) {
            if !self.players.iter().any(|p| p == name) {
                self.players.push(name.into());
            }
        } else if let Some(name) = text.strip_suffix(" left") {
            self.players.retain(|p| p != name);
        } else if let Some(names) = text.strip_prefix("There are ").and_then(|t| t.split_once(" players online:")).map(|(_, n)| n) {
            // the answer to /list is the whole truth
            let names: Vec<&str> = names.trim().split(", ").filter(|n| is_name(n)).collect();
            self.players = names.into_iter().map(str::to_owned).collect();
        }
    }

    fn push(&mut self, kind: Kind, text: String) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(Line { time: chrono::Local::now().format("%H:%M:%S").to_string(), kind, text });
    }

    /// Adds a line of the launcher's own.
    pub fn note(&mut self, kind: Kind, text: String) {
        self.push(kind, text);
    }

    /// Runs a command on the server's console.
    pub fn send(&mut self, command: &str) {
        let command = command.trim().trim_start_matches('/');
        if command.is_empty() || command.contains(['\n', '\r']) {
            return;
        }
        if let Some(input) = &mut self.input
            && writeln!(input, "{command}").and_then(|_| input.flush()).is_ok()
        {
            self.push(Kind::Input, format!("> {command}"));
        }
    }

    /// Tells the server something about tabs. Nothing of it shows up in the console.
    pub fn order(&mut self, order: &Order) {
        if let (Some(input), Ok(json)) = (&mut self.input, serde_json::to_string(order)) {
            let _ = writeln!(input, "{}{json}", self.mark).and_then(|_| input.flush());
        }
    }

    /// Asks the server to save and stop.
    pub fn stop(&mut self) {
        if self.is_active() && self.state != State::Stopping {
            self.send("stop");
            self.set(State::Stopping);
        }
    }

    /// Ends the server at once. What wasn't saved is lost.
    pub fn kill(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            self.killed = true;
        }
    }

    /// Why the server ended, in plain words.
    fn explain(&self, code: Option<i32>) -> String {
        let plain: Vec<&str> = self.lines.iter().filter(|l| l.kind == Kind::Plain).map(|l| l.text.as_str()).collect();
        let settings = Settings::load(&self.folder.path).unwrap_or_default();
        explain(&plain.join("\n"), code, settings.port)
    }

    /// Names in ops.json, in lower case.
    pub fn operators(&self) -> HashSet<String> {
        let text = std::fs::read(self.folder.path.join("ops.json")).unwrap_or_default();
        let ops: Vec<serde_json::Value> = serde_json::from_slice(&text).unwrap_or_default();
        ops.iter().filter_map(|o| Some(o["name"].as_str()?.to_lowercase())).collect()
    }
}

/// If the launcher goes away without asking, the server still gets to save.
impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Also players that a plugin lets in, such as `.Alex` from Bedrock. Lines of the chat begin with `<` or `[`.
fn is_name(s: &str) -> bool {
    (1..=16).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic() && !b"<>[]\"'\\,:/@".contains(&b))
}

/// Splits `2026-12-24T00:08:41.724581Z  INFO text`.
fn parse(raw: &str) -> (Kind, String) {
    let line = without_colors(raw);
    if let Some((time, rest)) = line.split_once(' ')
        && time.ends_with('Z')
        && time.contains('T')
        && let Some((level, text)) = rest.trim_start().split_once(' ')
    {
        let kind = match level {
            "ERROR" => Kind::Error,
            "WARN" => Kind::Warning,
            "INFO" | "DEBUG" | "TRACE" => Kind::Info,
            _ => return (Kind::Plain, line),
        };
        return (kind, text.trim_end().into());
    }
    (Kind::Plain, line)
}

/// Removes terminal escape codes and other control characters.
fn without_colors(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                chars.by_ref().find(|c| c.is_ascii_alphabetic());
            }
        } else if c == '\t' {
            out.push_str("    ");
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}

fn explain(error: &str, code: Option<i32>, port: u16) -> String {
    let error = error.trim().trim_start_matches("Error: ");
    // Linux, macOS and Windows number their errors differently
    let is = |codes: [u32; 3]| codes.iter().any(|c| error.contains(&format!("(os error {c})")));
    if error.contains("remote console") {
        format!("The remote console can't be opened. Choose another rcon_address in {FILE}, or remove the rcon_password to turn it off.")
    } else if is([98, 48, 10048]) {
        format!(
            "Port {port} is already in use. Another server is probably running on this computer: stop it, or choose another port in the settings."
        )
    } else if is([99, 49, 10049]) {
        format!("The address in {FILE} doesn't belong to this computer. Use 0.0.0.0:{port} if you aren't sure.")
    } else if error.contains("invalid port value") || error.contains("invalid socket address") || error.contains("lookup address") {
        format!("The address in {FILE} can't be used. It looks like this: 0.0.0.0:25565")
    } else if error.starts_with("Minecraft's own files") {
        error.into()
    } else if error.contains("the world is open in another") {
        "The world is already open in another server or game. Close that one first.".into()
    } else if error.contains("TOML parse error") {
        let line = error.split("at line ").nth(1).and_then(|t| t.split(',').next()).unwrap_or("?");
        let reason = error.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let reason = reason.trim().split(", expected one of").next().unwrap_or_default();
        format!("There is a mistake in {FILE}, line {line}: {reason}")
    } else if is([13, 13, 10013]) {
        format!("The system doesn't allow this. Either port {port} is reserved, or the files in this folder can't be changed.")
    } else if let Some(first) = error.lines().find(|l| !l.trim().is_empty()) {
        format!("The server ended with an error: {first}")
    } else {
        match code {
            Some(c) => format!("The server ended unexpectedly (code {c}). The last lines of the log may say why."),
            None => "The server was ended from outside.".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        let folder = Folder { path: "/nowhere".into(), launcher: "/nowhere/launcher".into() };
        Server::new(folder, std::sync::Arc::new(|| {}))
    }

    #[test]
    fn follows_the_console() {
        let mut s = server();
        s.state = State::Starting;
        s.read("\x1b[2m2026-12-24T00:08:41.724603Z\x1b[0m \x1b[32m INFO\x1b[0m Done! Online in 396 ms");
        assert_eq!(s.state, State::Online { ms: 396 });
        for text in
            ["Ann joined from 1.2.3.4:5", "Bob_2 joined from [::1]:5", "<Ann> Bob_2 left", "[Console] Ann left", "Not a name joined from here"]
        {
            s.read(&format!("2026-12-24T00:08:41.724603Z  INFO {text}"));
        }
        assert_eq!(s.players, ["Ann", "Bob_2"]);
        s.read("2026-12-24T00:08:41.724603Z  INFO Ann left");
        assert_eq!(s.players, ["Bob_2"]);
        s.read("2026-12-24T00:08:41.724603Z  INFO There are 2 of a max of 20 players online: Cat, Dan");
        assert_eq!(s.players, ["Cat", "Dan"]);
        s.read("2026-12-24T00:08:41.724603Z  INFO .Alex joined from 1.2.3.4:5");
        s.read("2026-12-24T00:08:41.724603Z  INFO <Ann> joined from here");
        assert_eq!(s.players, ["Cat", "Dan", ".Alex"]);
        s.read("2026-12-24T00:08:41.724603Z  INFO There are 0 of a max of 20 players online: ");
        assert!(s.players.is_empty());
        s.read("2026-12-24T00:08:41.724603Z  WARN careful");
        assert_eq!(s.lines.back().map(|l| (l.kind, l.text.as_str())), Some((Kind::Warning, "careful")));
    }

    #[test]
    fn only_the_server_knows_the_mark() {
        let mut s = server();
        let news = r#"{"plugins":[{"name":"A","version":"1","file":"a.wasm","tabs":[[1,"Shop"]]}]}"#;
        s.read(&format!("\x01{} {news}", secret()));
        s.read(&format!("2026-12-24T00:08:41.724603Z  INFO <Ann> {}{news}", s.mark));
        assert!(s.running.is_empty() && s.lines.len() == 2);
        s.read(&format!("{}{news}", s.mark));
        assert_eq!((s.running[0].tabs[0].1.as_str(), s.lines.len()), ("Shop", 2));
    }

    #[test]
    fn reasons_are_plain() {
        assert!(explain("Error: Address already in use (os error 98)", Some(1), 25565).starts_with("Port 25565 is already in use"));
        let toml = "Error: TOML parse error at line 2, column 1\n  |\n2 | foo=1\n  | ^^^\nunknown field `foo`, expected one of `address`, `motd`\n\n";
        assert_eq!(explain(toml, Some(1), 1), "There is a mistake in gourd.toml, line 2: unknown field `foo`");
        let context = "Error: gourd.toml has a mistake\n\nCaused by:\n    TOML parse error at line 3, column 1\n      |\n    3 | a=1\n      | ^\n    unknown field `a`\n    \n";
        assert_eq!(explain(context, Some(1), 1), "There is a mistake in gourd.toml, line 3: unknown field `a`");
        let console = "Error: can't open the remote console at 127.0.0.1:25565\n\nCaused by:\n    Address already in use (os error 98)";
        assert!(explain(console, Some(1), 25565).contains("rcon_address"));
        assert!(explain("", Some(101), 1).contains("code 101"));
    }
}
