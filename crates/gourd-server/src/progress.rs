//! What players achieve: advancements, statistics and the recipe book.
//!
//! Whoever makes something happen calls [`trigger`] with the name of the vanilla criterion trigger and the facts about
//! it, and [`count`] for statistics. The rest is up to the data: `tree.rs` knows which criteria wait for a trigger,
//! `predicate.rs` whether their conditions are met. Clients are told once per tick.
mod predicate;
pub mod recipes;
pub mod stats;
pub mod tree;
mod watch;

pub use predicate::{Blow, Facts};
pub use stats::{Kind, Stat};
pub use watch::{
    Harm, arrow_kills, blasted, bolt, changed_dim, clicked, fished, harvested, hurt, killed, landed, made, mounted, moved, placed, reset, resisted,
    struck, summoned, used_on, used_recipe,
};

use crate::entity::EntityId;
use crate::player::Player;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{DATA_VERSION, strip_ns};
use gourd_protocol::{ItemStack, Packet, Reader, Text};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
pub use tree::TREE;

/// Progress of one player.
#[derive(Default)]
pub struct Progress {
    /// When each criterion was met, in seconds since 1970, by advancement.
    done: HashMap<usize, Vec<Option<i64>>>,
    /// Advancements the client knows.
    visible: HashSet<usize>,
    /// Advancements with news for the client.
    changed: BTreeSet<usize>,
    /// Whether the next packet comes with toasts.
    quiet: bool,
    greeted: bool,
    tab: Option<usize>,
    pub stats: stats::Stats,
    pub recipes: recipes::RecipeBook,
    watched: watch::Watched,
}

impl Progress {
    pub fn is_done(&self, a: usize) -> bool {
        self.done.get(&a).is_some_and(|c| TREE.all[a].requirements.iter().all(|g| g.iter().any(|i| c[*i].is_some())))
    }
    fn has(&self, a: usize, criterion: usize) -> bool {
        self.done.get(&a).is_some_and(|c| c[criterion].is_some())
    }
    /// Is there anything left to achieve with a trigger? Saves looking for facts nobody needs.
    pub fn waits_for(&self, trigger: &str) -> bool {
        TREE.waiting(trigger, 0, "").any(|(a, c)| !self.has(a, c) && !self.is_done(a))
    }
    /// A condition on an advancement: done or not, or a map of its criteria.
    pub fn fits(&self, id: &str, want: &Value) -> bool {
        let Some(a) = TREE.find(id) else { return false };
        match want {
            Value::Bool(b) => self.is_done(a) == *b,
            Value::Object(o) => o.iter().all(|(name, want)| {
                let c = TREE.all[a].criteria.iter().position(|c| c.name == name);
                c.is_some_and(|c| Some(self.has(a, c)) == want.as_bool())
            }),
            _ => false,
        }
    }

    fn to_json(&self) -> Value {
        let mut out = Map::new();
        let mut all: Vec<_> = self.done.iter().filter(|(_, c)| c.iter().any(Option::is_some)).collect();
        all.sort();
        for (a, times) in all {
            let criteria = TREE.all[*a].criteria.iter().zip(times);
            let met: Map<_, _> = criteria.filter_map(|(c, t)| Some((c.name.to_owned(), crate::access::format_date((*t)?).into()))).collect();
            out.insert(format!("minecraft:{}", TREE.all[*a].id), json!({ "criteria": met, "done": self.is_done(*a) }));
        }
        out.insert("DataVersion".into(), DATA_VERSION.into());
        Value::Object(out)
    }
    fn read_json(&mut self, v: &Value) {
        for (id, v) in v.as_object().into_iter().flatten() {
            let Some(a) = TREE.find(id) else { continue };
            for (name, time) in v["criteria"].as_object().into_iter().flatten() {
                if let Some(c) = TREE.all[a].criteria.iter().position(|c| c.name == name) {
                    let time = time.as_str().and_then(crate::access::parse_date).unwrap_or(0);
                    self.done.entry(a).or_insert_with(|| vec![None; TREE.all[a].criteria.len()])[c] = Some(time);
                }
            }
        }
    }

