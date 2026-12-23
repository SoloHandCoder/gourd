//! Command arguments: what the client is told about them, how they are parsed and completed.
use super::select::{Coord, Selector};
use crate::player::GameMode;
use crate::server::Server;
use gourd_data::State;
use gourd_protocol::{ItemStack, Nbt, Packet, Text};
use gourd_world::Dim;
use serde_json::{Map, Value as Json};

/// What an argument accepts. [`Arg::from_spec`] lists the names used in command specs.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Word,
    /// A word or a quoted string.
    Quoted,
    /// Everything up to the end of the line.
    Text,
    Int(Option<i32>, Option<i32>),
    Float(Option<f32>, Option<f32>),
    Bool,
    /// Ticks, with an optional `s` or `d` unit.
    Time(i32),
    Entity {
        single: bool,
        players: bool,
    },
    /// Accounts, online or not.
    Profiles,
    BlockPos,
    /// Whether whole numbers mean the middle of a block.
    Vec3(bool),
    Rotation,
    Block,
    /// A block, partial state or `#tag` to match against.
    BlockFilter,
    Item,
    ItemFilter,
    Component,
    GameMode,
    Dimension,
    /// An entry of a registry.
    Entry(&'static str),
    /// An entry or `#tag` of a registry.
    Entries(&'static str),
    Id,
    Particle,
}

/// A parsed argument.
#[derive(Clone, Debug)]
pub enum Value {
    Str(String),
    Int(i32),
    Float(f64),
    Bool(bool),
    Select(Selector),
    Pos([Coord; 3]),
    Rotation([Coord; 2]),
    Block(State),
    BlockFilter(BlockFilter),
    Item(ItemStack),
    ItemFilter(Vec<u16>),
    Text(Text),
    GameMode(GameMode),
    Dim(Dim),
    Entries(Vec<u16>),
    /// Particle type and options in wire form.
    Particle(Vec<u8>),
}

#[derive(Clone, Debug, Default)]
pub struct BlockFilter {
    blocks: Vec<u16>,
    props: Vec<(String, String)>,
}
impl BlockFilter {
    pub fn matches(&self, s: State) -> bool {
        self.blocks.contains(&gourd_data::info(s).block) && self.props.iter().all(|(k, v)| gourd_data::prop(s, k) == Some(v))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParseError {
    pub message: String,
    /// Byte offset in the line.
    pub at: usize,
}
pub type Parsed<T> = Result<T, ParseError>;

/// Reads a command line from left to right.
#[derive(Clone, Copy)]
pub struct Cursor<'a> {
    pub line: &'a str,
    pub at: usize,
}
impl<'a> Cursor<'a> {
    pub fn rest(&self) -> &'a str {
        &self.line[self.at..]
    }
    pub fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }
    pub fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.at += c.len_utf8();
        }
        found
    }
    pub fn expect(&mut self, c: char) -> Parsed<()> {
        if self.eat(c) { Ok(()) } else { self.fail(format!("Expected '{c}'")) }
    }
    pub fn take_while(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let n = rest.find(|c| !f(c)).unwrap_or(rest.len());
        self.at += n;
        &rest[..n]
    }
    pub fn skip_spaces(&mut self) {
        self.take_while(char::is_whitespace);
    }
    pub fn word(&mut self) -> &'a str {
        self.take_while(|c| c != ' ')
    }
    /// Letters allowed without quotes.
    pub fn plain(&mut self) -> &'a str {
        self.take_while(|c| c.is_ascii_alphanumeric() || "_-.+".contains(c))
    }
    /// A name with optional namespace, without `minecraft:`.
    pub fn id(&mut self) -> &'a str {
        gourd_data::strip_ns(self.take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./:".contains(c)))
    }
    pub fn string(&mut self) -> Parsed<String> {
        let start = *self;
        let Some(q @ ('"' | '\'')) = self.peek() else { return Ok(self.plain().to_owned()) };
        self.eat(q);
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.at += c.len_utf8();
            match c {
                '\\' => match self.peek() {
                    Some(e) => {
                        self.at += e.len_utf8();
                        out.push(if e == 'n' { '\n' } else { e });
                    }
                    None => break,
                },
                c if c == q => return Ok(out),
                c => out.push(c),
            }
        }
        start.fail("Unclosed quoted string")
    }
    pub fn number<T: std::str::FromStr>(&mut self) -> Parsed<T> {
        let start = *self;
        let text = self.take_while(|c| c.is_ascii_digit() || c == '-' || c == '.');
        match text.parse() {
            Ok(v) => Ok(v),
            Err(_) if text.is_empty() => start.fail("Expected a number"),
            Err(_) => start.fail(format!("Invalid number '{text}'")),
        }
    }
    pub fn fail<T>(&self, message: impl Into<String>) -> Parsed<T> {
        Err(ParseError { message: message.into(), at: self.at })
    }
    /// `key=value,...` up to the closing bracket, or `key:value,...` up to a brace; the opening one is already read.
    pub fn pairs(&mut self, close: char, mut f: impl FnMut(&mut Self, String) -> Parsed<()>) -> Parsed<()> {
        let sign = if close == '}' { ':' } else { '=' };
        self.skip_spaces();
        while !self.eat(close) {
            let key = if sign == ':' || self.peek() == Some('"') { self.string()? } else { self.id().to_owned() };
            if key.is_empty() {
                return self.fail("Expected a name");
            }
            self.skip_spaces();
            if !self.eat(sign) {
                return self.fail(format!("Expected a value for '{key}'"));
            }
            self.skip_spaces();
            f(self, key)?;
            self.skip_spaces();
            if !self.eat(',') && self.peek() != Some(close) {
                return self.fail(format!("Expected ',' or '{close}'"));
            }
            self.skip_spaces();
        }
        Ok(())
    }
    /// Text form of NBT, which includes JSON.
    pub fn snbt(&mut self, depth: usize) -> Parsed<Json> {
        if depth > 32 {
            return self.fail("Nested too deeply");
        }
        self.skip_spaces();
        if self.eat('{') {
            let mut m = Map::new();
            self.pairs('}', |c, k| {
                m.insert(k, c.snbt(depth + 1)?);
                Ok(())
            })?;
            return Ok(m.into());
        }
        if self.eat('[') {
            let mut a = vec![];
            if ["B;", "I;", "L;"].iter().any(|t| self.rest().starts_with(t)) {
                self.at += 2;
            }
            self.skip_spaces();
            while !self.eat(']') {
                a.push(self.snbt(depth + 1)?);
                self.skip_spaces();
                if !self.eat(',') && self.peek() != Some(']') {
                    return self.fail("Expected ',' or ']'");
                }
                self.skip_spaces();
            }
            return Ok(a.into());
        }
        if matches!(self.peek(), Some('"' | '\'')) {
            return Ok(self.string()?.into());
        }
        let start = *self;
        let t = self.plain();
        let digits = t.strip_suffix(['b', 'B', 's', 'S', 'l', 'L', 'f', 'F', 'd', 'D']).unwrap_or(t);
        let numeric = digits.starts_with(|c: char| c.is_ascii_digit() || "-+.".contains(c));
        Ok(match t {
            "" => return start.fail("Expected a value"),
            "true" => true.into(),
            "false" => false.into(),
            _ if numeric && digits.parse::<i64>().is_ok() => digits.parse::<i64>().unwrap_or(0).into(),
            _ if numeric && digits.parse::<f64>().is_ok_and(f64::is_finite) => digits.parse::<f64>().unwrap_or(0.0).into(),
            _ => t.into(),
        })
    }
}

