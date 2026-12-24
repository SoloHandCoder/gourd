//! Text as plugins write it: `&a` and `&#rrggbb` colours, plus parts with click and hover actions, which the `gourd-plugin`
//! crate marks with private-use characters: `E000 {json} E001 text E002`. `E003` makes the next character ordinary.
use gourd_protocol::{Nbt, Text};
use serde_json::{Map, Value, json};

const COLORS: [&str; 16] = [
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
const STYLES: [(char, &str); 5] = [('k', "obfuscated"), ('l', "bold"), ('m', "strikethrough"), ('n', "underlined"), ('o', "italic")];

/// Removes the special characters from something a player wrote.
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| !('\u{E000}'..='\u{E003}').contains(c)).collect()
}
/// Makes [`parse`] show a string exactly as it is.
pub fn plain(s: &str) -> String {
    let mut out = String::new();
    for c in clean(s).chars() {
        if c == '&' || c == '§' {
            out.push('\u{E003}');
        }
        out.push(c);
    }
    out
}

struct Parser {
    parts: Vec<Value>,
    run: String,
    style: Map<String, Value>,
    /// Click and hover actions of the part we are in.
    actions: Map<String, Value>,
}
impl Parser {
    fn flush(&mut self) {
        if self.run.is_empty() {
            return;
        }
        let mut v = self.style.clone();
        v.extend(self.actions.clone());
        v.insert("text".into(), std::mem::take(&mut self.run).into());
        self.parts.push(Value::Object(v));
    }
    fn color(&mut self, c: impl Into<Value>) {
        self.flush();
        self.style.clear();
        self.style.insert("color".into(), c.into());
    }
}

pub fn parse(s: &str) -> Text {
    let mut p = Parser { parts: vec![], run: String::new(), style: Map::new(), actions: Map::new() };
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '\u{E000}' => {
                p.flush();
                let (json, tail) = rest.split_once('\u{E001}').unwrap_or((rest, ""));
                rest = tail;
                let v: Value = serde_json::from_str(json).unwrap_or_default();
                p.actions = actions(&v);
                if let Some(key) = v["translate"].as_str() {
                    let (fallback, tail) = rest.split_once('\u{E002}').unwrap_or((rest, ""));
                    rest = tail;
                    let mut t = p.style.clone();
                    t.extend(std::mem::take(&mut p.actions));
                    t.insert("translate".into(), key.into());
                    t.insert("fallback".into(), clean(fallback).into());
                    let with: Vec<Value> = v["with"].as_array().into_iter().flatten().filter_map(|a| Some(parse(a.as_str()?).0)).collect();
                    if !with.is_empty() {
                        t.insert("with".into(), with.into());
                    }
                    p.parts.push(Value::Object(t));
                }
            }
            '\u{E001}' => {}
            '\u{E002}' => {
                p.flush();
                p.actions.clear();
            }
            '\u{E003}' => {
                if let Some(c) = rest.chars().next() {
                    rest = &rest[c.len_utf8()..];
                    p.run.push(c);
                }
            }
            '&' | '§' => {
                let code = rest.chars().next().map(|c| c.to_ascii_lowercase());
                let used = if let Some(i) = code.and_then(|c| c.to_digit(16)) {
                    p.color(COLORS[i as usize]);
                    1
                } else if let Some(&(_, style)) = STYLES.iter().find(|s| Some(s.0) == code) {
                    p.flush();
                    p.style.insert(style.into(), true.into());
                    1
                } else if code == Some('r') {
                    p.flush();
                    p.style.clear();
                    1
                } else if code == Some('#')
                    && let Some(hex) = rest.get(1..7).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    p.color(format!("#{hex}"));
                    7
                } else {
                    p.run.push(c);
                    0
                };
                rest = &rest[used..];
            }
            _ => p.run.push(c),
        }
    }
    p.flush();
    let mut parts = p.parts;
    match parts.len() {
        0 => Text::plain(""),
        1 => Text(parts.remove(0)),
        // an empty parent, so the first part's style does not leak into the others
        _ => Text(json!({ "text": "", "extra": parts })),
    }
}