    /// The packet with everything that changed, if anything did.
    fn update(&mut self) -> Option<Packet> {
        let first = !std::mem::replace(&mut self.greeted, true);
        if !first && self.changed.is_empty() {
            return None;
        }
        let visible = TREE.visible(|a| self.is_done(a));
        // parents first, so that clients can hang children onto them
        let mut added: Vec<usize> = visible.difference(&self.visible).copied().collect();
        added.sort_by_key(|a| (TREE.above(*a).count(), *a));
        let removed: Vec<usize> = self.visible.difference(&visible).copied().collect();
        let news: BTreeSet<usize> =
            std::mem::take(&mut self.changed).into_iter().filter(|a| visible.contains(a)).chain(added.iter().copied()).collect();
        self.visible = visible;
        let quiet = std::mem::take(&mut self.quiet);
        if !first && added.is_empty() && removed.is_empty() && news.is_empty() {
            return None;
        }
        let full = |a: usize| format!("minecraft:{}", TREE.all[a].id);
        let p = Packet::new(s2c::UPDATE_ADVANCEMENTS).bool(first).list(added.into_iter(), |p, a| TREE.all[a].write(p));
        let p = p.list(removed.into_iter(), |p, a| p.string(&full(a))).list(news.into_iter(), |p, a| {
            let times = self.done.get(&a);
            p.string(&full(a))
                .list(TREE.all[a].criteria.iter().enumerate(), |p, (i, c)| p.string(c.name).option(times.and_then(|t| t[i]), |p, t| p.i64(t * 1000)))
        });
        Some(p.bool(!quiet))
    }
}

/// Something happened that advancements may wait for.
pub fn trigger(s: &mut Server, player: EntityId, kind: &str, f: Facts) {
    let Some(p) = s.players.get(&player) else { return };
    let open = |(a, c): &(usize, usize)| !p.progress.has(*a, *c) && !p.progress.is_done(*a);
    let waiting = TREE.waiting(kind, f.item.map_or(0, |i| i.id), f.name).filter(open);
    let met: Vec<_> = waiting.filter(|(a, c)| predicate::met(s, player, TREE.all[*a].criteria[*c].conditions, &f)).collect();
    for (a, c) in met {
        grant(s, player, a, c);
    }
}

/// Meets a criterion, whatever its conditions. False if it already was.
pub fn grant(s: &mut Server, player: EntityId, a: usize, criterion: usize) -> bool {
    let Some(p) = s.players.get_mut(&player) else { return false };
    let g = &mut p.progress;
    if g.has(a, criterion) {
        return false;
    }
    let before = g.is_done(a);
    g.done.entry(a).or_insert_with(|| vec![None; TREE.all[a].criteria.len()])[criterion] = Some(crate::access::now());
    g.changed.insert(a);
    if !before && g.is_done(a) {
        completed(s, player, a);
    }
    true
}
/// Takes a criterion back. False if it wasn't met.
pub fn revoke(s: &mut Server, player: EntityId, a: usize, criterion: usize) -> bool {
    let Some(g) = s.players.get_mut(&player).map(|p| &mut p.progress) else { return false };
    let had = g.done.get_mut(&a).is_some_and(|c| c[criterion].take().is_some());
    if had {
        g.changed.insert(a);
        // what is still in the inventory counts again
        g.watched.forget_items();
    }
    had
}