/// Turns untrusted data into a text component the client is sure to accept; broken ones would disconnect everybody.
pub fn text_component(v: &Json) -> Result<Text, String> {
    let list = |v: &Json| -> Result<Vec<Json>, String> {
        let a = v.as_array().ok_or("Expected a list of texts")?;
        a.iter().map(|t| text_component(t).map(|t| t.0)).collect()
    };
    let o = match v {
        Json::String(s) => return Ok(Text::plain(s.as_str())),
        Json::Bool(_) | Json::Number(_) => return Ok(Text::plain(v.to_string())),
        Json::Array(a) if a.is_empty() => return Err("Empty text".into()),
        Json::Array(_) => return Ok(list(v)?.into_iter().fold(Text::plain(""), |t, e| t.append(Text(e)))),
        Json::Object(o) => o,
        Json::Null => return Err("Empty text".into()),
    };
    let mut out = Map::new();
    for (k, v) in o {
        let text = || v.as_str().map(Json::from).ok_or(format!("'{k}' must be a string"));
        let value = match k.as_str() {
            "text" if v.is_number() || v.is_boolean() => v.to_string().into(),
            "text" | "translate" | "keybind" | "fallback" | "insertion" => text()?,
            "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated" => {
                v.as_bool().or(v.as_i64().map(|n| n != 0)).ok_or(format!("'{k}' must be true or false"))?.into()
            }
            "color" => {
                let c = v.as_str().unwrap_or("");
                let hex = c.strip_prefix('#').is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
                if !hex && !Text::COLORS.contains(&c) {
                    return Err(format!("Unknown colour '{c}'"));
                }
                c.into()
            }
            "with" | "extra" => match list(v)? {
                l if l.is_empty() => continue,
                l => l.into(),
            },
            "type" => continue,
            "click_event" => {
                let (action, key) = match v["action"].as_str().unwrap_or("") {
                    a @ "open_url" => (a, "url"),
                    a @ ("run_command" | "suggest_command") => (a, "command"),
                    a @ "copy_to_clipboard" => (a, "value"),
                    a => return Err(format!("Unknown click action '{a}'")),
                };
                let value = v[key].as_str().ok_or(format!("Click action '{action}' needs '{key}'"))?;
                let valid_url = || value.starts_with("http") && value.parse::<ureq::http::Uri>().is_ok_and(|u| u.host().is_some());
                if key == "url" && !valid_url() {
                    return Err(format!("Invalid address '{value}'"));
                }
                serde_json::json!({ "action": action, key: value })
            }
            "hover_event" if v["action"] == "show_text" => {
                serde_json::json!({ "action": "show_text", "value": text_component(&v["value"])?.0 })
            }
            "hover_event" => return Err("Only 'show_text' is supported on hover".into()),
            k => return Err(format!("Unknown text property '{k}'")),
        };
        out.insert(k.clone(), value);
    }
    if !["text", "translate", "keybind"].iter().any(|k| out.contains_key(*k)) {
        return Err("A text needs 'text', 'translate' or 'keybind'".into());
    }
    Ok(Text(out.into()))
}

