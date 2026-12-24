//! Looks up names plugins use, with suggestions for mistyped ones.
use gourd_data::{State, id_of, parse_state, registry, strip_ns};
use gourd_plugin_types::NameKind;

fn table(kind: NameKind) -> (&'static str, &'static str) {
    match kind {
        NameKind::Item => ("item", "item"),
        NameKind::Block => ("block", "block"),
        NameKind::Entity => ("entity_type", "entity"),
        NameKind::Sound => ("sound_event", "sound"),
        NameKind::Particle => ("particle_type", "particle"),
        NameKind::Effect => ("mob_effect", "effect"),
        NameKind::Enchantment => ("enchantment", "enchantment"),
        NameKind::Biome => ("worldgen/biome", "biome"),
        NameKind::DamageType => ("damage_type", "damage type"),
    }
}
pub fn all(kind: NameKind) -> &'static [&'static str] {
    registry(table(kind).0)
}
/// The id of a name, or an error with a suggestion.
pub fn id(kind: NameKind, name: &str) -> Result<u16, String> {
    let (reg, what) = table(kind);
    id_of(reg, name).ok_or_else(|| unknown(what, name, registry(reg).iter().copied()))
}

pub fn state(text: &str) -> Result<State, String> {
    let name = text.split('[').next().unwrap_or(text);
    let block = id(NameKind::Block, name)?;
    parse_state(text).ok_or_else(|| {
        let b = gourd_data::block(block);
        let props: Vec<String> = b.props.iter().map(|p| format!("{}={}", p.name, p.values.join("|"))).collect();
        if props.is_empty() { format!("\"{name}\" has no properties") } else { format!("\"{text}\" is not right, {name} has: {}", props.join(", ")) }
    })
}

fn tags(registry: &str) -> Result<&'static gourd_data::Tags, String> {
    gourd_data::TAGS.get(registry).ok_or_else(|| "there are no groups of these".to_owned())
}
pub fn all_tags(kind: NameKind) -> Vec<&'static str> {
    let mut all: Vec<&str> = tags(table(kind).0).map_or(vec![], |t| t.keys().map(|k| k.as_str()).collect());
    all.sort_unstable();
    all
}
pub fn tag_contents(kind: NameKind, name: &str) -> Result<Vec<&'static str>, String> {
    let (reg, _) = table(kind);
    Ok(tag(reg, name)?.iter().map(|id| registry(reg)[*id as usize]).collect())
}
fn tag(registry: &str, name: &str) -> Result<&'static [u16], String> {
    let tags = tags(registry)?;
    let key = strip_ns(name.trim_start_matches('#'));
    tags.get(key).map(|v| &v[..]).ok_or_else(|| unknown("group", name, tags.keys().map(|k| k.as_str())))
}
/// Does a state match `name`, `name[some=property]` or `#tag`?
pub fn state_matches(s: State, pattern: &str) -> Result<bool, String> {
    if pattern.starts_with('#') {
        return Ok(tag("block", pattern)?.contains(&gourd_data::info(s).block));
    }
    let wanted = state(pattern)?;
    let props = pattern.split_once('[').map_or("", |p| p.1.trim_end_matches(']'));
    Ok(gourd_data::info(s).block == gourd_data::info(wanted).block
        && props.split(',').filter_map(|kv| kv.split_once('=')).all(|(k, _)| gourd_data::prop(s, k.trim()) == gourd_data::prop(wanted, k.trim())))
}
pub fn item_matches(item: &str, pattern: &str) -> Result<bool, String> {
    if pattern.starts_with('#') {
        return Ok(id_of("item", item).is_some_and(|i| tag("item", pattern).is_ok_and(|t| t.contains(&i))) || {
            tag("item", pattern)?;
            false
        });
    }
    Ok(id(NameKind::Item, pattern)? == id(NameKind::Item, item)?)
}

pub fn unknown<'a>(what: &str, name: &str, all: impl Iterator<Item = &'a str>) -> String {
    let hash = if name.starts_with('#') { "#" } else { "" };
    let wanted = strip_ns(name.trim_start_matches('#')).to_lowercase().replace([' ', '-'], "_");
    let mut best: Vec<(usize, &str)> = all.map(|n| (difference(&wanted, n), n)).collect();
    best.sort();
    let limit = (wanted.len() / 3).clamp(1, 4) * 2;
    let near: Vec<String> = best.iter().filter(|b| b.0 <= limit).take(3).map(|b| format!("\"{hash}{}\"", b.1)).collect();
    let hint = if near.is_empty() { String::new() } else { format!(". Did you mean {}?", near.join(" or ")) };
    format!("there is no {what} \"{name}\"{hint}")
}
/// Twice the edit distance (swapped neighbours count once), less if one name contains the other.
fn difference(a: &str, b: &str) -> usize {
    if a.len() >= 3 && (b.contains(a) || a.contains(b) && b.len() >= 3) {
        return 1 + a.len().abs_diff(b.len()) / 8;
    }
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len().abs_diff(b.len()) > 5 {
        return usize::MAX;
    }
    let mut rows = vec![(0..=b.len()).collect::<Vec<_>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let up = &rows[i - 1];
            let mut v = (up[j] + 1).min(row[j - 1] + 1).min(up[j - 1] + (a[i - 1] != b[j - 1]) as usize);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(rows[i - 2][j - 2] + 1);
            }
            row.push(v);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()] * 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions() {
        let e = |k, n| id(k, n).unwrap_err();
        assert!(e(NameKind::Item, "dimond_sword").contains("Did you mean \"diamond_sword\""), "{}", e(NameKind::Item, "dimond_sword"));
        assert!(e(NameKind::Entity, "zombei").contains("\"zombie\""));
        assert!(e(NameKind::Sound, "levelup").contains("\"entity.player.levelup\""));
        assert!(!e(NameKind::Item, "qqqqqqqqqqqqq").contains("mean"));
        assert!(id(NameKind::Item, "minecraft:diamond").is_ok());
        assert!(state("oak_log[axis=q]").unwrap_err().contains("axis=x|y|z"));
    }
    #[test]
    fn matching() {
        let log = parse_state("oak_log[axis=x]").unwrap();
        assert!(state_matches(log, "oak_log").unwrap());
        assert!(state_matches(log, "oak_log[axis=x]").unwrap());
        assert!(!state_matches(log, "oak_log[axis=y]").unwrap());
        assert!(state_matches(log, "#logs").unwrap());
        assert!(state_matches(log, "#lgos").unwrap_err().contains("\"#logs\""));
        assert!(item_matches("oak_log", "#logs").unwrap());
        assert!(!item_matches("diamond", "#logs").unwrap());
    }
}