/// Rewards and the message in chat.
fn completed(s: &mut Server, player: EntityId, a: usize) {
    let a = &TREE.all[a];
    let r = a.rewards;
    let strings = |v: &'static Value| v.as_array().into_iter().flatten().filter_map(Value::as_str);
    if let Some(xp) = r["experience"].as_i64() {
        crate::survival::add_xp(s, player, xp as i32);
    }
    for table in strings(&r["loot"]) {
        for i in crate::loot::roll(strip_ns(table), Default::default()) {
            s.give(player, i);
        }
    }
    recipes::unlock(s, player, strings(&r["recipes"]));
    if a.display.is_some() {
        crate::plugins::hooks::advancement(s, player, &a.id);
    }
    let Some(d) = a.display.as_ref().filter(|d| d.announce && s.rules.show_advancement_messages) else { return };
    let name = crate::survival::display_name(s, player);
    s.broadcast_message(Text::translate(&format!("chat.type.advancement.{}", d.frame), [name, a.title()]));
}

impl tree::Advancement {
    /// `[Name]` with the description on hover, as in chat messages.
    pub fn title(&self) -> Text {
        let Some(d) = &self.display else { return format!("minecraft:{}", self.id).into() };
        let color = if d.frame == "challenge" { "dark_purple" } else { "green" };
        let hover = json!({ "text": "", "color": color, "extra": [d.title.0, "\n", d.description.0] });
        Text(
            json!({ "translate": "chat.square_brackets", "with": [d.title.0], "color": color, "hover_event": { "action": "show_text", "value": hover } }),
        )
    }
}

/// Adds to a statistic.
pub fn award(s: &mut Server, player: EntityId, stat: Stat, amount: i32) {
    if let Some(p) = s.players.get_mut(&player).filter(|_| amount != 0) {
        p.progress.stats.add(stat, amount);
        s.scoreboard.count_stat(&p.profile.name, stat, amount);
    }
}
/// Adds to a general statistic, e.g. `count(s, id, "jump", 1)`.
pub fn count(s: &mut Server, player: EntityId, name: &str, amount: i32) {
    award(s, player, Stat::custom(name), amount);
}
/// Counts one use of an item.
pub fn used(s: &mut Server, player: EntityId, item: u16) {
    award(s, player, Stat::new(Kind::Used, item), 1);
}

fn paths(uuid: uuid::Uuid) -> [String; 2] {
    ["advancements", "stats"].map(|k| format!("players/{k}/{uuid}.json"))
}
/// Restores progress of a joining player. The recipe book is part of the player's data.
pub fn load(s: &Server, p: &mut Player) {
    let read = |path: &str| -> Value {
        let text = s.storage.read_text(path).unwrap_or_else(|e| {
            tracing::error!("could not read {path}: {e:#}");
            None
        });
        let damaged = |e: &serde_json::Error| {
            tracing::error!("{path} is damaged: {e}");
            if let Err(e) = s.storage.set_aside(path) {
                tracing::error!("could not keep it: {e:#}");
            }
        };
        text.and_then(|t| serde_json::from_str(&t).inspect_err(damaged).ok()).unwrap_or_default()
    };
    let [advancements, stats] = paths(p.profile.uuid);
    p.progress.read_json(&read(&advancements));
    p.progress.stats = stats::Stats::from_json(&read(&stats));
}
pub fn save(s: &Server, player: EntityId) {
    let Some(p) = s.players.get(&player) else { return };
    let files = [serde_json::to_string_pretty(&p.progress.to_json()), serde_json::to_string(&p.progress.stats.to_json())];
    for (path, text) in paths(p.profile.uuid).into_iter().zip(files) {
        if let Err(e) = text.map_err(Into::into).and_then(|t| s.storage.write_text(&path, t)) {
            tracing::error!("could not save {path}: {e:#}");
        }
    }
}

/// Watches what players do and tells them about their progress.
pub fn tick(s: &mut Server) {
    let ids: Vec<EntityId> = s.players.keys().copied().collect();
    for id in ids {
        s.contained(crate::contain::Culprit::Player(id), |s| {
            watch::tick(s, id);
            if let Some(p) = s.players.get_mut(&id)
                && let Some(packet) = p.progress.update()
            {
                p.conn.send(packet);
            }
        });
    }
}