/// Every registry entry or, with `#`, the members of a tag.
fn entries(c: &mut Cursor, registry: &'static str, tags: bool) -> Parsed<Vec<u16>> {
    let start = *c;
    if tags && c.eat('#') {
        let name = c.id();
        return match gourd_data::tag(registry, name) {
            [] => start.fail(format!("Unknown tag '{name}'")),
            t => Ok(t.to_vec()),
        };
    }
    let name = c.id();
    match gourd_data::id_of(registry, name) {
        Some(i) => Ok(vec![i]),
        None => start.fail(format!("Unknown {} '{name}'", registry.rsplit('/').next().unwrap_or(registry).replace('_', " "))),
    }
}

fn item(c: &mut Cursor) -> Parsed<ItemStack> {
    use gourd_data::component;
    let start = *c;
    let id = entries(c, "item", false)?[0];
    if id == 0 {
        return start.fail("Air is not an item");
    }
    let mut item = ItemStack::new(id, 1);
    if c.eat('[') {
        c.pairs(']', |c, key| {
            let start = *c;
            let Some(id) = gourd_data::id_of("data_component_type", &key) else { return c.fail(format!("Unknown component '{key}'")) };
            let mut v = c.snbt(0)?;
            let check = |v: &Json| text_component(v).map(|t| t.0).or_else(|e| start.fail(e));
            match id {
                component::CUSTOM_NAME | component::ITEM_NAME => v = check(&v)?,
                component::LORE => v = v.as_array().into_iter().flatten().map(check).collect::<Parsed<Vec<_>>>()?.into(),
                _ => {}
            }
            match gourd_protocol::component::from_nbt(id, &Nbt::from_json(&v)) {
                Some(b) => item.set_component(id, Packet::raw().bytes(&b)),
                None => return start.fail(format!("Invalid value for '{key}'")),
            }
            Ok(())
        })?;
    }
    Ok(item)
}

