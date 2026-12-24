//! NBT in commands: how it is written, shown and compared, and paths into it (`Items[{Slot:0b}].count`).
use super::args::{Cursor, Parsed};
use gourd_protocol::{Nbt, Text};
use std::borrow::Cow;

/// More levels than this can't be saved.
const MAX_DEPTH: usize = 512;

impl Cursor<'_> {
    /// Reads the text form of any value.
    pub fn nbt(&mut self, depth: usize) -> Parsed<Nbt> {
        if depth > MAX_DEPTH {
            return self.fail("Too many lists and compounds in each other");
        }
        self.skip_spaces();
        match self.peek() {
            Some('{') => {
                self.eat('{');
                let mut n = Nbt::Compound(vec![]);
                self.pairs('}', |c, k| {
                    n.set(&k, c.nbt(depth + 1)?);
                    Ok(())
                })?;
                Ok(n)
            }
            Some('[') => {
                self.eat('[');
                let start = *self;
                let array = ["B;", "I;", "L;"].iter().find(|t| self.rest().starts_with(**t));
                self.at += array.map_or(0, |a| a.len());
                let mut a = vec![];
                self.skip_spaces();
                while !self.eat(']') {
                    a.push(self.nbt(depth + 1)?);
                    self.skip_spaces();
                    if !self.eat(',') && self.peek() != Some(']') {
                        return self.fail(tr!("parsing.expected", "]"));
                    }
                    self.skip_spaces();
                }
                let ints = || a.iter().map(|n| n.as_i64().filter(|_| !matches!(n, Nbt::Float(_) | Nbt::Double(_)))).collect::<Option<Vec<_>>>();
                let bad = || start.fail(tr!("snbt.parser.invalid_array_element_type"));
                Ok(match array {
                    None => Nbt::List(a),
                    Some(&t) => match (t, ints()) {
                        (_, None) => return bad(),
                        ("B;", Some(v)) => Nbt::ByteArray(v.into_iter().map(|i| i as u8).collect()),
                        ("I;", Some(v)) => Nbt::IntArray(v.into_iter().map(|i| i as i32).collect()),
                        (_, Some(v)) => Nbt::LongArray(v),
                    },
                })
            }
            Some('"' | '\'') => Ok(Nbt::String(self.string()?)),
            _ => {
                let start = *self;
                let word = self.plain();
                if word.is_empty() {
                    return start.fail(tr!("argument.nbt.expected.value"));
                }
                if self.peek() == Some('(') && matches!(word, "bool" | "uuid") {
                    self.eat('(');
                    let v = self.nbt(depth + 1)?;
                    self.skip_spaces();
                    self.expect(')')?;
                    return match (word, &v) {
                        ("bool", v) if v.as_f64().is_some() => Ok(Nbt::from(v.as_f64() != Some(0.0))),
                        ("uuid", Nbt::String(s)) if uuid::Uuid::parse_str(s).is_ok() => Ok(uuid::Uuid::parse_str(s).unwrap_or_default().into()),
                        _ => start.fail(tr!("snbt.parser.expected_string_uuid")),
                    };
                }
                match number(word) {
                    Some(n) => Ok(n),
                    None if word.starts_with(|c: char| c.is_ascii_digit() || "-+.".contains(c)) => {
                        start.fail(tr!("snbt.parser.invalid_unquoted_start"))
                    }
                    None => Ok(Nbt::from(word)),
                }
            }
        }
    }
    pub fn compound(&mut self) -> Parsed<Nbt> {
        if self.peek() == Some('{') { self.nbt(0) } else { self.fail(tr!("argument.nbt.expected.compound")) }
    }
}
/// `true`, `5`, `-1.5f`, `0xFFs`, `1_000L`...
fn number(word: &str) -> Option<Nbt> {
    match word {
        "true" => return Some(Nbt::Byte(1)),
        "false" => return Some(Nbt::Byte(0)),
        _ => {}
    }
    let lower = word.to_ascii_lowercase();
    let (negative, digits) = match lower.as_bytes().first()? {
        b'-' => (true, &lower[1..]),
        b'+' => (false, &lower[1..]),
        _ => (false, &lower[..]),
    };
    if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') || digits.ends_with('_') {
        return None;
    }
    let hex = digits.starts_with("0x");
    let (radix, digits) = match digits.get(..2) {
        Some("0x") => (16, &digits[2..]),
        Some("0b") if digits.len() > 2 => (2, &digits[2..]),
        _ => (10, digits),
    };
    let (mut body, mut kind) = (digits, 'i');
    // in hexadecimal, b, d and f are digits
    if let Some(last) = digits.chars().last().filter(|c| if hex { "sl".contains(*c) } else { "bslfd".contains(*c) }) {
        (body, kind) = (&digits[..digits.len() - 1], last);
    }
    let (signed, unsigned) = (body.strip_suffix('s'), body.strip_suffix('u'));
    if kind != 'f' && kind != 'd' {
        body = signed.or(unsigned).unwrap_or(body);
    }
    let clean = body.replace('_', "");
    let whole = i128::from_str_radix(&clean, radix).ok().filter(|_| !clean.starts_with(['+', '-']));
    let whole = whole.map(|v| if negative { -v } else { v });
    // unsigned numbers and those in other bases may use all bits
    let wide = unsigned.is_some() || radix != 10;
    let fit = |bits: u32| {
        let v = whole?;
        let max = 1i128 << (bits - 1);
        (v >= -max && v < if wide { max * 2 } else { max }).then_some(v)
    };
    let float = || {
        let v: f64 = clean.parse().ok().filter(|v: &f64| v.is_finite() && radix == 10)?;
        Some(if negative { -v } else { v })
    };
    match kind {
        'b' => Some(Nbt::Byte(fit(8)? as i8)),
        's' => Some(Nbt::Short(fit(16)? as i16)),
        'l' => Some(Nbt::Long(fit(64)? as i64)),
        'f' => Some(Nbt::Float(float()? as f32)),
        'd' => Some(Nbt::Double(float()?)),
        _ if whole.is_some() => Some(Nbt::Int(fit(32)? as i32)),
        _ => Some(Nbt::Double(float()?)),
    }
}