fn actions(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let get = |k: &str| v[k].as_str();
    let click = if let Some(c) = get("command") {
        Some(json!({ "action": "run_command", "command": c }))
    } else if let Some(s) = get("suggest") {
        Some(json!({ "action": "suggest_command", "command": s }))
    } else if let Some(u) = get("url").filter(|u| u.starts_with("https://") || u.starts_with("http://")) {
        // clients drop the connection on other schemes
        Some(json!({ "action": "open_url", "url": u }))
    } else {
        get("copy").map(|c| json!({ "action": "copy_to_clipboard", "value": c }))
    };
    if let Some(c) = click {
        out.insert("click_event".into(), c);
    }
    if let Some(h) = get("hover") {
        out.insert("hover_event".into(), json!({ "action": "show_text", "value": parse(h).0 }));
    }
    out
}

/// Like [`parse`], for item names and lore, which are italic unless told otherwise.
pub fn parse_item(s: &str) -> Text {
    let mut t = parse(s);
    if t.0["italic"].is_null() {
        t.0["italic"] = false.into();
    }
    t
}

/// The reverse of [`parse`], for names the game stores. Click actions are lost.
pub fn to_legacy(t: &Nbt) -> String {
    #[derive(Clone, Default, PartialEq)]
    struct Style {
        color: Option<String>,
        flags: [bool; 5],
    }
    fn go(t: &Nbt, mut style: Style, last: &mut Style, out: &mut String) {
        if let Some(c) = t.str("color") {
            style.color = Some(c.to_owned());
        }
        for (i, (_, name)) in STYLES.iter().enumerate() {
            if let Some(v) = t.i64(name) {
                style.flags[i] = v != 0;
            }
        }
        let text = t.as_str().or(t.str("text")).or(t.str("fallback")).or(t.str("translate")).unwrap_or("");
        if !text.is_empty() {
            if *last != style {
                // a colour code also ends bold and the like, so repeat those after it
                let restart = style.color != last.color || (0..5).any(|i| last.flags[i] && !style.flags[i]);
                if restart {
                    match style.color.as_deref() {
                        Some(c) if c.starts_with('#') => *out += &format!("&{c}"),
                        Some(c) => *out += &format!("&{:x}", COLORS.iter().position(|n| *n == c).unwrap_or(15)),
                        None => *out += "&r",
                    }
                }
                for (i, (code, _)) in STYLES.iter().enumerate() {
                    if style.flags[i] && (restart || !last.flags[i]) {
                        out.push('&');
                        out.push(*code);
                    }
                }
                *last = style.clone();
            }
            let text = clean(text);
            // a name like "&cX" typed by a player must not turn red
            *out += &if parse(&text).to_plain() == text { text } else { plain(&text) };
        }
        for e in t.get("extra").map_or(&[][..], |e| e.as_list()) {
            go(e, style.clone(), last, out);
        }
    }
    let mut out = String::new();
    go(t, Style::default(), &mut Style::default(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_and_back() {
        for s in ["", "plain", "&aGreen &lbold&r normal", "&#ff8800Orange", "&6&lGold"] {
            assert_eq!(to_legacy(&parse(s).to_nbt()), s);
        }
        assert_eq!(parse("a & b &z").to_plain(), "a & b &z");
        assert_eq!(parse("&#12").to_plain(), "&#12");
        assert_eq!(parse("&#ääää").to_plain(), "&#ääää");
        assert_eq!(parse(&plain("&cnot red")).to_plain(), "&cnot red");
    }
    #[test]
    fn click_parts() {
        let t = parse("&eHi \u{E000}{\"command\":\"/home\",\"hover\":\"&aGo\"}\u{E001}&b[home]\u{E002} bye");
        assert_eq!(t.to_plain(), "Hi [home] bye");
        let e = &t.0["extra"];
        assert_eq!(e[1]["click_event"]["command"], "/home");
        assert_eq!(e[1]["hover_event"]["value"]["color"], "green");
        assert!(e[2]["click_event"].is_null());
        assert_eq!(clean("a\u{E000}{}b"), "a{}b");
    }
    #[test]
    fn translations() {
        let inner = "\\ue000{\\\"command\\\":\\\"/yes\\\"}\\ue001&a[yes]\\ue002";
        let t = parse(&format!("&c\u{E000}{{\"translate\":\"mod.ask\",\"with\":[\"&lBob\",\"{inner}\"]}}\u{E001}%s asks: %s\u{E002} now"));
        assert_eq!(t.to_plain(), "Bob asks: [yes] now");
        let part = &t.0["extra"][0];
        assert_eq!((&part["translate"], &part["color"], &part["with"][0]["bold"]), (&json!("mod.ask"), &json!("red"), &json!(true)));
        assert_eq!(part["with"][1]["click_event"]["command"], "/yes");
        assert_eq!(t.0["extra"][1], json!({ "text": " now", "color": "red" }));
    }
}