fn block_filter(c: &mut Cursor) -> Parsed<BlockFilter> {
    let mut f = BlockFilter { blocks: entries(c, "block", true)?, props: vec![] };
    if c.eat('[') {
        c.pairs(']', |c, k| {
            f.props.push((k, c.plain().to_owned()));
            Ok(())
        })?;
    }
    Ok(f)
}

fn particle(c: &mut Cursor) -> Parsed<Vec<u8>> {
    let start = *c;
    let id = entries(c, "particle_type", false)?[0];
    let name = gourd_data::name_of("particle_type", id);
    let o = if c.peek() == Some('{') { c.snbt(0)? } else { Json::Null };
    let p = Packet::raw().varint(id as i32);
    let num = |v: &Json| v.as_f64().map(|n| n as f32);
    let rgb = |v: &Json| match v.as_array() {
        Some(a) if a.len() >= 3 => a.iter().take(3).map(num).collect::<Option<Vec<_>>>().map(|c| {
            let c = c.iter().fold(0u32, |x, c| x << 8 | (c.clamp(0.0, 1.0) * 255.0) as u32);
            (c | 0xFF000000) as i32
        }),
        _ => v.as_i64().map(|i| i as i32),
    };
    Ok(match name {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => {
            let b = &o["block_state"];
            let state = b.as_str().or(b["Name"].as_str()).and_then(gourd_data::parse_state);
            let Some(s) = state else { return start.fail(format!("Use {name}{{block_state:\"stone\"}}")) };
            p.varint(s as i32)
        }
        "dust" => {
            let Some(color) = rgb(&o["color"]) else { return start.fail("Use dust{color:[1.0,0.0,0.0],scale:1.0}") };
            p.i32(color).f32(num(&o["scale"]).unwrap_or(1.0).clamp(0.01, 4.0))
        }
        "entity_effect" | "tinted_leaves" | "flash" => {
            let Some(color) = rgb(&o["color"]) else { return start.fail(format!("Use {name}{{color:[1.0,0.0,0.0]}}")) };
            p.i32(color)
        }
        "geyser"
        | "geyser_base"
        | "geyser_poof"
        | "geyser_plume"
        | "dragon_breath"
        | "dust_color_transition"
        | "effect"
        | "sculk_charge"
        | "instant_effect"
        | "item"
        | "vibration"
        | "trail"
        | "current_down"
        | "bubble_column_up"
        | "shriek" => {
            return start.fail(format!("Particle '{name}' is not supported here"));
        }
        _ => p,
    }
    .buf)
}

