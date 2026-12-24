//! Chat text components.
use crate::Nbt;
use serde_json::{Value, json};

/// A text component, kept as its JSON form.
#[derive(Clone, Debug, PartialEq)]
pub struct Text(pub Value);

impl Text {
    /// Colour names in the order of the codes `&0` to `&f`.
    /// What the [`Text::COLORS`] look like.
    pub const RGB: [i32; 16] = [
        0, 0xAA, 0xAA00, 0xAAAA, 0xAA0000, 0xAA00AA, 0xFFAA00, 0xAAAAAA, 0x555555, 0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55,
        0xFFFFFF,
    ];
    pub const COLORS: [&str; 16] = [
        "black",
        "dark_blue",
        "dark_green",
        "dark_aqua",
        "dark_red",
        "dark_purple",
        "gold",
        "gray",
        "dark_gray",
        "blue",
        "green",
        "aqua",
        "red",
        "light_purple",
        "yellow",
        "white",
    ];
    pub fn plain(s: impl Into<String>) -> Self {
        Text(json!({ "text": s.into() }))
    }
    /// A client-side translated message, e.g. `translate("multiplayer.player.joined", [name])`.
    pub fn translate(key: &str, with: impl IntoIterator<Item = Text>) -> Self {
        Text(json!({ "translate": key, "with": with.into_iter().map(|t| t.0).collect::<Vec<_>>() }))
    }
    /// Text with `&a`/`§a` style colour codes, as commonly used in configs and plugins.
    pub fn legacy(s: &str) -> Self {
        let mut root = Text::plain("");
        let mut cur = Text::plain("");
        let mut run = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            let code = if c == '&' || c == '§' { chars.peek().map(|c| c.to_ascii_lowercase()) } else { None };
            let style = match code {
                Some('k') => Some("obfuscated"),
                Some('l') => Some("bold"),
                Some('m') => Some("strikethrough"),
                Some('n') => Some("underlined"),
                Some('o') => Some("italic"),
                _ => None,
            };
            let color = code.and_then(|c| c.to_digit(16));
            if style.is_none() && color.is_none() && code != Some('r') {
                run.push(c);
                continue;
            }
            chars.next();
            if !run.is_empty() {
                cur.0["text"] = std::mem::take(&mut run).into();
                root = root.append(cur.clone());
            }
            match (color, style) {
                (Some(i), _) => cur = Text::plain("").color(Self::COLORS[i as usize]),
                (_, Some(s)) => cur.0[s] = true.into(),
                _ => cur = Text::plain(""),
            }
        }
        cur.0["text"] = run.into();
        root.append(cur)
    }
    /// Colour name (`red`) or hex (`#ff0000`).
    pub fn color(mut self, c: &str) -> Self {
        self.0["color"] = c.into();
        self
    }
    pub fn bold(mut self) -> Self {
        self.0["bold"] = true.into();
        self
    }
    pub fn append(mut self, t: Text) -> Self {
        match self.0["extra"].as_array_mut() {
            Some(a) => a.push(t.0),
            None => self.0["extra"] = json!([t.0]),
        }
        self
    }
    pub fn to_nbt(&self) -> Nbt {
        Nbt::from_json(&self.0)
    }
    /// From saved data; the text is taken as it is.
    pub fn from_nbt(n: &Nbt) -> Self {
        match n.to_json() {
            Value::Object(o) => Text(o.into()),
            Value::String(s) => Text::plain(s),
            Value::Array(_) => {
                let mut parts = n.as_list().iter().map(Text::from_nbt);
                let first = parts.next().unwrap_or("".into());
                parts.fold(first, Text::append)
            }
            v => Text::plain(v.to_string()),
        }
    }
    pub fn to_json(&self) -> String {
        self.0.to_string()
    }
    /// Readable plain text for logs, in English.
    pub fn to_plain(&self) -> String {
        /// Puts the arguments in place of `%s` and `%2$s`.
        fn fill(format: &str, with: &[Value], out: &mut String) {
            let (mut rest, mut next) = (format, 0);
            while let Some((before, after)) = rest.split_once('%') {
                *out += before;
                let digits = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
                let index = after[..digits].parse::<usize>().ok().filter(|_| after[digits..].starts_with("$s"));
                rest = if let Some(i) = index {
                    with.get(i.wrapping_sub(1)).into_iter().for_each(|w| go(w, out));
                    &after[digits + 2..]
                } else if let Some(after) = after.strip_prefix('s') {
                    with.get(next).into_iter().for_each(|w| go(w, out));
                    next += 1;
                    after
                } else {
                    out.push('%');
                    after.strip_prefix('%').unwrap_or(after)
                };
            }
            *out += rest;
        }
        fn go(v: &Value, out: &mut String) {
            if let Some(s) = v.as_str().or(v["text"].as_str()) {
                *out += s;
            }
            if let Some(k) = v["translate"].as_str() {
                let with = v["with"].as_array().map_or(&[][..], |w| w);
                match gourd_data::LANG[k].as_str().or(v["fallback"].as_str()) {
                    Some(format) => fill(format, with, out),
                    None => {
                        *out += k;
                        for w in with {
                            out.push(' ');
                            go(w, out);
                        }
                    }
                }
            }
            for e in v["extra"].as_array().into_iter().flatten() {
                go(e, out);
            }
        }
        let mut s = String::new();
        go(&self.0, &mut s);
        s
    }
}

macro_rules! from {
    ($($t:ty)*) => { $( impl From<$t> for Text { fn from(v: $t) -> Self { Text::plain(v.to_string()) } } )* };
}
from!(&str &String String i32 i64 u64 usize f32 f64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_codes() {
        let t = Text::legacy("a &cred &lbold&r b & c");
        assert_eq!(t.to_plain(), "a red bold b & c");
        assert_eq!(t.0["extra"][1]["color"], "red");
        assert_eq!(t.0["extra"][2]["bold"], true);
    }
    #[test]
    fn translations() {
        let name = || Text::plain("Bob");
        assert_eq!(Text::translate("multiplayer.player.joined", [name()]).to_plain(), "Bob joined the game");
        assert_eq!(Text::translate("argument.range.swapped", []).to_plain(), "Min cannot be bigger than max");
        assert_eq!(Text::translate("no.such.key", [name()]).to_plain(), "no.such.key Bob");
    }
}