/// The compact text form, which can be read again.
/// What kind of value it is, as errors name it.
pub fn kind(n: &Nbt) -> &'static str {
    match n {
        Nbt::Byte(_) => "BYTE",
        Nbt::Short(_) => "SHORT",
        Nbt::Int(_) => "INT",
        Nbt::Long(_) => "LONG",
        Nbt::Float(_) => "FLOAT",
        Nbt::Double(_) => "DOUBLE",
        Nbt::String(_) => "STRING",
        Nbt::ByteArray(_) => "BYTE[]",
        Nbt::IntArray(_) => "INT[]",
        Nbt::LongArray(_) => "LONG[]",
        Nbt::List(_) => "LIST",
        Nbt::Compound(_) => "COMPOUND",
    }
}
pub fn text(n: &Nbt) -> String {
    pieces(n, false).into_iter().map(|p| p.0).collect()
}
/// The coloured form shown in chat.
pub fn pretty(n: &Nbt) -> Text {
    let paint = |(t, c): (String, Option<&str>)| c.map_or(Text::plain(t.as_str()), |c| Text::plain(t.as_str()).color(c));
    let mut merged: Vec<(String, Option<&str>)> = vec![];
    for (t, c) in pieces(n, true) {
        match merged.last_mut().filter(|l| l.1 == c) {
            Some(l) => l.0 += &t,
            None => merged.push((t, c)),
        }
    }
    let mut parts = merged.into_iter().map(paint);
    match (parts.next(), parts.next()) {
        (Some(one), None) => one,
        (a, b) => a.into_iter().chain(b).chain(parts).fold(Text::plain(""), Text::append),
    }
}
fn quote(s: &str) -> String {
    let q = if s.contains('"') && !s.contains('\'') { '\'' } else { '"' };
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\n' => out += "\\n",
            '\\' => out += "\\\\",
            c if c == q => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}