impl Arg {
    /// The names usable in `<name:type>`. Numbers take a range: `int(1..64)`.
    pub fn from_spec(spec: &str) -> Arg {
        let (name, range) = spec.strip_suffix(')').and_then(|s| s.split_once('(')).unwrap_or((spec, ""));
        let (min, max) = range.split_once("..").unwrap_or((range, range));
        let entity = |single, players| Arg::Entity { single, players };
        match name {
            "word" => Arg::Word,
            "string" => Arg::Quoted,
            "text" => Arg::Text,
            "int" => Arg::Int(min.parse().ok(), max.parse().ok()),
            "float" => Arg::Float(min.parse().ok(), max.parse().ok()),
            "bool" => Arg::Bool,
            "time" => Arg::Time(min.parse().unwrap_or(0)),
            "entity" => entity(true, false),
            "entities" => entity(false, false),
            "player" => entity(true, true),
            "players" => entity(false, true),
            "profiles" => Arg::Profiles,
            "pos" => Arg::BlockPos,
            "vec3" => Arg::Vec3(true),
            "delta" => Arg::Vec3(false),
            "rotation" => Arg::Rotation,
            "block" => Arg::Block,
            "blocks" => Arg::BlockFilter,
            "item" => Arg::Item,
            "items" => Arg::ItemFilter,
            "component" => Arg::Component,
            "gamemode" => Arg::GameMode,
            "dimension" => Arg::Dimension,
            "id" => Arg::Id,
            "particle" => Arg::Particle,
            "enchantment" => Arg::Entry("enchantment"),
            "damage_type" => Arg::Entry("damage_type"),
            "entity_type" => Arg::Entry("entity_type"),
            "effects" => Arg::Entries("mob_effect"),
            _ => panic!("unknown argument type in command spec: {spec}"),
        }
    }

    /// Parser id and properties for the client.
    pub fn write(&self, p: Packet) -> Packet {
        fn range<T>(p: Packet, min: &Option<T>, max: &Option<T>, put: impl Fn(Packet, &T) -> Packet) -> Packet {
            let p = p.u8(min.is_some() as u8 | (max.is_some() as u8) << 1);
            min.iter().chain(max).fold(p, put)
        }
        let name = match self {
            Arg::Word => "word",
            Arg::Quoted => "quoted_string",
            Arg::Text => "greedy_string",
            Arg::Int(..) => "integer",
            Arg::Float(..) => "float",
            Arg::Bool => "bool",
            Arg::Time(_) => "time",
            Arg::Entity { .. } => "entity",
            Arg::Profiles => "game_profile",
            Arg::BlockPos => "block_pos",
            Arg::Vec3(_) => "vec3",
            Arg::Rotation => "rotation",
            Arg::Block => "block_state",
            Arg::BlockFilter => "block_predicate",
            Arg::Item => "item_stack",
            Arg::ItemFilter => "item_predicate",
            Arg::Component => "component",
            Arg::GameMode => "gamemode",
            Arg::Dimension => "dimension",
            Arg::Entry(_) => "resource",
            Arg::Entries(_) => "resource_or_tag",
            Arg::Id => "resource_location",
            Arg::Particle => "particle",
        };
        let p = p.varint(gourd_data::id_of("command_argument_type", name).unwrap_or(0) as i32);
        match self {
            Arg::Int(a, b) => range(p, a, b, |p, v| p.i32(*v)),
            Arg::Float(a, b) => range(p, a, b, |p, v| p.f32(*v)),
            Arg::Time(min) => p.u8(1).i32(*min),
            Arg::Entity { single, players } => p.u8(*single as u8 | (*players as u8) << 1),
            Arg::Vec3(center) => p.bool(*center),
            Arg::Entry(r) | Arg::Entries(r) => p.string(&format!("minecraft:{r}")),
            _ => p,
        }
    }

