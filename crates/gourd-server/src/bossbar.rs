//! Boss bars: those of bosses, plugins and `/bossbar`.
//!
//! Change a [`Bar`] in [`BossBars`] in any way; clients hear about it at the end of the tick.
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Nbt, Packet, Text, compound};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

pub const COLORS: [&str; 7] = ["pink", "blue", "red", "green", "yellow", "purple", "white"];
/// Chat colours that go with [`COLORS`].
const TEXT_COLORS: [&str; 7] = ["red", "blue", "dark_red", "green", "yellow", "dark_blue", "white"];
pub const STYLES: [&str; 5] = ["progress", "notched_6", "notched_10", "notched_12", "notched_20"];

/// What clients see.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub name: Text,
    /// 0 to 1.
    pub progress: f32,
    /// Index into [`COLORS`].
    pub color: u8,
    /// Index into [`STYLES`].
    pub style: u8,
    pub darken_sky: bool,
    pub boss_music: bool,
    pub fog: bool,
}
#[derive(Clone, Debug)]
pub struct Bar {
    pub look: Look,
    pub visible: bool,
    /// Accounts it is shown to, online or not.
    pub players: HashSet<Uuid>,
    /// Shown to everyone, whoever is in `players`.
    pub everyone: bool,
    /// Accounts it is not shown to even then.
    pub hidden: HashSet<Uuid>,
    /// Set for bars of `/bossbar`, which are saved with the world.
    pub custom: Option<Custom>,
    /// What clients know, and which.
    sent: Look,
    seen_by: HashSet<EntityId>,
}
#[derive(Clone, Debug)]
pub struct Custom {
    /// With namespace.
    pub id: String,
    pub value: i32,
    pub max: i32,
}
impl Bar {
    pub fn new(name: Text) -> Self {
        let look = Look { name, progress: 1.0, color: 6, style: 0, darken_sky: false, boss_music: false, fog: false };
        Bar {
            sent: look.clone(),
            look,
            visible: true,
            players: HashSet::new(),
            everyone: false,
            hidden: HashSet::new(),
            custom: None,
            seen_by: HashSet::new(),
        }
    }
    pub fn show_to(&mut self, account: Uuid) {
        self.hidden.remove(&account);
        self.players.insert(account);
    }
    pub fn hide_from(&mut self, account: Uuid) {
        self.players.remove(&account);
        if self.everyone {
            self.hidden.insert(account);
        }
    }
    /// Sets value and maximum of a custom bar, and with them the progress.
    pub fn set_value(&mut self, value: i32, max: i32) {
        self.look.progress = (value as f32 / max.max(1) as f32).clamp(0.0, 1.0);
        if let Some(c) = &mut self.custom {
            (c.value, c.max) = (value, max);
        }
    }
    /// The name in brackets, as shown in command output.
    pub fn title(&self) -> Text {
        let mut t = Text::plain("[").append(self.look.name.clone()).append("]".into()).color(TEXT_COLORS[self.look.color as usize % 7]);
        if let Some(c) = &self.custom {
            t.0["hover_event"] = serde_json::json!({ "action": "show_text", "value": c.id });
            t.0["insertion"] = c.id.as_str().into();
        }
        t
    }
}
impl Look {
    fn flags(&self) -> u8 {
        self.darken_sky as u8 | (self.boss_music as u8) << 1 | (self.fog as u8) << 2
    }
}

/// Every bar by its id on the wire.
#[derive(Default)]
pub struct BossBars {
    bars: HashMap<Uuid, Bar>,
    /// Bars that are gone, and who still sees them.
    removed: Vec<(Uuid, HashSet<EntityId>)>,
}
impl BossBars {
    pub fn add(&mut self, bar: Bar) -> Uuid {
        let id = Uuid::new_v4();
        self.bars.insert(id, bar);
        id
    }
    pub fn get(&self, id: Uuid) -> Option<&Bar> {
        self.bars.get(&id)
    }
    pub fn get_mut(&mut self, id: Uuid) -> Option<&mut Bar> {
        self.bars.get_mut(&id)
    }
    pub fn remove(&mut self, id: Uuid) -> Option<Bar> {
        let bar = self.bars.remove(&id)?;
        self.removed.push((id, bar.seen_by.clone()));
        Some(bar)
    }
    /// Bars of `/bossbar` by name.
    pub fn custom(&self) -> BTreeMap<&str, Uuid> {
        self.bars.iter().filter_map(|(u, b)| Some((b.custom.as_ref()?.id.as_str(), *u))).collect()
    }
    /// A bar of `/bossbar`; the id has a namespace.
    pub fn find(&self, id: &str) -> Option<Uuid> {
        self.bars.iter().find(|(_, b)| b.custom.as_ref().is_some_and(|c| c.id == id)).map(|b| *b.0)
    }