/// `seen_advancements`: the player opened the screen at a tab, or closed it.
pub fn seen(s: &mut Server, player: EntityId, r: &mut Reader) -> anyhow::Result<()> {
    if r.varint()? != 0 {
        return Ok(());
    }
    let tab = TREE.find(&r.string(256)?).filter(|a| TREE.all[*a].parent.is_none() && TREE.all[*a].display.is_some());
    if let Some(p) = s.players.get_mut(&player).filter(|p| p.progress.tab != tab) {
        p.progress.tab = tab;
        let name = tab.map(|t| format!("minecraft:{}", TREE.all[t].id));
        p.send(Packet::new(s2c::SELECT_ADVANCEMENTS_TAB).option(name, |p, n| p.string(&n)));
    }
    Ok(())
}
/// The client opened the statistics screen.
pub fn send_stats(s: &mut Server, player: EntityId) {
    if let Some(p) = s.players.get_mut(&player) {
        let packet = p.progress.stats.packet();
        p.send(packet);
    }
}

/// Grants or revokes whole advancements, as `/advancement` does. Returns how many changed.
pub fn change(s: &mut Server, player: EntityId, list: &[usize], give: bool, quiet: bool) -> usize {
    let mut n = 0;
    for &a in list {
        let Some(p) = s.players.get(&player) else { return n };
        if give && p.progress.is_done(a) {
            continue;
        }
        let act = if give { grant } else { revoke };
        // all of them, not just until the first one works
        let changed = (0..TREE.all[a].criteria.len()).filter(|c| act(s, player, a, *c)).count();
        n += (changed > 0) as usize;
    }
    if let Some(p) = s.players.get_mut(&player).filter(|_| quiet) {
        p.progress.quiet = true;
    }
    n
}

/// Whether two stacks are the same down to the count, without comparing components needlessly.
fn same(a: &ItemStack, b: &ItemStack) -> bool {
    a.is_empty() && b.is_empty() || a == b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn met(p: &mut Progress, a: usize, c: usize) {
        p.done.entry(a).or_insert_with(|| vec![None; TREE.all[a].criteria.len()])[c] = Some(1_709_210_096);
        p.changed.insert(a);
    }

    #[test]
    fn files() {
        let mut p = Progress::default();
        let diet = TREE.find("husbandry/balanced_diet").unwrap();
        met(&mut p, diet, 0);
        met(&mut p, TREE.find("story/root").unwrap(), 0);
        let v = p.to_json();
        assert_eq!(v["minecraft:story/root"], json!({"criteria": {"crafting_table": "2024-02-29 12:34:56 +0000"}, "done": true}));
        assert_eq!(v["minecraft:husbandry/balanced_diet"]["done"], false);
        let mut back = Progress::default();
        back.read_json(&v);
        assert_eq!(back.done, p.done);
        back.read_json(&json!({"minecraft:nope": {"criteria": {"x": "y"}}, "minecraft:story/root": 3, "DataVersion": 1}));
        assert_eq!(back.done, p.done);
        let name = TREE.all[diet].criteria[0].name;
        assert!(p.fits("minecraft:husbandry/balanced_diet", &json!({name: true})) && p.fits("story/root", &json!(true)));
        assert!(!p.fits("story/root", &json!(false)) && !p.fits("nope", &json!(false)));
    }
    #[test]
    fn packets_only_when_something_changed() {
        let mut p = Progress::default();
        assert!(p.update().is_some() && p.update().is_none());
        met(&mut p, TREE.find("story/root").unwrap(), 0);
        assert!(p.update().is_some() && p.visible.len() > 2 && p.update().is_none());
        // progress on something out of sight stays a secret
        met(&mut p, TREE.find("husbandry/balanced_diet").unwrap(), 0);
        assert!(p.update().is_none());
    }
}