    pub fn parse(&self, c: &mut Cursor, level: i32) -> Parsed<Value> {
        let start = *c;
        if c.rest().is_empty() {
            return c.fail("Incomplete command");
        }
        Ok(match self {
            Arg::Word => Value::Str(c.word().to_owned()),
            Arg::Quoted => Value::Str(c.string()?),
            Arg::Text => {
                c.at = c.line.len();
                Value::Str(start.rest().to_owned())
            }
            Arg::Int(min, max) => {
                let n: i32 = c.number()?;
                match (min, max) {
                    (Some(m), _) if n < *m => return start.fail(format!("Must be at least {m}, found {n}")),
                    (_, Some(m)) if n > *m => return start.fail(format!("Must be at most {m}, found {n}")),
                    _ => Value::Int(n),
                }
            }
            Arg::Float(min, max) => {
                let n: f32 = c.number()?;
                match (min, max) {
                    (Some(m), _) if n < *m => return start.fail(format!("Must be at least {m}, found {n}")),
                    (_, Some(m)) if n > *m => return start.fail(format!("Must be at most {m}, found {n}")),
                    _ => Value::Float(n as f64),
                }
            }
            Arg::Bool => match c.word() {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => return start.fail("Expected true or false"),
            },
            Arg::Time(min) => {
                let n: f64 = c.number()?;
                let unit = match c.plain() {
                    "" | "t" => 1.0,
                    "s" => 20.0,
                    "d" => 24000.0,
                    _ => return start.fail("Expected a time such as 100, 5s or 1d"),
                };
                let ticks = (n * unit).round();
                if !(*min as f64..=i32::MAX as f64).contains(&ticks) {
                    return start.fail(format!("Must be at least {min}, found {ticks}"));
                }
                Value::Int(ticks as i32)
            }
            Arg::Entity { single, players } => Value::Select(Selector::parse(c, level, *single, *players)?),
            Arg::Profiles => Value::Select(Selector::parse(c, level, false, true)?),
            Arg::BlockPos => Value::Pos(Coord::three(c, false)?),
            Arg::Vec3(center) => Value::Pos(Coord::three(c, *center)?),
            Arg::Rotation => {
                let yaw = Coord::parse(c, false, false)?;
                c.expect(' ')?;
                Value::Rotation([yaw, Coord::parse(c, false, false)?])
            }
            Arg::Block => {
                let name = c.take_while(|c| c != ' ' && c != '[' && c != '{');
                if c.peek() == Some('[') {
                    c.take_while(|c| c != ']');
                    c.expect(']')?;
                }
                let text = &c.line[start.at..c.at];
                match gourd_data::parse_state(text) {
                    _ if c.peek() == Some('{') => return c.fail("Block data is not supported"),
                    Some(s) => Value::Block(s),
                    None if gourd_data::block_by_name(name).is_none() => return start.fail(format!("Unknown block '{name}'")),
                    None => return start.fail(format!("Block '{name}' has no such state")),
                }
            }
            Arg::BlockFilter => Value::BlockFilter(block_filter(c)?),
            Arg::Item => Value::Item(item(c)?),
            Arg::ItemFilter if c.eat('*') => Value::ItemFilter((0..gourd_data::registry("item").len() as u16).collect()),
            Arg::ItemFilter => Value::ItemFilter(entries(c, "item", true)?),
            Arg::Component => {
                let v = c.snbt(0)?;
                Value::Text(text_component(&v).or_else(|e| start.fail(e))?)
            }
            Arg::GameMode => match GameMode::parse(c.word()) {
                Some(m) => Value::GameMode(m),
                None => return start.fail("Expected survival, creative, adventure or spectator"),
            },
            Arg::Dimension => match Dim::from_name(c.id()) {
                Some(d) => Value::Dim(d),
                None => return start.fail("Unknown dimension"),
            },
            Arg::Entry(r) => Value::Entries(entries(c, r, false)?),
            Arg::Entries(r) => Value::Entries(entries(c, r, true)?),
            Arg::Id => match c.id() {
                "" => return start.fail("Expected a name"),
                n => Value::Str(n.to_owned()),
            },
            Arg::Particle => Value::Particle(particle(c)?),
        })
    }