fn key(k: &str) -> String {
    let simple = |c: char| c.is_ascii_alphanumeric() || "_-.+".contains(c);
    if !k.is_empty() && k.chars().all(simple) && !k.starts_with(|c: char| c.is_ascii_digit() || "-.+".contains(c)) { k.into() } else { quote(k) }
}
fn pieces(n: &Nbt, spaced: bool) -> Vec<(String, Option<&'static str>)> {
    fn go(n: &Nbt, spaced: bool, out: &mut Vec<(String, Option<&'static str>)>) {
        let comma = if spaced { ", " } else { "," };
        let mut number = |v: String, unit: &str| {
            out.push((v, Some("gold")));
            if !unit.is_empty() {
                out.push((unit.into(), Some("red")));
            }
        };
        let float = |v: f64, short: String| if v == v.trunc() && !short.contains(['.', 'e']) { short + ".0" } else { short };
        match n {
            Nbt::Byte(v) => number(v.to_string(), "b"),
            Nbt::Short(v) => number(v.to_string(), "s"),
            Nbt::Int(v) => number(v.to_string(), ""),
            Nbt::Long(v) => number(v.to_string(), "L"),
            Nbt::Float(v) => number(float(*v as f64, v.to_string()), "f"),
            Nbt::Double(v) => number(float(*v, v.to_string()), "d"),
            Nbt::String(s) => out.push((quote(s), Some("green"))),
            Nbt::ByteArray(_) | Nbt::IntArray(_) | Nbt::LongArray(_) => {
                let kind = match n {
                    Nbt::ByteArray(_) => "B",
                    Nbt::IntArray(_) => "I",
                    _ => "L",
                };
                out.extend([("[".into(), None), (kind.into(), Some("red")), (if spaced { "; " } else { ";" }.into(), None)]);
                for (i, e) in items(n).enumerate() {
                    if i > 0 {
                        out.push((comma.into(), None));
                    }
                    go(&e, spaced, out);
                }
                out.push(("]".into(), None));
            }
            Nbt::List(l) => {
                out.push(("[".into(), None));
                for (i, e) in l.iter().enumerate() {
                    if i > 0 {
                        out.push((comma.into(), None));
                    }
                    go(e, spaced, out);
                }
                out.push(("]".into(), None));
            }
            Nbt::Compound(c) => {
                out.push(("{".into(), None));
                for (i, (k, v)) in c.iter().enumerate() {
                    if i > 0 {
                        out.push((comma.into(), None));
                    }
                    out.push((key(k), Some("aqua")));
                    out.push((if spaced { ": " } else { ":" }.into(), None));
                    go(v, spaced, out);
                }
                out.push(("}".into(), None));
            }
        }
    }
    let mut out = vec![];
    go(n, spaced, &mut out);
    out
}

/// Elements of a list or array.
pub fn items(n: &Nbt) -> Box<dyn Iterator<Item = Cow<'_, Nbt>> + '_> {
    match n {
        Nbt::List(l) => Box::new(l.iter().map(Cow::Borrowed)),
        Nbt::ByteArray(a) => Box::new(a.iter().map(|v| Cow::Owned(Nbt::Byte(*v as i8)))),
        Nbt::IntArray(a) => Box::new(a.iter().map(|v| Cow::Owned(Nbt::Int(*v)))),
        Nbt::LongArray(a) => Box::new(a.iter().map(|v| Cow::Owned(Nbt::Long(*v)))),
        _ => Box::new(std::iter::empty()),
    }
}
/// Number of elements of a list or array.
pub fn len(n: &Nbt) -> Option<usize> {
    Some(match n {
        Nbt::List(l) => l.len(),
        Nbt::ByteArray(a) => a.len(),
        Nbt::IntArray(a) => a.len(),
        Nbt::LongArray(a) => a.len(),
        _ => return None,
    })
}
/// Puts an element into a list or array; false if it doesn't fit there.
fn insert(n: &mut Nbt, i: usize, v: &Nbt) -> bool {
    let whole = v.as_i64();
    match (n, whole) {
        (Nbt::List(l), _) => l.insert(i, v.clone()),
        (Nbt::ByteArray(a), Some(v)) => a.insert(i, v as u8),
        (Nbt::IntArray(a), Some(v)) => a.insert(i, v as i32),
        (Nbt::LongArray(a), Some(v)) => a.insert(i, v),
        _ => return false,
    }
    true
}
fn remove(n: &mut Nbt, i: usize) {
    match n {
        Nbt::List(l) => drop(l.remove(i)),
        Nbt::ByteArray(a) => drop(a.remove(i)),
        Nbt::IntArray(a) => drop(a.remove(i)),
        Nbt::LongArray(a) => drop(a.remove(i)),
        _ => {}
    }
}
/// Replaces an element; false if nothing changed.
fn replace(n: &mut Nbt, i: usize, v: &Nbt) -> bool {
    if items(n).nth(i).is_none_or(|old| same(&old, v)) {
        return false;
    }
    remove(n, i);
    if insert(n, i, v) {
        return true;
    }
    false
}

/// Equality that doesn't care about the order of keys.
pub fn same(a: &Nbt, b: &Nbt) -> bool {
    match (a, b) {
        (Nbt::Compound(x), Nbt::Compound(y)) => x.len() == y.len() && x.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w))),
        (Nbt::List(x), Nbt::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same(v, w)),
        _ => a == b,
    }
}
/// Whether everything in the pattern is there; lists may have more elements, in any order.
pub fn matches(pattern: &Nbt, n: &Nbt) -> bool {
    match (pattern, n) {
        (Nbt::Compound(p), Nbt::Compound(_)) => p.iter().all(|(k, v)| n.get(k).is_some_and(|w| matches(v, w))),
        (Nbt::List(p), Nbt::List(l)) => p.is_empty() == l.is_empty() && p.iter().all(|v| l.iter().any(|w| matches(v, w))),
        _ => pattern == n,
    }
}
/// Adds the keys of one compound to another, into nested ones too.
pub fn merge(into: &mut Nbt, from: &Nbt) {
    let Nbt::Compound(c) = from else { return };
    for (k, v) in c {
        match into.get_mut(k).filter(|old| matches!((&**old, v), (Nbt::Compound(_), Nbt::Compound(_)))) {
            Some(old) => merge(old, v),
            None => into.set(k, v.clone()),
        }
    }
}
fn depth(n: &Nbt) -> usize {
    1 + match n {
        Nbt::Compound(c) => c.iter().map(|e| depth(&e.1)).max().unwrap_or(0),
        Nbt::List(l) => l.iter().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

#[derive(Clone, Debug)]
enum Part {
    Child(String),
    /// `name{...}`
    ChildLike(String, Nbt),
    /// `{...}` at the start.
    Like(Nbt),
    /// `[]`
    All,
    Index(i32),
    /// `[{...}]`
    Where(Nbt),
}
#[derive(Clone, Debug)]
pub struct Path {
    parts: Vec<Part>,
    pub text: String,
}
impl Path {
    pub fn parse(c: &mut Cursor) -> Parsed<Path> {
        let start = *c;
        let mut parts = vec![];
        while !matches!(c.peek(), None | Some(' ')) {
            match c.peek() {
                Some('{') if parts.is_empty() => parts.push(Part::Like(c.compound()?)),
                Some('[') => {
                    c.eat('[');
                    parts.push(match c.peek() {
                        Some('{') => Part::Where(c.compound()?),
                        Some(']') => Part::All,
                        _ => Part::Index(c.number()?),
                    });
                    c.expect(']')?;
                }
                first => {
                    let name = match first {
                        Some('"' | '\'') => c.string()?,
                        _ => c.take_while(|c| !" \"'[]{}.".contains(c)).to_owned(),
                    };
                    if name.is_empty() {
                        return c.fail(tr!("arguments.nbtpath.node.invalid"));
                    }
                    parts.push(if c.peek() == Some('{') { Part::ChildLike(name, c.compound()?) } else { Part::Child(name) });
                }
            }
            if !matches!(c.peek(), None | Some(' ' | '[' | '{')) {
                c.expect('.')?;
                if matches!(c.peek(), None | Some(' ')) {
                    return c.fail(tr!("arguments.nbtpath.node.invalid"));
                }
            } else if c.peek() == Some('{') {
                return c.fail(tr!("arguments.nbtpath.node.invalid"));
            }
        }
        if parts.is_empty() {
            return start.fail(tr!("arguments.nbtpath.node.invalid"));
        }
        Ok(Path { parts, text: c.line[start.at..c.at].into() })
    }

    /// Everything the path leads to, maybe nothing.
    pub fn find<'a>(&self, root: &'a Nbt) -> Vec<Cow<'a, Nbt>> {
        let mut now = vec![Cow::Borrowed(root)];
        for p in &self.parts {
            let mut next = vec![];
            for n in now {
                match n {
                    Cow::Borrowed(n) => match p {
                        Part::Child(k) => next.extend(n.get(k).map(Cow::Borrowed)),
                        Part::ChildLike(k, like) => next.extend(n.get(k).filter(|v| matches(like, v)).map(Cow::Borrowed)),
                        Part::Like(like) => next.extend(Some(n).filter(|n| matches(like, n)).map(Cow::Borrowed)),
                        Part::All => next.extend(items(n)),
                        Part::Index(i) => next.extend(index(n, *i).and_then(|i| items(n).nth(i))),
                        Part::Where(like) => next.extend(items(n).filter(|e| matches(like, e))),
                    },
                    // elements of arrays contain nothing
                    Cow::Owned(_) => {}
                }
            }
            now = next;
        }
        now
    }
    /// The same, but an error if there is nothing.
    pub fn get<'a>(&self, root: &'a Nbt) -> Result<Vec<Cow<'a, Nbt>>, Text> {
        let found = self.find(root);
        if found.is_empty() { Err(self.nothing(self.parts.len())) } else { Ok(found) }
    }
    fn nothing(&self, _parts: usize) -> Text {
        tr!("arguments.nbtpath.nothing_found", &self.text)
    }

    /// Calls `f` with every container the last part of the path applies to. With `create`, missing ones are made.
    fn parents(&self, root: &mut Nbt, create: bool, f: &mut dyn FnMut(&mut Nbt, &Part)) {
        fn go(n: &mut Nbt, parts: &[Part], create: bool, f: &mut dyn FnMut(&mut Nbt, &Part)) {
            let [first, rest @ ..] = parts else { return };
            let Some(next) = rest.first() else { return f(n, first) };
            if create {
                make(n, first, &|| {
                    if matches!(next, Part::Child(_) | Part::ChildLike(..) | Part::Like(_)) { Nbt::Compound(vec![]) } else { Nbt::List(vec![]) }
                });
            }
            children(n, first, &mut |n| go(n, rest, create, f));
        }
        go(root, &self.parts, create, f);
    }
    /// Values at the path, made with `default` where missing. Elements of number arrays are left out.
    pub fn change(&self, root: &mut Nbt, default: &dyn Fn() -> Nbt, f: &mut dyn FnMut(&mut Nbt)) {
        self.parents(root, true, &mut |n, last| {
            make(n, last, default);
            children(n, last, f);
        });
    }
    /// Puts a value there. Returns how many places changed.
    pub fn set(&self, root: &mut Nbt, value: &Nbt) -> Result<i32, Text> {
        if self.parts.len() + depth(value) > MAX_DEPTH {
            return Err(tr!("arguments.nbtpath.too_deep"));
        }
        let mut changed = 0;
        self.parents(root, true, &mut |n, last| {
            let mut put = |old: &mut Nbt| {
                if !same(old, value) {
                    *old = value.clone();
                    changed += 1;
                }
            };
            match last {
                Part::Child(k) if n.get(k).is_some() => n.get_mut(k).into_iter().for_each(put),
                Part::Child(k) => {
                    if let Nbt::Compound(_) = n {
                        n.set(k, value.clone());
                        changed += 1;
                    }
                }
                Part::ChildLike(..) => children(n, last, &mut put),
                Part::Like(_) => {}
                Part::All => match len(n) {
                    Some(0) => changed += insert(n, 0, value) as i32,
                    Some(count) => changed += (0..count).filter(|i| replace(n, *i, value)).count() as i32,
                    None => {}
                },
                Part::Index(i) => {
                    if let Some(i) = index(n, *i) {
                        changed += replace(n, i, value) as i32;
                    }
                }
                Part::Where(like) => {
                    let hits: Vec<usize> = items(n).enumerate().filter(|(_, e)| matches(like, e)).map(|(i, _)| i).collect();
                    if hits.is_empty()
                        && let Nbt::List(l) = n
                    {
                        l.push(value.clone());
                        changed += 1;
                    }
                    changed += hits.into_iter().filter(|i| replace(n, *i, value)).count() as i32;
                }
            }
        });
        Ok(changed)
    }
    /// Removes what is there. Returns how much that was.
    pub fn remove(&self, root: &mut Nbt) -> i32 {
        let mut removed = 0;
        self.parents(root, false, &mut |n, last| {
            let hit = |i: usize, e: &Nbt, count: usize| match last {
                Part::All => true,
                Part::Index(at) => usize::try_from(if *at < 0 { *at + count as i32 } else { *at }) == Ok(i),
                Part::Where(like) => matches(like, e),
                _ => false,
            };
            match last {
                Part::Child(k) | Part::ChildLike(k, _) => {
                    let fits = |v: &Nbt| if let Part::ChildLike(_, like) = last { matches(like, v) } else { true };
                    if n.get(k).is_some_and(fits) {
                        n.remove(k);
                        removed += 1;
                    }
                }
                Part::Like(_) => {}
                _ => {
                    let count = len(n).unwrap_or(0);
                    let hits: Vec<usize> = items(n).enumerate().filter(|(i, e)| hit(*i, e, count)).map(|(i, _)| i).collect();
                    removed += hits.len() as i32;
                    hits.into_iter().rev().for_each(|i| remove(n, i));
                }
            }
        });
        removed
    }
    /// Inserts values into the lists at the path, -1 is the end. Returns how many lists changed.
    pub fn insert(&self, root: &mut Nbt, at: i32, values: &[Nbt]) -> Result<i32, Text> {
        if values.iter().any(|v| self.parts.len() + depth(v) > MAX_DEPTH) {
            return Err(tr!("arguments.nbtpath.too_deep"));
        }
        let (mut changed, mut error) = (0, None);
        self.change(root, &|| Nbt::List(vec![]), &mut |list| {
            let Some(count) = len(list) else {
                error = Some(tr!("commands.data.modify.expected_list", text(list)));
                return;
            };
            let Some(start) = usize::try_from(if at < 0 { count as i32 + at + 1 } else { at }).ok().filter(|i| *i <= count) else {
                error = Some(tr!("commands.data.modify.invalid_index", at));
                return;
            };
            let mut i = start;
            for v in values {
                i += insert(list, i, v) as usize;
            }
            changed += (i > start) as i32;
        });
        error.map_or(Ok(changed), Err)
    }
}
fn index(n: &Nbt, i: i32) -> Option<usize> {
    let count = len(n)?;
    usize::try_from(if i < 0 { i + count as i32 } else { i }).ok().filter(|i| *i < count)
}
/// Values inside of a container that one part of a path leads to.
fn children(n: &mut Nbt, part: &Part, f: &mut dyn FnMut(&mut Nbt)) {
    match part {
        Part::Child(k) => n.get_mut(k).into_iter().for_each(f),
        Part::ChildLike(k, like) => n.get_mut(k).filter(|v| matches(like, v)).into_iter().for_each(f),
        Part::Like(like) => {
            if matches(like, n) {
                f(n)
            }
        }
        Part::Index(i) => {
            let i = index(n, *i);
            if let (Some(i), Nbt::List(l)) = (i, n) {
                f(&mut l[i])
            }
        }
        Part::All | Part::Where(_) => {
            if let Nbt::List(l) = n {
                l.iter_mut().filter(|e| if let Part::Where(like) = part { matches(like, e) } else { true }).for_each(f)
            }
        }
    }
}
/// Makes sure that there is something for a part of a path.
fn make(n: &mut Nbt, part: &Part, default: &dyn Fn() -> Nbt) {
    match part {
        Part::Child(k) if n.get(k).is_none() => n.set(k, default()),
        Part::ChildLike(k, like) if n.get(k).is_none() => n.set(k, like.clone()),
        Part::All => {
            if let Nbt::List(l) = n
                && l.is_empty()
            {
                l.push(default());
            }
        }
        Part::Where(like) => {
            if let Nbt::List(l) = n
                && !l.iter().any(|e| matches(like, e))
            {
                l.push(like.clone());
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nbt(t: &str) -> Nbt {
        Cursor { line: t, at: 0 }.nbt(0).unwrap_or_else(|e| panic!("{t}: {}", e.message.to_plain()))
    }
    fn path(t: &str) -> Path {
        Path::parse(&mut Cursor { line: t, at: 0 }).unwrap_or_else(|e| panic!("{t}: {}", e.message.to_plain()))
    }
    #[test]
    fn reads_and_writes() {
        for t in ["{a:1b,b:[1,2],c:\"x y\",\"d e\":{}}", "[B;1b,-1b]", "[I;1,2]", "[L;5L]", "1.5f", "-2.0d", "3s", "7L", "\"5\"", "'say \"hi\"'"] {
            assert_eq!(text(&nbt(t)), t);
        }
        for (t, v) in
            [("true", Nbt::Byte(1)), ("0xFF", Nbt::Int(255)), ("1_000", Nbt::Int(1000)), ("255ub", Nbt::Byte(-1)), ("1e3", Nbt::Double(1000.0))]
        {
            assert_eq!(nbt(t), v, "{t}");
        }
        assert_eq!(nbt("stone"), Nbt::from("stone"));
        assert!(Cursor { line: "{a:", at: 0 }.nbt(0).is_err() && Cursor { line: "12abc", at: 0 }.nbt(0).is_err());
        assert_eq!(pretty(&nbt("{a:1b}")).to_plain(), "{a: 1b}");
    }
    #[test]
    fn compares() {
        assert!(matches(&nbt("{a:1,l:[{x:1}]}"), &nbt("{b:2,a:1,l:[{x:2},{x:1,y:3}]}")));
        assert!(!matches(&nbt("{a:1b}"), &nbt("{a:1}")) && !matches(&nbt("{l:[]}"), &nbt("{l:[1]}")));
        assert!(same(&nbt("{a:1,b:2}"), &nbt("{b:2,a:1}")) && !same(&nbt("{a:1}"), &nbt("{a:1,b:2}")));
        let mut n = nbt("{a:{b:1},c:1}");
        merge(&mut n, &nbt("{a:{d:2},c:{}}"));
        assert_eq!(text(&n), "{a:{b:1,d:2},c:{}}");
    }
    #[test]
    fn paths() {
        let n = nbt("{Items:[{Slot:0b,id:a},{Slot:1b,id:b}],p:[I;4,5],o:{k:{v:1}}}");
        let get = |p: &str| path(p).find(&n).iter().map(|v| text(v)).collect::<Vec<_>>();
        assert_eq!(get("Items[{Slot:1b}].id"), ["\"b\""]);
        assert_eq!(get("Items[].Slot"), ["0b", "1b"]);
        assert_eq!((get("Items[-1].id"), get("p[1]"), get("o{k:{v:1}}.k.v")), (vec!["\"b\"".to_string()], vec!["5".into()], vec!["1".into()]));
        assert!(get("o{k:{v:2}}").is_empty() && get("{o:{}}.p[7]").is_empty() && get("\"no such\"").is_empty());
        for bad in ["", "a..b", "a[", "a.", "a[x]"] {
            assert!(Path::parse(&mut Cursor { line: bad, at: 0 }).is_err(), "{bad}");
        }
    }
    #[test]
    fn changes() {
        let mut n = nbt("{}");
        assert_eq!(path("a.b[{x:1}].y").set(&mut n, &nbt("5")).unwrap(), 1);
        assert_eq!(text(&n), "{a:{b:[{x:1,y:5}]}}");
        assert_eq!(path("a.b[{x:1}].y").set(&mut n, &nbt("5")).unwrap(), 0);
        assert_eq!(path("l").insert(&mut n, -1, &[nbt("1"), nbt("2")]).unwrap(), 1);
        path("l").insert(&mut n, 0, &[nbt("0")]).unwrap();
        assert_eq!(text(&path("l").find(&n)[0]), "[0,1,2]");
        assert!(path("l").insert(&mut n, 9, &[nbt("0")]).is_err() && path("a").insert(&mut n, 0, &[nbt("0")]).is_err());
        assert_eq!((path("l[]").set(&mut n, &nbt("1")).unwrap(), path("l[0]").remove(&mut n), path("l[]").remove(&mut n)), (2, 1, 2));
        assert_eq!((path("a.b").remove(&mut n), path("a.b").remove(&mut n), text(&n)), (1, 0, "{a:{},l:[]}".into()));
        let mut n = nbt("{p:[I;1,2]}");
        assert_eq!((path("p[0]").set(&mut n, &nbt("9")).unwrap(), text(&n)), (1, "{p:[I;9,2]}".into()));
    }
}