    pub fn load(saved: Option<Nbt>) -> Self {
        let mut out = Self::default();
        let Some(Nbt::Compound(all)) = saved else { return out };
        for (id, n) in all {
            let flag = |k| n.i64(k) == Some(1);
            let index = |k, names: &[&str], default| names.iter().position(|v| Some(*v) == n.str(k)).unwrap_or(default) as u8;
            let mut bar = Bar::new(n.get("Name").map_or("".into(), Text::from_nbt));
            bar.look.color = index("Color", &COLORS, 6);
            bar.look.style = index("Overlay", &STYLES, 0);
            (bar.look.darken_sky, bar.look.boss_music, bar.look.fog) = (flag("DarkenScreen"), flag("PlayBossMusic"), flag("CreateWorldFog"));
            bar.visible = flag("Visible");
            bar.players = n.get("Players").map_or(&[][..], Nbt::as_list).iter().filter_map(Nbt::as_uuid).collect();
            bar.custom = Some(Custom { id, value: 0, max: 100 });
            bar.set_value(n.i64("Value").unwrap_or(0) as i32, n.i64("Max").unwrap_or(100) as i32);
            out.add(bar);
        }
        out
    }
    pub fn save(&self) -> Nbt {
        let custom = self.bars.values().filter_map(|b| Some((b, b.custom.as_ref()?)));
        let mut all: Vec<_> = custom
            .map(|(b, c)| {
                let players: Vec<Nbt> = b.players.iter().map(|u| Nbt::from(*u)).collect();
                let n = compound! {
                    "Name" => b.look.name.to_nbt(),
                    "Visible" => b.visible,
                    "Value" => c.value,
                    "Max" => c.max,
                    "Color" => COLORS[b.look.color as usize % 7],
                    "Overlay" => STYLES[b.look.style as usize % 5],
                    "DarkenScreen" => b.look.darken_sky,
                    "PlayBossMusic" => b.look.boss_music,
                    "CreateWorldFog" => b.look.fog,
                    "Players" => players,
                };
                (c.id.clone(), n)
            })
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        Nbt::Compound(all)
    }
}

/// Shows, updates and hides bars.
pub fn tick(s: &mut Server) {
    let packet = |id: Uuid, op: i32| Packet::new(s2c::BOSS_EVENT).uuid(id).varint(op);
    for (id, seen_by) in s.bossbars.removed.drain(..) {
        seen_by.iter().filter_map(|p| s.players.get(p)).for_each(|p| p.send(packet(id, 1)));
    }
    for (&id, bar) in &mut s.bossbars.bars {
        let (old, new) = (&bar.sent, &bar.look);
        let mut updates = vec![];
        if old.progress != new.progress {
            updates.push(packet(id, 2).f32(new.progress).build());
        }
        if old.name != new.name {
            updates.push(packet(id, 3).text(&new.name).build());
        }
        if (old.color, old.style) != (new.color, new.style) {
            updates.push(packet(id, 4).varint(new.color as i32).varint(new.style as i32).build());
        }
        if old.flags() != new.flags() {
            updates.push(packet(id, 5).u8(new.flags()).build());
        }
        if !updates.is_empty() {
            bar.sent = bar.look.clone();
        }
        bar.seen_by.retain(|p| s.players.contains_key(p));
        for (pid, p) in &s.players {
            let wanted = bar.visible && (bar.players.contains(&p.profile.uuid) || bar.everyone && !bar.hidden.contains(&p.profile.uuid));
            match (bar.seen_by.contains(pid), wanted) {
                (true, true) => updates.iter().for_each(|u| p.conn.send_bytes(u.clone())),
                (false, true) => {
                    let l = &bar.look;
                    let k = packet(id, 0).text(&l.name).f32(l.progress).varint(l.color as i32).varint(l.style as i32).u8(l.flags());
                    p.send(k);
                    bar.seen_by.insert(*pid);
                }
                (true, false) => {
                    p.send(packet(id, 1));
                    bar.seen_by.remove(pid);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_like_vanilla() {
        let mut bars = BossBars::default();
        let mut bar = Bar::new(Text::plain("Boss").color("red"));
        (bar.look.color, bar.look.style, bar.visible) = (2, 4, false);
        bar.players.insert(Uuid::from_u128(7));
        bar.custom = Some(Custom { id: "my:bar".into(), value: 0, max: 100 });
        bar.set_value(5, 20);
        bars.add(bar);
        bars.add(Bar::new("not saved".into()));
        let saved = bars.save();
        let n = saved.get("my:bar").unwrap();
        assert_eq!((n.str("Color"), n.str("Overlay"), n.i64("Max")), (Some("red"), Some("notched_20"), Some(20)));
        let back = BossBars::load(Some(saved.clone()));
        assert_eq!((back.save(), back.bars.len()), (saved, 1));
        let bar = back.get(back.find("my:bar").unwrap()).unwrap();
        assert!(bar.look.progress == 0.25 && !bar.visible && bar.look.name.to_plain() == "Boss");
    }
}