    /// Completions, unfiltered.
    pub fn suggest(&self, s: &Server) -> Vec<String> {
        let ids = |r: &str| gourd_data::registry(r).iter().map(|n| format!("minecraft:{n}")).collect();
        match self {
            Arg::Bool => vec!["true".into(), "false".into()],
            Arg::Entity { .. } | Arg::Profiles => {
                let everyone = if matches!(self, Arg::Entity { players: false, .. }) {
                    &["@a", "@e", "@n", "@p", "@r", "@s"][..]
                } else {
                    &["@a", "@p", "@r", "@s"]
                };
                s.players.values().map(|p| p.profile.name.clone()).chain(everyone.iter().map(|s| s.to_string())).collect()
            }
            Arg::Block | Arg::BlockFilter => ids("block"),
            Arg::Item | Arg::ItemFilter => ids("item"),
            Arg::GameMode => GameMode::NAMES.map(Into::into).to_vec(),
            Arg::Dimension => Dim::ALL.map(|d| format!("minecraft:{}", d.name())).to_vec(),
            Arg::Entry(r) | Arg::Entries(r) => ids(r),
            Arg::Particle => ids("particle_type"),
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(a: Arg, text: &str) -> Parsed<Value> {
        let mut c = Cursor { line: text, at: 0 };
        let v = a.parse(&mut c, 4)?;
        if c.rest().is_empty() { Ok(v) } else { c.fail("trailing") }
    }
    #[test]
    fn items_and_components() {
        let Ok(Value::Item(i)) =
            parse(Arg::Item, r#"diamond_sword[damage=5, custom_name={text:"Bob's",color:red},enchantments={"minecraft:sharpness":3}]"#)
        else {
            panic!()
        };
        assert_eq!((i.name(), i.damage(), i.components.added.len()), ("diamond_sword", 5, 3));
        for bad in ["nope", "stone[", "stone[damage=x]", "stone[nope=1]", "stone[custom_name={color:red}]", "air"] {
            assert!(parse(Arg::Item, bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn texts() {
        let text = |t| match parse(Arg::Component, t) {
            Ok(Value::Text(t)) => Ok(t.0),
            Err(e) => Err(e.message),
            _ => unreachable!(),
        };
        let t = text(r##"["a ",{"text":"b","color":"#ff00ff","bold":true,"hover_event":{"action":"show_text","value":'x'}}, {text:c,italic:1b}]"##)
            .unwrap();
        assert_eq!(Text(t.clone()).to_plain(), "a bc");
        assert_eq!(t["extra"][1]["bold"], true);
        assert_eq!(text("hello").unwrap()["text"], "hello");
        for bad in
            ["{text:a,color:nope}", "{bold:true}", "[]", "{text:a", r#"{text:a,click_event:{action:open_url,url:"file:///x"}}"#, "{text:a,font:x}"]
        {
            assert!(text(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn numbers_blocks_times() {
        assert!(matches!(parse(Arg::from_spec("int(1..64)"), "64"), Ok(Value::Int(64))));
        assert!(parse(Arg::from_spec("int(1..64)"), "65").is_err() && parse(Arg::from_spec("int(1..)"), "0").is_err());
        assert!(matches!(parse(Arg::from_spec("time"), "1.5s"), Ok(Value::Int(30))));
        assert!(matches!(parse(Arg::Block, "minecraft:oak_log[axis=x]"), Ok(Value::Block(_))));
        assert_eq!(parse(Arg::Block, "oak_log[axis=q]").unwrap_err().message, "Block 'oak_log' has no such state");
        let Ok(Value::BlockFilter(f)) = parse(Arg::BlockFilter, "#logs[axis=y]") else { panic!() };
        assert!(f.matches(gourd_data::state::OAK_LOG) && !f.matches(gourd_data::state::STONE));
        assert!(parse(Arg::Particle, "dust{color:[1.0,0.0,0.0]}").is_ok() && parse(Arg::Particle, "dust").is_err());
        // cut inside a character must not panic
        assert!(parse(Arg::Item, "é").is_err() && parse(Arg::Quoted, "\"é\\").is_err());
    }
}
