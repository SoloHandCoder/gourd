//! Settings of plugins: `config.toml` in the folder of the plugin, with an explanation above every setting.
use crate::settings::{read, write};
use anyhow::{Context, Result, anyhow, bail};
use std::path::Path;
use toml_edit::{DocumentMut, Item, TableLike, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Switch(bool),
    Whole(i64),
    Number(f64),
    Text(String),
    /// Text of a line each.
    Lines(Vec<String>),
    /// Everything else, as it is written in the file.
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    /// The tables it is in, and its name.
    pub path: Vec<String>,
    /// The comment above it.
    pub about: String,
    pub content: Content,
}

/// All settings of a file, in order.
pub fn load(file: &Path) -> Result<Vec<Setting>> {
    let doc = read(file)?;
    let mut all = vec![];
    collect(doc.as_table(), &mut vec![], &mut all);
    Ok(all)
}

fn collect(table: &dyn TableLike, path: &mut Vec<String>, all: &mut Vec<Setting>) {
    for (name, item) in table.iter() {
        path.push(name.into());
        let above = |prefix: Option<&toml_edit::RawString>| comment(prefix.and_then(|p| p.as_str()).unwrap_or_default());
        match item {
            Item::Value(v) => {
                let about = above(table.key(name).and_then(|k| k.leaf_decor().prefix()));
                all.push(Setting { path: path.clone(), about, content: content(v) });
            }
            Item::Table(t) => {
                let first = all.len();
                collect(t, path, all);
                // what is said about the table belongs to its first setting
                if let (Some(s), about) = (all.get_mut(first), above(t.decor().prefix()))
                    && !about.is_empty()
                {
                    s.about = format!("{about} {}", s.about).trim_end().into();
                }
            }
            // [[lists]] of tables can't be edited in one line
            _ => {}
        }
        path.pop();
    }
}

/// The last block of comments, as one text. What is further above belongs to something that was taken out.
fn comment(prefix: &str) -> String {
    let lines: Vec<&str> = prefix.trim_end_matches([' ', '\t']).lines().collect();
    let last = lines.iter().rposition(|l| l.trim().is_empty()).map_or(0, |i| i + 1);
    let text = lines[last..].iter().map(|l| l.trim().trim_start_matches('#').trim());
    text.collect::<Vec<_>>().join(" ")
}

fn content(v: &Value) -> Content {
    match v {
        Value::Boolean(b) => Content::Switch(*b.value()),
        Value::Integer(i) => Content::Whole(*i.value()),
        Value::Float(f) if f.value().is_finite() => Content::Number(*f.value()),
        Value::String(s) => Content::Text(s.value().clone()),
        Value::Array(a) if !a.is_empty() && a.iter().all(|v| v.as_str().is_some_and(|s| !s.contains('\n'))) => {
            Content::Lines(a.iter().filter_map(|v| Some(v.as_str()?.to_owned())).collect())
        }
        v => Content::Other(v.clone().decorated("", "").to_string()),
    }
}

impl Content {
    fn value(&self) -> Result<Value> {
        Ok(match self {
            Self::Switch(b) => (*b).into(),
            Self::Whole(i) => (*i).into(),
            Self::Number(n) => (*n).into(),
            Self::Text(s) => s.as_str().into(),
            Self::Lines(l) => Value::Array(l.iter().collect()),
            Self::Other(t) => t.trim().parse().map_err(|_| anyhow!("{} can't be used", t.trim()))?,
        })
    }
}

/// Writes what differs from `before`. The file is read again first, so that nothing else in it gets lost.
pub fn save(file: &Path, before: &[Setting], after: &[Setting]) -> Result<()> {
    let mut doc: DocumentMut = read(file)?;
    for (_, new) in before.iter().zip(after).filter(|(b, a)| b != a) {
        let name = new.path.last().map_or("", String::as_str);
        let mut value = new.content.value().with_context(|| format!("{name} has a mistake."))?;
        let mut at = doc.as_item_mut();
        for p in &new.path {
            let Some(next) = at.get_mut(p.as_str()) else { bail!("{name} is not in the file any more. Open this page again.") };
            at = next;
        }
        let Some(old) = at.as_value_mut() else { bail!("{name} changed in the file. Open this page again.") };
        // what is written behind it stays
        *value.decor_mut() = old.decor().clone();
        *old = value;
    }
    write(file, &doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# The port. Open it\n# in your router.\nport = 24454 # mine\n\n# gone = \n\nname = \"a\"\nfar = 4.5\nfast = true\nnames = [\"a\", \"b\"]\nempty = []\n# color =\n\n# The shop\n[shop]\n# Is it open?\nopen = false\n\n[[places]]\nx = 1\n";

    #[test]
    fn settings_and_their_comments() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, FILE).unwrap();
        let before = load(&file).unwrap();
        let about: Vec<_> = before.iter().map(|s| (s.path.join("."), s.about.as_str())).collect();
        let wanted = [
            ("port", "The port. Open it in your router."),
            ("name", ""),
            ("far", ""),
            ("fast", ""),
            ("names", ""),
            ("empty", ""),
            ("shop.open", "The shop Is it open?"),
        ];
        assert_eq!(about, wanted.map(|(a, b)| (a.to_string(), b)));
        let mut after = before.clone();
        after[0].content = Content::Whole(5);
        after[1].content = Content::Text("say \"hi\"".into());
        after[4].content = Content::Lines(vec!["c".into()]);
        after[5].content = Content::Other("[1, 2]".into());
        after[6].content = Content::Switch(true);
        // somebody else changes another setting meanwhile
        std::fs::write(&file, FILE.replace("4.5", "6.5")).unwrap();
        save(&file, &before, &after).unwrap();
        let wanted = FILE.replace("24454", "5").replace("\"a\"\n", "'say \"hi\"'\n").replace("4.5", "6.5").replace("[\"a\", \"b\"]", "[\"c\"]");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), wanted.replace("[]", "[1, 2]").replace("open = false", "open = true"));
        after[5].content = Content::Other("[1, ".into());
        assert!(save(&file, &before, &after).is_err());
    }
}
