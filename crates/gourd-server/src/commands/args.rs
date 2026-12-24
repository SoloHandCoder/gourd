//! Command arguments: what the client is told about them, how they are parsed and completed.
use super::select::{Coord, Range, Selector};
use crate::player::GameMode;
use crate::server::Server;
use crate::world::World;
use gourd_data::State;
use gourd_protocol::{ItemStack, Nbt, Packet, Text};
use gourd_world::{BlockPos, Dim};
use serde_json::{Map, Value as Json};

/// What an argument accepts. [`Arg::from_spec`] lists the names used in command specs.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Word,
    /// A word or a quoted string.
    Quoted,
    /// Everything up to the end of the line.
    Text,
    /// The same, with selectors that become names, see [`super::Ctx::message`].
    Message,
    Int(Option<i32>, Option<i32>),
    Float(Option<f32>, Option<f32>),
    Double(Option<f64>, Option<f64>),
    Bool,
    /// Ticks, with an optional `s` or `d` unit.
    Time(Option<i32>),
    Entity {
        single: bool,
        players: bool,
    },
    /// Accounts, online or not.
    Profiles,
    BlockPos,
    /// Whether whole numbers mean the middle of a block.
    Vec3(bool),
    Vec2,
    Column,
    Rotation,
    Block,
    /// A block, partial state or `#tag` to match against.
    BlockFilter,
    Item,
    ItemFilter,
    Component,
    Style,
    GameMode,
    Dimension,
    /// An entry of a registry.
    Entry(&'static str),
    /// An entry or `#tag` of a registry.
    Entries(&'static str),
    Id,
    /// One of the names in `gourd_data::NAMES`, which clients don't know: parser, registry, whether tags are allowed.
    Named(&'static str, &'static str, bool),
    /// Name of a function, or `#tag`.
    Function,
    Particle,
    Nbt,
    /// Any NBT value, not only compounds.
    Tag,
    Path,
    Uuid,
    Objective,
    Criteria,
    DisplaySlot,
    /// Whether several are allowed.
    Holders(bool),
    Operation,
    Team,
    TeamColor,
    HexColor,
    Slot,
    Swizzle,
    Anchor,
    IntRange,
    FloatRange,
    /// Something of a data pack, by name or written out: parser and context.
    Inline(&'static str, &'static str),
    /// One of a few words that has a parser of its own.
    Choice(&'static str, &'static [&'static str]),
}
const HEIGHTMAPS: &[&str] = &["world_surface", "ocean_floor", "motion_blocking", "motion_blocking_no_leaves"];
const TURNS: &[&str] = &["none", "clockwise_90", "180", "counterclockwise_90"];
const MIRRORS: &[&str] = &["none", "left_right", "front_back"];
pub(super) const SWINGS: &[&str] = &["none", "whack", "stab"];
const OPERATIONS: [&str; 9] = ["=", "+=", "-=", "*=", "/=", "%=", "<", ">", "><"];

/// A parsed argument.
#[derive(Clone, Debug)]
pub enum Value {
    Str(String),
    Int(i32),
    Float(f64),
    Bool(bool),
    Select(Selector),
    Holders(Holders),
    Pos([Coord; 3]),
    Pos2([Coord; 2]),
    Block(State, Option<Nbt>),
    BlockFilter(BlockFilter),
    Item(ItemStack),
    ItemFilter(ItemFilter),
    Text(Text),
    GameMode(GameMode),
    Dim(Dim),
    Entries(Vec<u16>),
    /// Particle type and options in wire form.
    Particle(Vec<u8>),
    Nbt(Nbt),
    Path(super::nbt::Path),
    Range(Range),
    /// Name in a data pack, or the thing itself.
    Json(Json),
}

/// Who has scores: `Steve`, `#counter`, `@a` or `*` for everyone known.
#[derive(Clone, Debug)]
pub enum Holders {
    Everyone,
    Name(String),
    Select(Selector),
}

#[derive(Clone, Debug, Default)]
pub struct BlockFilter {
    blocks: Vec<u16>,
    props: Vec<(String, String)>,
    nbt: Option<Nbt>,
}
impl BlockFilter {
    pub fn matches(&self, s: State) -> bool {
        self.blocks.contains(&gourd_data::info(s).block) && self.props.iter().all(|(k, v)| gourd_data::prop(s, k) == Some(v))
    }
    /// Also looks at the block entity.
    pub fn matches_at(&self, w: &World, p: BlockPos) -> bool {
        let entity = |n: &Nbt| w.chunk_at(p).and_then(|c| c.block_entities.get(&p)).is_some_and(|b| super::nbt::matches(n, &b.to_nbt(p)));
        self.matches(w.get(p)) && self.nbt.as_ref().is_none_or(entity)
    }
}

/// `#logs`, `*[damage=3]`, `stick[!custom_name,count~{min:2}|damage]`
#[derive(Clone, Debug)]
pub struct ItemFilter {
    /// Everything if missing.
    items: Option<Vec<u16>>,
    /// All of the lists must hold, of each at least one test. (wanted result, test)
    tests: Vec<Vec<(bool, ItemTest)>>,
}
#[derive(Clone, Debug)]
enum ItemTest {
    Has(u16),
    Is(u16, Nbt),
    Count(Json),
    /// A predicate type and its value.
    Like(String, Json),
}
impl ItemFilter {
    pub fn matches(&self, i: &ItemStack) -> bool {
        use crate::components::ItemExt;
        let holds = |t: &ItemTest| match t {
            ItemTest::Has(c) => i.has(*c),
            ItemTest::Is(c, v) => i.data(*c).is_some_and(|d| super::nbt::same(&d, v)),
            ItemTest::Count(r) => crate::predicate::in_range(r, i.count as f64),
            ItemTest::Like(kind, v) => crate::predicate::component(kind, v, i),
        };
        !i.is_empty()
            && self.items.as_ref().is_none_or(|l| l.contains(&i.id))
            && self.tests.iter().all(|any| any.iter().any(|(want, t)| holds(t) == *want))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParseError {
    pub message: Text,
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
        if self.eat(c) { Ok(()) } else { self.fail(tr!("parsing.expected", c.to_string())) }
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
        start.fail(tr!("parsing.quote.expected.end"))
    }
    pub fn number<T: std::str::FromStr>(&mut self) -> Parsed<T> {
        let start = *self;
        let text = self.take_while(|c| c.is_ascii_digit() || c == '-' || c == '.');
        let kind = match std::any::type_name::<T>() {
            "i32" => "int",
            "i64" => "long",
            "f32" => "float",
            _ => "double",
        };
        text.parse().or_else(|_| match text {
            "" => start.fail(tr!(&format!("parsing.{kind}.expected"))),
            _ => start.fail(tr!(&format!("parsing.{kind}.invalid"), text)),
        })
    }
    /// A number within limits.
    fn limited<T: std::str::FromStr + PartialOrd + std::fmt::Display + Copy>(&mut self, name: &str, min: Option<T>, max: Option<T>) -> Parsed<T> {
        let start = *self;
        let n: T = self.number()?;
        match (min, max) {
            (Some(m), _) if n < m => start.fail(tr!(&format!("argument.{name}.low"), m.to_string(), n.to_string())),
            (_, Some(m)) if n > m => start.fail(tr!(&format!("argument.{name}.big"), m.to_string(), n.to_string())),
            _ => Ok(n),
        }
    }
    pub fn fail<T>(&self, message: impl Into<Text>) -> Parsed<T> {
        Err(ParseError { message: message.into(), at: self.at })
    }
    /// `key=value,...` up to the closing bracket, or `key:value,...` up to a brace; the opening one is already read.
    pub fn pairs(&mut self, close: char, mut f: impl FnMut(&mut Self, String) -> Parsed<()>) -> Parsed<()> {
        let sign = if close == '}' { ':' } else { '=' };
        self.skip_spaces();
        while !self.eat(close) {
            let key = if sign == ':' || self.peek() == Some('"') { self.string()? } else { self.id().to_owned() };
            if key.is_empty() {
                return self.fail(tr!("argument.nbt.expected.key"));
            }
            self.skip_spaces();
            if !self.eat(sign) {
                return self.fail(tr!("parsing.expected", sign.to_string()));
            }
            self.skip_spaces();
            f(self, key)?;
            self.skip_spaces();
            if !self.eat(',') && self.peek() != Some(close) {
                return self.fail(tr!("parsing.expected", close.to_string()));
            }
            self.skip_spaces();
        }
        Ok(())
    }
    /// Text form of NBT, which includes JSON.
    pub fn snbt(&mut self) -> Parsed<Json> {
        Ok(self.nbt(0)?.to_json())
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
            "text" | "translate" | "keybind" | "fallback" | "insertion" | "font" | "selector" | "nbt" | "block" | "entity" | "storage" | "sprite"
            | "atlas" => text()?,
            "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated" | "interpret" | "plain" | "hat" => {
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
            "separator" => text_component(v)?.0,
            "score" if v["name"].is_string() && v["objective"].is_string() => v.clone(),
            "player" if v.is_string() || v.is_object() => v.clone(),
            "shadow_color" if v.is_i64() || v.as_array().is_some_and(|a| a.len() == 4 && a.iter().all(Json::is_number)) => v.clone(),
            "type" => continue,
            "click_event" => {
                let (action, key) = match v["action"].as_str().unwrap_or("") {
                    a @ "open_url" => (a, "url"),
                    a @ ("run_command" | "suggest_command") => (a, "command"),
                    a @ "copy_to_clipboard" => (a, "value"),
                    a @ "change_page" if v["page"].as_i64().is_some_and(|p| p > 0) => {
                        out.insert(k.clone(), serde_json::json!({ "action": a, "page": v["page"] }));
                        continue;
                    }
                    a @ "show_dialog" if !v["dialog"].is_null() => {
                        out.insert(k.clone(), serde_json::json!({ "action": a, "dialog": v["dialog"] }));
                        continue;
                    }
                    a @ "custom" => {
                        let mut o = v.clone();
                        o["id"] = v["id"].as_str().ok_or("Click action 'custom' needs 'id'")?.into();
                        o["action"] = a.into();
                        out.insert(k.clone(), o);
                        continue;
                    }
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
            "hover_event" if v["action"] == "show_item" => {
                let id = v["id"].as_str().map(gourd_data::strip_ns).filter(|i| gourd_data::id_of("item", i).is_some()).ok_or("Unknown item")?;
                let count = v["count"].as_i64().unwrap_or(1).clamp(1, 99);
                let mut o = serde_json::json!({ "action": "show_item", "id": id, "count": count });
                v.get("components").filter(|c| c.is_object()).into_iter().for_each(|c| o["components"] = c.clone());
                o
            }
            "hover_event" if v["action"] == "show_entity" => {
                let id =
                    v["id"].as_str().map(gourd_data::strip_ns).filter(|i| gourd_data::id_of("entity_type", i).is_some()).ok_or("Unknown entity")?;
                let uuid = v["uuid"].as_str().and_then(|u| uuid::Uuid::parse_str(u).ok());
                let uuid = uuid.or(Nbt::from_json(&v["uuid"]).as_uuid()).ok_or("'uuid' is missing or wrong")?;
                let mut o = serde_json::json!({ "action": "show_entity", "id": id, "uuid": uuid.to_string() });
                if let Some(name) = v.get("name") {
                    o["name"] = text_component(name)?.0;
                }
                o
            }
            "hover_event" => return Err("Unknown hover action".into()),
            k => return Err(format!("Unknown text property '{k}'")),
        };
        out.insert(k.clone(), value);
    }
    if !["text", "translate", "keybind", "selector", "score", "nbt", "sprite", "player"].iter().any(|k| out.contains_key(*k)) {
        return Err("A text needs one of text, translate, keybind, selector, score, nbt, sprite and player".into());
    }
    Ok(Text(out.into()))
}

/// Every registry entry or, with `#`, the members of a tag.
fn entries(c: &mut Cursor, registry: &'static str, tags: bool) -> Parsed<Vec<u16>> {
    let start = *c;
    let full = |n: &str| format!("minecraft:{n}");
    if tags && c.eat('#') {
        let name = c.id();
        return match (gourd_data::tag(registry, name), registry) {
            ([], "item") => start.fail(tr!("arguments.item.tag.unknown", full(name))),
            ([], "block") => start.fail(tr!("arguments.block.tag.unknown", full(name))),
            ([], _) => start.fail(tr!("argument.resource_tag.not_found", full(name), full(registry))),
            (t, _) => Ok(t.to_vec()),
        };
    }
    let name = c.id();
    match (gourd_data::id_of(registry, name), registry) {
        (Some(i), _) => Ok(vec![i]),
        (_, "item") => start.fail(tr!("argument.item.id.invalid", full(name))),
        (_, "block") => start.fail(tr!("argument.block.id.invalid", full(name))),
        _ => start.fail(tr!("argument.resource.not_found", full(name), full(registry))),
    }
}

fn item(c: &mut Cursor) -> Parsed<ItemStack> {
    use gourd_data::component;
    let start = *c;
    let id = entries(c, "item", false)?[0];
    if id == 0 {
        return start.fail(tr!("argument.item.id.invalid", "minecraft:air"));
    }
    let mut item = ItemStack::new(id, 1);
    if c.eat('[') {
        c.skip_spaces();
        while !c.eat(']') {
            let start = *c;
            let remove = c.eat('!');
            let key = c.id();
            let Some(id) = gourd_data::id_of("data_component_type", key) else {
                return start.fail(tr!("arguments.item.component.unknown", format!("minecraft:{key}")));
            };
            if item.component(id).is_some() || item.components.removed.contains(&id) {
                return start.fail(tr!("arguments.item.component.repeated", format!("minecraft:{key}")));
            }
            if remove {
                item.components.removed.push(id);
            } else {
                c.skip_spaces();
                c.expect('=')?;
                let mut v = c.nbt(0)?;
                let bad =
                    |why: String| ParseError { message: tr!("arguments.item.component.malformed", format!("minecraft:{key}"), why), at: start.at };
                let check = |v: &Nbt| text_component(&v.to_json()).map(|t| t.to_nbt()).map_err(bad);
                match id {
                    component::CUSTOM_NAME | component::ITEM_NAME => v = check(&v)?,
                    component::LORE => v = v.as_list().iter().map(check).collect::<Parsed<Vec<_>>>()?.into(),
                    _ => {}
                }
                match gourd_protocol::component::from_nbt(id, &v) {
                    Some(b) => item.set_component(id, Packet::raw().bytes(&b)),
                    None => return Err(bad(super::nbt::text(&v))),
                }
            }
            c.skip_spaces();
            if !c.eat(',') && c.peek() != Some(']') {
                return c.fail(tr!("parsing.expected", "]"));
            }
            c.skip_spaces();
        }
    }
    Ok(item)
}
fn item_filter(c: &mut Cursor) -> Parsed<ItemFilter> {
    let items = if c.eat('*') { None } else { Some(entries(c, "item", true)?) };
    let mut tests = vec![];
    if c.eat('[') {
        c.skip_spaces();
        while !c.eat(']') {
            let mut any = vec![];
            loop {
                c.skip_spaces();
                let want = !c.eat('!');
                c.skip_spaces();
                let start = *c;
                let key = c.id();
                c.skip_spaces();
                let id = gourd_data::id_of("data_component_type", key);
                let unknown = |kind: &str| start.fail(tr!(&format!("arguments.item.{kind}.unknown"), format!("minecraft:{key}")));
                let test = if c.eat('=') {
                    match (c.nbt(0)?, id) {
                        (v, _) if key == "count" => ItemTest::Count(v.to_json()),
                        (_, None) => return unknown("component"),
                        // through the wire form, so that both sides are written the same way
                        (v, Some(id)) => match gourd_protocol::component::from_nbt(id, &v).and_then(|b| gourd_protocol::component::to_nbt(id, &b)) {
                            Some(v) => ItemTest::Is(id, v),
                            None => return start.fail(tr!("arguments.item.component.malformed", format!("minecraft:{key}"), super::nbt::text(&v))),
                        },
                    }
                } else if c.eat('~') {
                    let v = c.snbt()?;
                    match key {
                        "count" => ItemTest::Count(v),
                        k if gourd_data::id_of("data_component_predicate_type", k).is_some() => ItemTest::Like(k.into(), v),
                        _ => match id {
                            Some(id) => ItemTest::Has(id),
                            None => return unknown("predicate"),
                        },
                    }
                } else {
                    match id {
                        Some(id) => ItemTest::Has(id),
                        None if key == "count" => ItemTest::Count(Json::Null),
                        None => return unknown("component"),
                    }
                };
                any.push((want, test));
                c.skip_spaces();
                if !c.eat('|') {
                    break;
                }
            }
            tests.push(any);
            if !c.eat(',') && c.peek() != Some(']') {
                return c.fail(tr!("parsing.expected", "]"));
            }
            c.skip_spaces();
        }
    }
    Ok(ItemFilter { items, tests })
}

/// Checks properties like `[axis=x]` of a block.
fn properties(c: &mut Cursor, block: Option<&'static gourd_data::Block>) -> Parsed<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = vec![];
    if !c.eat('[') {
        return Ok(out);
    }
    let name = block.map_or(String::new(), |b| format!("minecraft:{}", b.name));
    c.skip_spaces();
    while !c.eat(']') {
        let start = *c;
        let key = c.string()?;
        let known = block.map(|b| b.props.iter().find(|p| p.name == key));
        if known.is_some_and(|k| k.is_none()) {
            return start.fail(tr!("argument.block.property.unknown", name, key));
        }
        if out.iter().any(|o| o.0 == key) {
            return start.fail(tr!("argument.block.property.duplicate", key, name));
        }
        c.skip_spaces();
        if !c.eat('=') {
            return c.fail(tr!("argument.block.property.novalue", key, name));
        }
        c.skip_spaces();
        let start = *c;
        let value = c.string()?;
        if known.flatten().is_some_and(|p| !p.values.contains(&value.as_str())) {
            return start.fail(tr!("argument.block.property.invalid", name, value, key));
        }
        out.push((key, value));
        c.skip_spaces();
        if !c.eat(',') && c.peek() != Some(']') {
            return c.fail(tr!("argument.block.property.unclosed"));
        }
        c.skip_spaces();
    }
    Ok(out)
}
fn block_filter(c: &mut Cursor) -> Parsed<BlockFilter> {
    let tag = c.peek() == Some('#');
    let blocks = entries(c, "block", true)?;
    let props = properties(c, (!tag).then(|| gourd_data::block(blocks[0])))?;
    let nbt = if c.peek() == Some('{') { Some(c.compound()?) } else { None };
    Ok(BlockFilter { blocks, props, nbt })
}
fn block(c: &mut Cursor) -> Parsed<(State, Option<Nbt>)> {
    if c.peek() == Some('#') {
        return c.fail(tr!("argument.block.tag.disallowed"));
    }
    let block = gourd_data::block(entries(c, "block", false)?[0]);
    let state = properties(c, Some(block))?.iter().fold(block.default, |s, (k, v)| gourd_data::with(s, k, v));
    let nbt = if c.peek() == Some('{') { Some(c.compound()?) } else { None };
    Ok((state, nbt))
}

/// Slot numbers of a name like `hotbar.3` or `container.*`, as vanilla counts them.
pub fn slots(name: &str) -> Option<Vec<i32>> {
    const GROUPS: [(&str, i32, i32); 7] = [
        ("container.", 0, 54),
        ("hotbar.", 0, 9),
        ("inventory.", 9, 27),
        ("enderchest.", 200, 27),
        ("mob.inventory.", 300, 8),
        ("horse.", 500, 15),
        ("player.crafting.", 500, 4),
    ];
    Some(match name {
        "contents" => vec![0],
        "weapon" | "weapon.mainhand" => vec![98],
        "weapon.offhand" => vec![99],
        "weapon.*" => vec![98, 99],
        "armor.feet" => vec![100],
        "armor.legs" => vec![101],
        "armor.chest" => vec![102],
        "armor.head" => vec![103],
        "armor.body" => vec![105],
        "armor.*" => vec![103, 102, 101, 100, 105],
        "saddle" => vec![106],
        "horse.chest" | "player.cursor" => vec![499],
        _ => {
            let (rest, start, size) = GROUPS.iter().find_map(|(p, start, size)| Some((name.strip_prefix(p)?, *start, *size)))?;
            match rest {
                "*" => (start..start + size).collect(),
                n => vec![start + n.parse::<i32>().ok().filter(|i| (0..size).contains(i) && n == i.to_string())?],
            }
        }
    })
}
fn slot_names(ranges: bool) -> Vec<String> {
    let groups =
        [("container.", 54), ("hotbar.", 9), ("inventory.", 27), ("enderchest.", 27), ("mob.inventory.", 8), ("horse.", 15), ("player.crafting.", 4)];
    let single =
        ["contents", "weapon", "weapon.mainhand", "weapon.offhand", "armor.head", "armor.chest", "armor.legs", "armor.feet", "armor.body", "saddle"];
    let mut out: Vec<String> = single.iter().chain(&["horse.chest", "player.cursor"]).map(|s| s.to_string()).collect();
    out.extend(groups.iter().flat_map(|(p, n)| (0..*n).map(move |i| format!("{p}{i}"))));
    if ranges {
        out.extend(groups.iter().map(|g| format!("{}*", g.0)).chain(["weapon.*".into(), "armor.*".into()]));
    }
    out
}

/// Whether something counts scores for a criterion with this name.
pub fn is_criterion(name: &str) -> bool {
    if crate::scoreboard::CRITERIA.iter().any(|c| c.0 == name) {
        return true;
    }
    if let Some(color) = name.strip_prefix("teamkill.").or(name.strip_prefix("killedByTeam.")) {
        return Text::COLORS.contains(&color);
    }
    let plain = |t: &str| t.strip_prefix("minecraft.").unwrap_or(t).to_owned();
    let Some((kind, what)) = name.split_once(':') else { return false };
    let registry = match plain(kind).as_str() {
        "mined" => "block",
        "crafted" | "used" | "broken" | "picked_up" | "dropped" => "item",
        "killed" | "killed_by" => "entity_type",
        "custom" => "custom_stat",
        _ => return false,
    };
    gourd_data::id_of(registry, &plain(what)).is_some()
}
pub fn criteria() -> Vec<String> {
    let mut out: Vec<String> = crate::scoreboard::CRITERIA.iter().map(|c| c.0.to_owned()).collect();
    out.extend(Text::COLORS.iter().flat_map(|c| [format!("teamkill.{c}"), format!("killedByTeam.{c}")]));
    let stats = [("mined", "block"), ("crafted", "item"), ("used", "item"), ("broken", "item"), ("picked_up", "item"), ("dropped", "item")];
    let all = stats.into_iter().chain([("killed", "entity_type"), ("killed_by", "entity_type"), ("custom", "custom_stat")]);
    out.extend(all.flat_map(|(kind, r)| gourd_data::registry(r).iter().map(move |n| format!("minecraft.{kind}:minecraft.{n}"))));
    out
}

fn particle(c: &mut Cursor) -> Parsed<Vec<u8>> {
    let start = *c;
    let id = entries(c, "particle_type", false)?[0];
    let options = if c.peek() == Some('{') { c.nbt(0)? } else { Nbt::Compound(vec![]) };
    let name = gourd_data::name_of("particle_type", id);
    match particle_options(name, &options, Packet::raw().varint(id as i32)) {
        Some(p) => Ok(p.buf),
        None => start.fail(tr!("argument.nbt.expected.key").append(format!(" ({name})").into())),
    }
}
/// `None` if something is missing or wrong.
fn particle_options(name: &str, o: &Nbt, p: Packet) -> Option<Packet> {
    let float = |k: &str| o.f64(k).map(|v| v as f32);
    let int = |k: &str| o.i64(k).map(|v| v as i32);
    let color = |k: &str, parts: usize| match o.get(k)? {
        Nbt::List(l) => {
            let l: Vec<f64> = l.iter().filter_map(Nbt::as_f64).collect();
            let rgb = l.get(..3)?.iter().fold(0u32, |x, v| x << 8 | (v.clamp(0.0, 1.0) * 255.0) as u32);
            let alpha = if parts == 4 { l.get(3).map_or(255, |a| (a.clamp(0.0, 1.0) * 255.0) as u32) } else { 255 };
            Some((alpha << 24 | rgb) as i32)
        }
        n => n.as_i64().map(|i| i as i32),
    };
    let scale = || float("scale").unwrap_or(1.0).clamp(0.01, 4.0);
    Some(match name {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => p.varint(state(o.get("block_state")?)? as i32),
        "dust" => p.i32(color("color", 3)?).f32(scale()),
        "dust_color_transition" => p.i32(color("from_color", 3)?).i32(color("to_color", 3)?).f32(scale()),
        "entity_effect" | "tinted_leaves" | "flash" => p.i32(color("color", 4)?),
        "effect" | "instant_effect" => p.i32(color("color", 3).unwrap_or(-1)).f32(float("power").unwrap_or(1.0)),
        "dragon_breath" => p.f32(float("power").unwrap_or(1.0)),
        "geyser" | "geyser_plume" => p.i32(int("water_blocks").filter(|n| *n > 0)?),
        "geyser_base" | "geyser_poof" => p.i32(int("water_blocks").filter(|n| *n > 0)?).f32(float("burst_impulse_base")?),
        "sculk_charge" => p.f32(float("roll")?),
        "shriek" => p.varint(int("delay")?),
        "current_down" => p.f32(float("radius").filter(|r| *r >= 0.0)?),
        "bubble_column_up" => p.f32(float("pop_chance").unwrap_or(0.0).clamp(0.0, 1.0)),
        "item" => match ItemStack::from_nbt(o.get("item")?) {
            i if i.is_empty() => return None,
            i => p.item_template(&i),
        },
        "vibration" => {
            let to = o.get("destination").filter(|d| d.str("type").map(gourd_data::strip_ns) == Some("block"))?;
            let kind = gourd_data::id_of("position_source_type", "block")?;
            p.varint(kind as i32).pos(super::data::block_pos(to.get("pos")?)?).varint(int("arrival_in_ticks")?)
        }
        "trail" => {
            let to: Vec<f64> = o.get("target")?.as_list().iter().filter_map(Nbt::as_f64).collect();
            let p = p.f64(*to.first()?).f64(*to.get(1)?).f64(*to.get(2)?);
            p.i32(color("color", 3)?).varint(int("duration").filter(|d| *d > 0)?)
        }
        _ => p,
    })
}
/// A block state as a word or `{Name:...,Properties:{...}}`.
pub fn state(n: &Nbt) -> Option<State> {
    if let Some(s) = n.as_str() {
        return gourd_data::parse_state(s);
    }
    let block = gourd_data::block_by_name(gourd_data::strip_ns(n.str("id").or(n.str("Name")).or(n.str("name"))?))?;
    let Some(Nbt::Compound(props)) = n.get("Properties").or(n.get("properties")) else { return Some(block.default) };
    Some(props.iter().filter_map(|(k, v)| Some((k, v.as_str()?))).fold(block.default, |s, (k, v)| gourd_data::with(s, k, v)))
}

fn provider(context: &str) -> &'static str {
    match context {
        "entity" => "command_compute_entity",
        "position" => "command_compute_position",
        _ => "command_compute_default",
    }
}

impl Arg {
    /// The names usable in `<name:type>`. Numbers take a range: `int(1..64)`.
    pub fn from_spec(spec: &str) -> Arg {
        let (name, range) = spec.strip_suffix(')').and_then(|s| s.split_once('(')).unwrap_or((spec, ""));
        let (min, max) = range.split_once("..").unwrap_or((range, range));
        let entity = |single, players| Arg::Entity { single, players };
        match name {
            "word" => Arg::Word,
            "string" | "quoted" => Arg::Quoted,
            "text" => Arg::Text,
            "message" => Arg::Message,
            "int" => Arg::Int(min.parse().ok(), max.parse().ok()),
            "float" => Arg::Float(min.parse().ok(), max.parse().ok()),
            "bool" => Arg::Bool,
            "double" => Arg::Double(min.parse().ok(), max.parse().ok()),
            "time" if range.is_empty() => Arg::Time(Some(0)),
            "time" => Arg::Time(min.parse().ok()),
            "entity" => entity(true, false),
            "entities" => entity(false, false),
            "player" => entity(true, true),
            "players" => entity(false, true),
            "profiles" => Arg::Profiles,
            "pos" => Arg::BlockPos,
            "vec3" => Arg::Vec3(true),
            "delta" => Arg::Vec3(false),
            "vec2" => Arg::Vec2,
            "column" => Arg::Column,
            "rotation" => Arg::Rotation,
            "block" => Arg::Block,
            "blocks" => Arg::BlockFilter,
            "item" => Arg::Item,
            "items" => Arg::ItemFilter,
            "component" => Arg::Component,
            "style" => Arg::Style,
            "gamemode" => Arg::GameMode,
            "dimension" => Arg::Dimension,
            "id" => Arg::Id,
            "function" => Arg::Function,
            "nbt" => Arg::Nbt,
            "tag" => Arg::Tag,
            "path" => Arg::Path,
            "uuid" => Arg::Uuid,
            "objective" => Arg::Objective,
            "criteria" => Arg::Criteria,
            "display_slot" => Arg::DisplaySlot,
            "holder" => Arg::Holders(false),
            "holders" => Arg::Holders(true),
            "operation" => Arg::Operation,
            "team" => Arg::Team,
            "team_color" => Arg::TeamColor,
            "hex_color" => Arg::HexColor,
            "slot" => Arg::Slot,
            "slots" => Arg::Inline("slot_source", "command_slot_source"),
            "swizzle" => Arg::Swizzle,
            "anchor" => Arg::Anchor,
            "int_range" => Arg::IntRange,
            "float_range" => Arg::FloatRange,
            "loot_table" => Arg::Inline("loot_table", if range == "fishing" { "fishing" } else { "chest" }),
            "modifier" => Arg::Inline("loot_modifier", "command_modifier"),
            "predicate" => Arg::Inline("loot_predicate", "command_predicate"),
            "int_provider" => Arg::Inline("context_int_provider", provider(range)),
            "float_provider" => Arg::Inline("context_float_provider", provider(range)),
            "dialog" => Arg::Inline("dialog", ""),
            "structure" => Arg::Named("resource", "structure", false),
            "structures" => Arg::Named("resource_or_tag", "structure", true),
            "pool" => Arg::Named("resource", "template_pool", false),
            "feature" => Arg::Inline("feature", ""),
            "heightmap" => Arg::Choice("heightmap", HEIGHTMAPS),
            "turn" => Arg::Choice("template_rotation", TURNS),
            "mirror" => Arg::Choice("template_mirror", MIRRORS),
            "swing" => Arg::Choice("swing_animation", SWINGS),
            "clock" => Arg::Entry("world_clock"),
            "timeline" => Arg::Entry("timeline"),
            "attribute" => Arg::Entry("attribute"),
            "biome" => Arg::Entry("worldgen/biome"),
            "biomes" => Arg::Entries("worldgen/biome"),
            "pois" => Arg::Entries("point_of_interest_type"),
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
            Arg::Message => "message",
            Arg::Int(..) => "integer",
            Arg::Float(..) => "float",
            Arg::Double(..) => "double",
            Arg::Bool => "bool",
            Arg::Time(_) => "time",
            Arg::Entity { .. } => "entity",
            Arg::Profiles => "game_profile",
            Arg::BlockPos => "block_pos",
            Arg::Vec3(_) => "vec3",
            Arg::Vec2 => "vec2",
            Arg::Column => "column_pos",
            Arg::Rotation => "rotation",
            Arg::Block => "block_state",
            Arg::BlockFilter => "block_predicate",
            Arg::Item => "item_stack",
            Arg::ItemFilter => "item_predicate",
            Arg::Component => "component",
            Arg::Style => "style",
            Arg::GameMode => "gamemode",
            Arg::Dimension => "dimension",
            Arg::Entry(_) => "resource",
            Arg::Entries(_) => "resource_or_tag",
            Arg::Id => "resource_location",
            Arg::Named(name, ..) => name,
            Arg::Function => "function",
            Arg::Nbt => "nbt_compound_tag",
            Arg::Tag => "nbt_tag",
            Arg::Path => "nbt_path",
            Arg::Uuid => "uuid",
            Arg::Objective => "objective",
            Arg::Criteria => "objective_criteria",
            Arg::DisplaySlot => "scoreboard_slot",
            Arg::Holders(_) => "score_holder",
            Arg::Operation => "operation",
            Arg::Team => "team",
            Arg::TeamColor => "team_color",
            Arg::HexColor => "hex_color",
            Arg::Slot => "item_slot",
            Arg::Swizzle => "swizzle",
            Arg::Anchor => "entity_anchor",
            Arg::IntRange => "int_range",
            Arg::FloatRange => "float_range",
            Arg::Inline(name, _) | Arg::Choice(name, _) => name,
            Arg::Particle => "particle",
        };
        let p = p.varint(gourd_data::id_of("command_argument_type", name).unwrap_or(0) as i32);
        match self {
            Arg::Int(a, b) => range(p, a, b, |p, v| p.i32(*v)),
            Arg::Float(a, b) => range(p, a, b, |p, v| p.f32(*v)),
            Arg::Double(a, b) => range(p, a, b, |p, v| p.f64(*v)),
            Arg::Time(min) => range(p, min, &None, |p, v| p.i32(*v)),
            Arg::Holders(many) => p.bool(*many),
            Arg::Inline(_, context) if !context.is_empty() => p.varint(gourd_data::id_of("context_key_set", context).unwrap_or(0) as i32),
            Arg::Entity { single, players } => p.u8(*single as u8 | (*players as u8) << 1),
            Arg::Vec3(center) => p.bool(*center),
            Arg::Vec2 => p.bool(true),
            Arg::Named(_, r, _) => p.string(&format!("minecraft:worldgen/{r}")),
            Arg::Entry(r) | Arg::Entries(r) => p.string(&format!("minecraft:{r}")),
            _ => p,
        }
    }

    pub fn parse(&self, c: &mut Cursor, level: i32) -> Parsed<Value> {
        let start = *c;
        if c.rest().is_empty() {
            return c.fail(tr!("command.unknown.command"));
        }
        Ok(match self {
            Arg::Word => Value::Str(c.word().to_owned()),
            Arg::Quoted => Value::Str(c.string()?),
            Arg::Text | Arg::Message => {
                c.at = c.line.len();
                Value::Str(start.rest().to_owned())
            }
            Arg::Int(min, max) => Value::Int(c.limited("integer", *min, *max)?),
            Arg::Float(min, max) => Value::Float(c.limited("float", *min, *max)? as f64),
            Arg::Double(min, max) => Value::Float(c.limited("double", *min, *max)?),
            Arg::Bool => match c.word() {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                w => return start.fail(tr!("parsing.bool.invalid", w)),
            },
            Arg::Time(min) => {
                let n: f64 = c.number::<f32>()? as f64;
                let unit = match c.plain() {
                    "" | "t" => 1.0,
                    "s" => 20.0,
                    "d" => 24000.0,
                    _ => return start.fail(tr!("argument.time.invalid_unit")),
                };
                let ticks = (n * unit).round() as i32;
                match min {
                    Some(m) if ticks < *m => return start.fail(tr!("argument.time.tick_count_too_low", *m, ticks)),
                    _ => Value::Int(ticks),
                }
            }
            Arg::Entity { single, players } => Value::Select(Selector::parse(c, level, *single, *players)?),
            Arg::Profiles => Value::Select(Selector::parse(c, level, false, true)?),
            Arg::Holders(many) => Value::Holders(match c.peek() {
                Some('@') => Holders::Select(Selector::parse(c, level, !many, false)?),
                _ => match c.word() {
                    "*" if *many => Holders::Everyone,
                    w => Holders::Name(w.into()),
                },
            }),
            Arg::BlockPos => Value::Pos(Coord::three(c, false)?),
            Arg::Vec3(center) => Value::Pos(Coord::three(c, *center)?),
            Arg::Vec2 | Arg::Column | Arg::Rotation => {
                let center = *self == Arg::Vec2;
                let first = Coord::parse(c, center, false)?;
                if !c.eat(' ') || c.rest().is_empty() {
                    return start.fail(tr!(if *self == Arg::Rotation { "argument.rotation.incomplete" } else { "argument.pos2d.incomplete" }));
                }
                Value::Pos2([first, Coord::parse(c, center, false)?])
            }
            Arg::Block => {
                let (state, nbt) = block(c)?;
                Value::Block(state, nbt)
            }
            Arg::BlockFilter => Value::BlockFilter(block_filter(c)?),
            Arg::Item => Value::Item(item(c)?),
            Arg::ItemFilter => Value::ItemFilter(item_filter(c)?),
            Arg::Component => {
                let v = c.snbt()?;
                Value::Text(text_component(&v).or_else(|e| start.fail(tr!("argument.component.invalid", e)))?)
            }
            Arg::Style => {
                let mut v = c.compound()?.to_json();
                v["text"] = "".into();
                let mut style = text_component(&v).or_else(|e| start.fail(tr!("argument.style.invalid", e)))?.0;
                style.as_object_mut().and_then(|o| o.remove("text"));
                Value::Json(style)
            }
            Arg::GameMode => match c.word() {
                w if GameMode::parse(w).is_none() => return start.fail(tr!("argument.gamemode.invalid", w)),
                w => Value::GameMode(GameMode::parse(w).unwrap_or(GameMode::Survival)),
            },
            Arg::Dimension => match c.id() {
                "" => return start.fail(tr!("argument.id.invalid")),
                n => match Dim::from_name(n) {
                    Some(d) => Value::Dim(d),
                    None => return start.fail(tr!("argument.dimension.invalid", format!("minecraft:{n}"))),
                },
            },
            Arg::Entry(r) => Value::Entries(entries(c, r, false)?),
            Arg::Entries(r) => Value::Entries(entries(c, r, true)?),
            Arg::Id => match c.id() {
                "" => return start.fail(tr!("argument.id.invalid")),
                n => Value::Str(n.to_owned()),
            },
            Arg::Named(_, kind, tags) => {
                let tag = *tags && c.eat('#');
                match c.id() {
                    "" => return start.fail(tr!("argument.id.invalid")),
                    n if tag
                        && gourd_data::NAMES[*kind]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|v| v.as_str().and_then(|v| v.strip_prefix('#')) == Some(n))) =>
                    {
                        Value::Str(format!("#{n}"))
                    }
                    n if gourd_data::NAMES[*kind].as_array().is_some_and(|a| a.iter().any(|v| v == n)) => Value::Str(n.to_owned()),
                    n => return start.fail(tr!("argument.resource.not_found", format!("minecraft:{n}"), format!("minecraft:worldgen/{kind}"))),
                }
            }
            Arg::Function => {
                let tag = c.eat('#');
                match c.id() {
                    "" => return start.fail(tr!("argument.id.invalid")),
                    n => Value::Str(format!("{}{n}", if tag { "#" } else { "" })),
                }
            }
            Arg::Particle => Value::Particle(particle(c)?),
            Arg::Nbt => Value::Nbt(c.compound()?),
            Arg::Tag => Value::Nbt(c.nbt(0)?),
            Arg::Path => Value::Path(super::nbt::Path::parse(c)?),
            Arg::Uuid => {
                let w = c.take_while(|c| c.is_ascii_hexdigit() || c == '-');
                match uuid::Uuid::parse_str(w) {
                    Ok(u) => Value::Str(u.to_string()),
                    Err(_) => return start.fail(tr!("argument.uuid.invalid")),
                }
            }
            Arg::Objective | Arg::Team => match c.plain() {
                "" => return start.fail(tr!("command.unknown.argument")),
                w => Value::Str(w.to_owned()),
            },
            Arg::Criteria => match c.word() {
                w if is_criterion(w) => Value::Str(w.to_owned()),
                w => return start.fail(tr!("argument.criteria.invalid", w)),
            },
            Arg::DisplaySlot => match (c.word(), crate::scoreboard::SLOTS) {
                (w, all) if all.contains(&w) => Value::Int(all.iter().position(|s| *s == w).unwrap_or(0) as i32),
                (w, _) => return start.fail(tr!("argument.scoreboardDisplaySlot.invalid", w)),
            },
            Arg::Operation => match c.word() {
                w if OPERATIONS.contains(&w) => Value::Str(w.to_owned()),
                _ => return start.fail(tr!("arguments.operation.invalid")),
            },
            Arg::TeamColor => match (c.plain(), Text::COLORS) {
                (w, all) if all.contains(&w) => Value::Int(all.iter().position(|s| *s == w).unwrap_or(0) as i32),
                (w, _) => return start.fail(tr!("argument.color.invalid", w)),
            },
            Arg::HexColor => {
                let w = c.plain();
                let full = if w.len() == 3 { w.chars().flat_map(|c| [c, c]).collect() } else { w.to_owned() };
                match i32::from_str_radix(&full, 16) {
                    Ok(v) if full.len() == 6 && v >= 0 => Value::Int(v),
                    _ => return start.fail(tr!("argument.color.invalid", w)),
                }
            }
            Arg::Slot => match (c.word(), slots(&start.rest()[..c.at - start.at])) {
                (_, Some(s)) if s.len() == 1 => Value::Int(s[0]),
                (w, Some(_)) => return start.fail(tr!("slot.only_single_allowed", w)),
                (w, None) => return start.fail(tr!("slot.unknown", w)),
            },
            Arg::Swizzle => {
                let mut axes = 0;
                for (i, l) in c.word().chars().map(|l| ("xyz".find(l), l)) {
                    match i.map(|i| 1 << i) {
                        Some(bit) if axes & bit == 0 => axes |= bit,
                        _ => return start.fail(tr!("arguments.swizzle.invalid").append(format!(" ({l})").into())),
                    }
                }
                Value::Int(axes)
            }
            Arg::Anchor => match c.plain() {
                "eyes" => Value::Bool(true),
                "feet" => Value::Bool(false),
                w => return start.fail(tr!("argument.anchor.invalid", w)),
            },
            Arg::IntRange => {
                let r = Range::parse(c)?;
                if c.line[start.at..c.at].replace("..", "").contains('.') {
                    return start.fail(tr!("parsing.int.invalid", &c.line[start.at..c.at]));
                }
                Value::Range(r)
            }
            Arg::FloatRange => Value::Range(Range::parse(c)?),
            Arg::Inline("slot_source", _) if c.peek() != Some('{') => match c.word() {
                w if slots(w).is_some() => Value::Json(w.into()),
                w => return start.fail(tr!("slot.unknown", w)),
            },
            Arg::Inline(..) if matches!(c.peek(), Some('{' | '[')) => Value::Json(c.snbt()?),
            Arg::Inline(parser, _) => match (c.id(), parser.contains("provider")) {
                ("", _) => return start.fail(tr!("argument.id.invalid")),
                // a plain number is a provider too
                (n, true) if n.parse::<f64>().is_ok() => Value::Json(serde_json::from_str(n).unwrap_or(Json::Null)),
                (n, _) => Value::Json(n.into()),
            },
            Arg::Choice(_, all) => match c.plain() {
                w if all.contains(&w) => Value::Str(w.to_owned()),
                w => return start.fail(tr!("argument.enum.invalid", w)),
            },
        })
    }

    /// Completions, unfiltered.
    pub(super) fn suggest(&self, s: &Server) -> Vec<String> {
        let ids = |r: &str| gourd_data::registry(r).iter().map(|n| format!("minecraft:{n}")).collect();
        match self {
            Arg::Bool => vec!["true".into(), "false".into()],
            Arg::Entity { .. } | Arg::Profiles | Arg::Holders(_) => {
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
            Arg::Named(_, kind, tags) => {
                let mut all = super::server_list(s, &format!("{kind}s"));
                all.retain(|n| *tags || !n.starts_with('#'));
                all
            }
            Arg::Particle => ids("particle_type"),
            Arg::Objective => s.scoreboard.objectives().keys().cloned().collect(),
            Arg::Team => s.scoreboard.teams().keys().cloned().collect(),
            Arg::Criteria => criteria(),
            Arg::DisplaySlot => crate::scoreboard::SLOTS.map(Into::into).to_vec(),
            Arg::Operation => OPERATIONS.map(Into::into).to_vec(),
            Arg::TeamColor => Text::COLORS.map(Into::into).to_vec(),
            Arg::Slot => slot_names(false),
            Arg::Inline("slot_source", _) => slot_names(true),
            Arg::Inline("dialog", _) => ids("dialog"),
            Arg::Inline("feature", _) => super::server_list(s, "features"),
            Arg::Inline("loot_table", _) => super::server_list(s, "loot_tables"),
            Arg::Inline("loot_predicate", _) => super::server_list(s, "predicates"),
            Arg::Inline("loot_modifier", _) => super::server_list(s, "modifiers"),
            Arg::Function => super::server_list(s, "functions"),
            Arg::Choice(_, all) => all.iter().map(|w| w.to_string()).collect(),
            Arg::Anchor => vec!["eyes".into(), "feet".into()],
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
            Err(e) => Err(e.message.to_plain()),
            _ => unreachable!(),
        };
        let t = text(r##"["a ",{"text":"b","color":"#ff00ff","bold":true,"hover_event":{"action":"show_text","value":'x'}}, {text:c,italic:1b}]"##)
            .unwrap();
        assert_eq!(Text(t.clone()).to_plain(), "a bc");
        assert_eq!(t["extra"][1]["bold"], true);
        assert_eq!(text("hello").unwrap()["text"], "hello");
        for bad in
            ["{text:a,color:nope}", "{bold:true}", "[]", "{text:a", r#"{text:a,click_event:{action:open_url,url:"file:///x"}}"#, "{text:a,fnt:x}"]
        {
            assert!(text(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn numbers_blocks_times() {
        assert!(matches!(parse(Arg::from_spec("int(1..64)"), "64"), Ok(Value::Int(64))));
        assert!(parse(Arg::from_spec("int(1..64)"), "65").is_err() && parse(Arg::from_spec("int(1..)"), "0").is_err());
        assert!(matches!(parse(Arg::from_spec("time"), "1.5s"), Ok(Value::Int(30))));
        assert!(matches!(parse(Arg::Block, "minecraft:oak_log[axis=x]"), Ok(Value::Block(..))));
        assert_eq!(
            parse(Arg::Block, "oak_log[axis=q]").unwrap_err().message.to_plain(),
            "Block minecraft:oak_log does not accept 'q' for axis property"
        );
        let Ok(Value::BlockFilter(f)) = parse(Arg::BlockFilter, "#logs[axis=y]") else { panic!() };
        assert!(f.matches(gourd_data::state::OAK_LOG) && !f.matches(gourd_data::state::STONE));
        assert!(parse(Arg::Particle, "dust{color:[1.0,0.0,0.0]}").is_ok() && parse(Arg::Particle, "dust").is_err());
        // cut inside a character must not panic
        assert!(parse(Arg::Item, "é").is_err() && parse(Arg::Quoted, "\"é\\").is_err());
    }
    #[test]
    fn item_filters() {
        let filter = |t| match parse(Arg::ItemFilter, t) {
            Ok(Value::ItemFilter(f)) => f,
            other => panic!("{t}: {other:?}"),
        };
        let mut sword = ItemStack::new(gourd_data::item::IRON_SWORD, 1);
        sword.set_damage(5);
        for t in ["*", "iron_sword", "#swords", "*[damage=5]", "*[damage~{damage:{min:3}}]", "*[count=1]", "*[!custom_name,damage=9|damage]"] {
            assert!(filter(t).matches(&sword), "{t}");
        }
        for t in ["stick", "*[damage=4]", "*[custom_name]", "*[!damage]", "iron_sword[count~{min:2}]"] {
            assert!(!filter(t).matches(&sword), "{t}");
        }
        assert!(parse(Arg::ItemFilter, "*[nope]").is_err());
    }
    #[test]
    fn small_types() {
        assert_eq!(
            (slots("armor.*").unwrap().len(), slots("container.53"), slots("container.54"), slots("hotbar.03")),
            (5, Some(vec![53]), None, None)
        );
        assert!(is_criterion("minecraft.mined:minecraft.dirt") && is_criterion("teamkill.red") && !is_criterion("minecraft.mined:minecraft.nope"));
        assert!(matches!(parse(Arg::Swizzle, "xz"), Ok(Value::Int(5))) && parse(Arg::Swizzle, "xx").is_err());
        assert!(parse(Arg::IntRange, "1.5..2").is_err() && parse(Arg::IntRange, "..5").is_ok());
        assert!(matches!(parse(Arg::HexColor, "f00"), Ok(Value::Int(0xFF0000))));
        for p in [
            "item{item:stone}",
            "vibration{destination:{type:block,pos:[I;1,2,3]},arrival_in_ticks:5}",
            "trail{target:[0d,1d,2d],color:255,duration:5}",
        ] {
            assert!(parse(Arg::Particle, p).is_ok(), "{p}");
        }
    }
}
