//! Objectives, scores and teams, as one state for the whole server.
//!
//! Every method that changes something queues the packets for it; [`tick`] sends them to everybody. Clients only know
//! objectives that are shown somewhere. Scores belong to names: of players, uuids of other entities, or made up ones.
use crate::entity::EntityId;
use crate::progress::Stat;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Nbt, Packet, Text, compound};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Display slots in wire order; the last 16 are only seen by teams of that colour.
pub const SLOTS: [&str; 19] = [
    "list",
    "sidebar",
    "below_name",
    "sidebar.team.black",
    "sidebar.team.dark_blue",
    "sidebar.team.dark_green",
    "sidebar.team.dark_aqua",
    "sidebar.team.dark_red",
    "sidebar.team.dark_purple",
    "sidebar.team.gold",
    "sidebar.team.gray",
    "sidebar.team.dark_gray",
    "sidebar.team.blue",
    "sidebar.team.green",
    "sidebar.team.aqua",
    "sidebar.team.red",
    "sidebar.team.light_purple",
    "sidebar.team.yellow",
    "sidebar.team.white",
];
/// Criteria without a colour or statistic, and whether only the game may change such scores.
pub const CRITERIA: [(&str, bool); 11] = [
    ("dummy", false),
    ("trigger", false),
    ("deathCount", false),
    ("playerKillCount", false),
    ("totalKillCount", false),
    ("health", true),
    ("food", true),
    ("air", true),
    ("armor", true),
    ("xp", true),
    ("level", true),
];
pub const VISIBILITY: [&str; 4] = ["always", "never", "hideForOtherTeams", "hideForOwnTeam"];
pub const COLLISION: [&str; 4] = ["always", "never", "pushOtherTeams", "pushOwnTeam"];

/// How a number is shown.
#[derive(Clone, Debug, PartialEq)]
pub enum Format {
    Blank,
    /// Style properties of a text.
    Styled(serde_json::Value),
    Fixed(Text),
}
impl Format {
    fn write(this: &Option<Format>, p: Packet) -> Packet {
        let p = p.bool(this.is_some());
        match this {
            None => p,
            Some(Format::Blank) => p.varint(0),
            Some(Format::Styled(s)) => p.varint(1).nbt(&Nbt::from_json(s)),
            Some(Format::Fixed(t)) => p.varint(2).text(t),
        }
    }
    fn save(&self) -> Nbt {
        let (kind, mut n) = match self {
            Format::Blank => ("minecraft:blank", compound! {}),
            Format::Styled(s) => ("minecraft:styled", Nbt::from_json(s)),
            Format::Fixed(t) => ("minecraft:fixed", compound! { "value" => t.to_nbt() }),
        };
        n.set("type", kind);
        n
    }
    fn load(n: &Nbt) -> Option<Format> {
        Some(match gourd_data::strip_ns(n.str("type")?) {
            "blank" => Format::Blank,
            "fixed" => Format::Fixed(Text::from_nbt(n.get("value")?)),
            "styled" => {
                let mut style = n.clone();
                style.remove("type");
                Format::Styled(style.to_json())
            }
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Objective {
    pub criteria: String,
    /// The statistic it counts, if `criteria` is one.
    stat: Option<Stat>,
    pub title: Text,
    /// Shows hearts instead of numbers in the player list.
    pub hearts: bool,
    /// Scores follow the display name of their owner.
    pub auto_display: bool,
    pub format: Option<Format>,
}
impl Objective {
    pub fn read_only(&self) -> bool {
        CRITERIA.iter().any(|c| c.0 == self.criteria && c.1)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Score {
    pub value: i32,
    /// Whether `/trigger` may not change it.
    pub locked: bool,
    pub display: Option<Text>,
    pub format: Option<Format>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Team {
    pub title: Text,
    pub prefix: Text,
    pub suffix: Text,
    /// Index into [`Text::COLORS`].
    pub color: Option<u8>,
    pub friendly_fire: bool,
    pub see_invisible: bool,
    /// Indices into [`VISIBILITY`].
    pub name_tags: u8,
    pub death_messages: u8,
    /// Index into [`COLLISION`].
    pub collision: u8,
    members: BTreeSet<String>,
}
impl Team {
    pub fn members(&self) -> &BTreeSet<String> {
        &self.members
    }
    /// A name the way it is shown for members of this team.
    pub fn decorate(&self, name: Text) -> Text {
        let t = Text::plain("").append(self.prefix.clone()).append(name).append(self.suffix.clone());
        self.color.map_or(t.clone(), |c| t.color(Text::COLORS[c as usize % 16]))
    }
}

#[derive(Default)]
pub struct Scoreboard {
    objectives: BTreeMap<String, Objective>,
    /// Objective -> owner -> score.
    scores: BTreeMap<String, BTreeMap<String, Score>>,
    shown: [Option<String>; SLOTS.len()],
    teams: BTreeMap<String, Team>,
    team_of: BTreeMap<String, String>,
    queue: Vec<Packet>,
    /// Lists of lines that single players see instead of the objective in the sidebar.
    sidebars: HashMap<EntityId, Sidebar>,
    sidebar_changed: bool,
}
#[derive(Clone, Debug, PartialEq)]
struct Sidebar {
    title: Text,
    lines: Vec<Text>,
}
const SIDEBAR: usize = 1;
/// Objective behind the sidebars of single players.
const OWN_SIDEBAR: &str = "gourd_sidebar";
const MAX_LINES: usize = 15;

/// Method numbers shared by objective and team packets.
const ADD: u8 = 0;
const REMOVE: u8 = 1;
const CHANGE: u8 = 2;
const JOIN: u8 = 3;
const LEAVE: u8 = 4;

impl Scoreboard {
    pub fn objectives(&self) -> &BTreeMap<String, Objective> {
        &self.objectives
    }
    pub fn objective(&self, name: &str) -> Option<&Objective> {
        self.objectives.get(name)
    }
    /// False if the name is taken.
    pub fn add_objective(&mut self, name: &str, criteria: &str, title: Text) -> bool {
        if self.objectives.contains_key(name) {
            return false;
        }
        let o = Objective {
            criteria: criteria.into(),
            stat: Stat::parse(criteria),
            title,
            hearts: criteria == "health",
            auto_display: false,
            format: None,
        };
        self.objectives.insert(name.into(), o);
        self.scores.insert(name.into(), BTreeMap::new());
        true
    }
    pub fn remove_objective(&mut self, name: &str) -> bool {
        for slot in 0..SLOTS.len() {
            if self.shown[slot].as_deref() == Some(name) {
                self.show(slot, None);
            }
        }
        self.scores.remove(name);
        self.objectives.remove(name).is_some()
    }
    /// Changes title, style... of an objective.
    pub fn edit_objective(&mut self, name: &str, f: impl FnOnce(&mut Objective)) {
        let Some(o) = self.objectives.get_mut(name) else { return };
        f(o);
        if self.visible(name) {
            self.queue.push(self.objective_packet(name, CHANGE));
        }
    }
    /// Shows an objective in one of the [`SLOTS`], or nothing.
    pub fn show(&mut self, slot: usize, objective: Option<&str>) {
        let objective = objective.filter(|o| self.objectives.contains_key(*o)).map(str::to_owned);
        if self.shown[slot] == objective {
            return;
        }
        let known = objective.as_deref().is_some_and(|o| self.visible(o));
        let old = std::mem::replace(&mut self.shown[slot], objective.clone());
        if let Some(o) = &objective
            && !known
        {
            let all = self.introduce(o);
            self.queue.extend(all);
        }
        self.sidebar_changed |= slot == SIDEBAR;
        self.queue.push(Packet::new(s2c::SET_DISPLAY_OBJECTIVE).varint(slot as i32).string(objective.as_deref().unwrap_or("")));
        if let Some(old) = old.filter(|o| !self.visible(o)) {
            self.queue.push(Packet::new(s2c::SET_OBJECTIVE).string(&old).u8(REMOVE));
        }
    }
    pub fn shown(&self, slot: usize) -> Option<&str> {
        self.shown[slot].as_deref()
    }
    fn visible(&self, objective: &str) -> bool {
        self.shown.iter().flatten().any(|o| o == objective)
    }

    pub fn score(&self, owner: &str, objective: &str) -> Option<&Score> {
        self.scores.get(objective)?.get(owner)
    }
    pub fn get(&self, owner: &str, objective: &str) -> Option<i32> {
        self.score(owner, objective).map(|s| s.value)
    }
    /// Scores of an objective by owner.
    pub fn scores(&self, objective: &str) -> impl Iterator<Item = (&str, &Score)> {
        self.scores.get(objective).into_iter().flatten().map(|(n, s)| (n.as_str(), s))
    }
    pub fn scores_of(&self, owner: &str) -> impl Iterator<Item = (&str, i32)> {
        self.scores.iter().filter_map(move |(o, all)| Some((o.as_str(), all.get(owner)?.value)))
    }
    /// Everyone who has a score.
    pub fn owners(&self) -> BTreeSet<&str> {
        self.scores.values().flat_map(|s| s.keys().map(String::as_str)).collect()
    }
    /// Changes a score, creating it at 0. Does nothing for unknown objectives.
    pub fn edit_score(&mut self, owner: &str, objective: &str, f: impl FnOnce(&mut Score)) {
        let Some(all) = self.scores.get_mut(objective) else { return };
        let old = all.get(owner).cloned();
        let mut score = old.clone().unwrap_or(Score { value: 0, locked: true, display: None, format: None });
        f(&mut score);
        if old.as_ref() == Some(&score) {
            return;
        }
        all.insert(owner.into(), score);
        if self.visible(objective) {
            self.queue.push(self.score_packet(owner, objective));
        }
    }
    pub fn set(&mut self, owner: &str, objective: &str, value: i32) {
        self.edit_score(owner, objective, |s| s.value = value);
    }
    pub fn add(&mut self, owner: &str, objective: &str, by: i32) {
        self.edit_score(owner, objective, |s| s.value = s.value.wrapping_add(by));
    }
    /// Removes one score, or all of an owner.
    pub fn reset(&mut self, owner: &str, objective: Option<&str>) {
        let visible = self.shown.iter().flatten().any(|o| objective.is_none_or(|x| x == o));
        let mut removed = false;
        for (_, all) in self.scores.iter_mut().filter(|(o, _)| objective.is_none_or(|x| x == *o)) {
            removed |= all.remove(owner).is_some();
        }
        if removed && visible {
            let p = Packet::new(s2c::RESET_SCORE).string(owner).bool(objective.is_some());
            self.queue.push(objective.iter().fold(p, |p, o| p.string(o)));
        }
    }
    /// Something happened that counts for a criterion such as `deathCount` or `minecraft.mined:minecraft.stone`.
    pub fn count(&mut self, owner: &str, criteria: &str, by: i32) {
        for name in self.with_criteria(criteria) {
            self.add(owner, &name, by);
        }
    }
    /// The same for a statistic. Called very often, so the usual case that nobody counts it is cheap.
    pub fn count_stat(&mut self, owner: &str, stat: Stat, by: i32) {
        if self.objectives.values().any(|o| o.stat == Some(stat)) {
            self.count(owner, &stat.criterion(), by);
        }
    }
    fn with_criteria(&self, criteria: &str) -> Vec<String> {
        self.objectives.iter().filter(|o| o.1.criteria == criteria).map(|o| o.0.clone()).collect()
    }

    pub fn teams(&self) -> &BTreeMap<String, Team> {
        &self.teams
    }
    pub fn team(&self, name: &str) -> Option<&Team> {
        self.teams.get(name)
    }
    /// Name and settings of the team of a player or entity.
    pub fn team_of(&self, member: &str) -> Option<(&str, &Team)> {
        let name = self.team_of.get(member)?;
        Some((name, self.teams.get(name)?))
    }
    pub fn add_team(&mut self, name: &str) -> bool {
        if self.teams.contains_key(name) {
            return false;
        }
        let team = Team {
            title: name.into(),
            prefix: "".into(),
            suffix: "".into(),
            color: None,
            friendly_fire: true,
            see_invisible: true,
            name_tags: 0,
            death_messages: 0,
            collision: 0,
            members: BTreeSet::new(),
        };
        self.teams.insert(name.into(), team);
        self.queue.push(self.team_packet(name, ADD, &[]));
        true
    }
    pub fn remove_team(&mut self, name: &str) -> bool {
        let Some(team) = self.teams.remove(name) else { return false };
        for m in &team.members {
            self.team_of.remove(m);
        }
        self.queue.push(self.team_packet(name, REMOVE, &[]));
        true
    }
    pub fn edit_team(&mut self, name: &str, f: impl FnOnce(&mut Team)) {
        let Some(team) = self.teams.get_mut(name) else { return };
        let old = team.clone();
        f(team);
        if *team != old {
            self.queue.push(self.team_packet(name, CHANGE, &[]));
        }
    }
    /// Moves someone into a team, out of the one they are in. False if they were in it already.
    pub fn join(&mut self, member: &str, team: &str) -> bool {
        if !self.teams.contains_key(team) || self.team_of.get(member).is_some_and(|t| t == team) {
            return false;
        }
        self.leave(member);
        self.teams.get_mut(team).expect("checked").members.insert(member.into());
        self.team_of.insert(member.into(), team.into());
        self.queue.push(self.team_packet(team, JOIN, &[member]));
        true
    }
    pub fn leave(&mut self, member: &str) -> bool {
        let Some(team) = self.team_of.remove(member) else { return false };
        if let Some(t) = self.teams.get_mut(&team) {
            t.members.remove(member);
        }
        self.queue.push(self.team_packet(&team, LEAVE, &[member]));
        true
    }

    fn objective_packet(&self, name: &str, method: u8) -> Packet {
        let o = &self.objectives[name];
        Format::write(&o.format, Packet::new(s2c::SET_OBJECTIVE).string(name).u8(method).text(&o.title).varint(o.hearts as i32))
    }
    fn score_packet(&self, owner: &str, objective: &str) -> Packet {
        let s = &self.scores[objective][owner];
        let p = Packet::new(s2c::SET_SCORE).string(owner).string(objective).varint(s.value).bool(s.display.is_some());
        Format::write(&s.format, s.display.iter().fold(p, |p, t| p.text(t)))
    }
    /// Everything about an objective a client doesn't know yet, except where it is shown.
    fn introduce(&self, objective: &str) -> Vec<Packet> {
        let scores = self.scores.get(objective).into_iter().flat_map(|s| s.keys());
        [self.objective_packet(objective, ADD)].into_iter().chain(scores.map(|o| self.score_packet(o, objective))).collect()
    }
    fn team_packet(&self, name: &str, method: u8, members: &[&str]) -> Packet {
        let mut p = Packet::new(s2c::SET_PLAYER_TEAM).string(name).u8(method);
        if let (ADD | CHANGE, Some(t)) = (method, self.teams.get(name)) {
            p = p.text(&t.title).text(&t.prefix).text(&t.suffix).varint(t.name_tags as i32).varint(t.collision as i32);
            p = p.bool(t.color.is_some());
            p = t.color.iter().fold(p, |p, c| p.varint(*c as i32));
            p = p.u8(t.friendly_fire as u8 | (t.see_invisible as u8) << 1);
        }
        if matches!(method, ADD | JOIN | LEAVE) { p.list(members.iter(), |p, m| p.string(m)) } else { p }
    }
    /// What a joining player has to know.
    pub fn full(&self) -> Vec<Packet> {
        let mut out = vec![];
        for (name, t) in &self.teams {
            out.push(self.team_packet(name, ADD, &t.members.iter().map(String::as_str).collect::<Vec<_>>()));
        }
        for o in self.shown.iter().flatten().collect::<BTreeSet<_>>() {
            out.extend(self.introduce(o));
        }
        for (i, o) in self.shown.iter().enumerate() {
            out.extend(o.as_ref().map(|o| Packet::new(s2c::SET_DISPLAY_OBJECTIVE).varint(i as i32).string(o)));
        }
        out
    }

    /// Reads `scoreboard.dat`.
    pub fn load(saved: Option<Nbt>) -> Self {
        let mut s = Self::default();
        let Some(n) = saved else { return s };
        let list = |k| n.get(k).map_or(&[][..], Nbt::as_list);
        let text = |n: &Nbt, k| n.get(k).map_or("".into(), Text::from_nbt);
        for o in list("Objectives") {
            let Some(name) = o.str("Name") else { continue };
            s.add_objective(name, o.str("CriteriaName").unwrap_or("dummy"), text(o, "DisplayName"));
            s.edit_objective(name, |new| {
                new.hearts = o.str("RenderType") == Some("hearts");
                new.auto_display = o.i64("display_auto_update") == Some(1);
                new.format = o.get("format").and_then(Format::load);
            });
        }
        for p in list("PlayerScores") {
            let (Some(owner), Some(objective)) = (p.str("Name"), p.str("Objective")) else { continue };
            s.edit_score(owner, objective, |new| {
                new.value = p.i64("Score").unwrap_or(0) as i32;
                new.locked = p.i64("Locked") == Some(1);
                new.display = p.get("display").map(Text::from_nbt);
                new.format = p.get("format").and_then(Format::load);
            });
        }
        for t in list("Teams") {
            let Some(name) = t.str("Name") else { continue };
            let flag = |k| t.i64(k) != Some(0);
            let index = |k, of: &[&str]| of.iter().position(|v| Some(*v) == t.str(k)).map(|i| i as u8);
            s.add_team(name);
            s.edit_team(name, |new| {
                new.title = t.get("DisplayName").map_or(name.into(), Text::from_nbt);
                (new.prefix, new.suffix) = (text(t, "MemberNamePrefix"), text(t, "MemberNameSuffix"));
                new.color = index("TeamColor", &Text::COLORS);
                (new.friendly_fire, new.see_invisible) = (flag("AllowFriendlyFire"), flag("SeeFriendlyInvisibles"));
                new.name_tags = index("NameTagVisibility", &VISIBILITY).unwrap_or(0);
                new.death_messages = index("DeathMessageVisibility", &VISIBILITY).unwrap_or(0);
                new.collision = index("CollisionRule", &COLLISION).unwrap_or(0);
            });
            for m in t.get("Players").map_or(&[][..], Nbt::as_list).iter().filter_map(Nbt::as_str) {
                s.join(m, name);
            }
        }
        for (i, slot) in SLOTS.iter().enumerate() {
            s.show(i, n.get("DisplaySlots").and_then(|d| d.str(slot)));
        }
        s.queue.clear();
        s
    }
    pub fn save(&self) -> Nbt {
        let objectives: Vec<Nbt> = self
            .objectives
            .iter()
            .map(|(name, o)| {
                let mut n = compound! {
                    "Name" => name.as_str(),
                    "CriteriaName" => o.criteria.as_str(),
                    "DisplayName" => o.title.to_nbt(),
                    "RenderType" => if o.hearts { "hearts" } else { "integer" },
                    "display_auto_update" => o.auto_display,
                };
                o.format.iter().for_each(|f| n.set("format", f.save()));
                n
            })
            .collect();
        let scores: Vec<Nbt> = self
            .scores
            .iter()
            .flat_map(|(objective, all)| all.iter().map(move |(owner, s)| (objective, owner, s)))
            .map(|(objective, owner, s)| {
                let mut n = compound! { "Name" => owner.as_str(), "Objective" => objective.as_str(), "Score" => s.value, "Locked" => s.locked };
                s.display.iter().for_each(|t| n.set("display", t.to_nbt()));
                s.format.iter().for_each(|f| n.set("format", f.save()));
                n
            })
            .collect();
        let teams: Vec<Nbt> = self
            .teams
            .iter()
            .map(|(name, t)| {
                let mut n = compound! {
                    "Name" => name.as_str(),
                    "DisplayName" => t.title.to_nbt(),
                    "AllowFriendlyFire" => t.friendly_fire,
                    "SeeFriendlyInvisibles" => t.see_invisible,
                    "MemberNamePrefix" => t.prefix.to_nbt(),
                    "MemberNameSuffix" => t.suffix.to_nbt(),
                    "NameTagVisibility" => VISIBILITY[t.name_tags as usize % 4],
                    "DeathMessageVisibility" => VISIBILITY[t.death_messages as usize % 4],
                    "CollisionRule" => COLLISION[t.collision as usize % 4],
                    "Players" => t.members.iter().map(|m| Nbt::from(m.as_str())).collect::<Vec<_>>(),
                };
                t.color.iter().for_each(|c| n.set("TeamColor", Text::COLORS[*c as usize % 16]));
                n
            })
            .collect();
        let mut slots = compound! {};
        for (slot, o) in SLOTS.iter().zip(&self.shown) {
            o.iter().for_each(|o| slots.set(slot, o.as_str()));
        }
        compound! { "Objectives" => objectives, "PlayerScores" => scores, "DisplaySlots" => slots, "Teams" => teams }
    }
}

/// Updates scores that follow the state of players and tells clients what changed.
pub fn tick(s: &mut Server) {
    for (criteria, _) in CRITERIA.iter().filter(|c| c.1) {
        for objective in s.scoreboard.with_criteria(criteria) {
            for p in s.players.values() {
                let v = &p.vitals;
                let value = match *criteria {
                    "health" => (crate::survival::health(s, p.body.id).unwrap_or(0.0) + p.body.living.absorption).ceil() as i32,
                    "food" => v.food,
                    "air" => p.body.living.air,
                    "armor" => crate::stats::attribute(&p.body, gourd_data::attribute::ARMOR).floor() as i32,
                    "xp" => v.xp_total,
                    _ => v.xp_level,
                };
                s.scoreboard.set(&p.profile.name, &objective, value);
            }
        }
    }
    flush(s);
}
/// Sends queued changes; also needed before someone gets the whole state.
pub fn flush(s: &mut Server) {
    for p in std::mem::take(&mut s.scoreboard.queue) {
        s.broadcast(p);
    }
    if std::mem::take(&mut s.scoreboard.sidebar_changed) {
        for p in s.scoreboard.sidebars.keys().filter_map(|id| s.players.get(id)) {
            p.send(Packet::new(s2c::SET_DISPLAY_OBJECTIVE).varint(SIDEBAR as i32).string(OWN_SIDEBAR));
        }
    }
}

/// Shows a player lines of text in the sidebar, in place of the objective everybody sees there. Sends only what changed,
/// so that nothing flickers.
pub fn set_sidebar(s: &mut Server, player: EntityId, title: Text, mut lines: Vec<Text>) {
    lines.truncate(MAX_LINES);
    let Some(p) = s.players.get(&player) else { return };
    // plain numbers, which are hidden
    let objective = |method: u8| Packet::new(s2c::SET_OBJECTIVE).string(OWN_SIDEBAR).u8(method).text(&title).varint(0).bool(true).varint(0);
    let old = s.scoreboard.sidebars.remove(&player);
    match &old {
        None => {
            p.send(objective(ADD));
            p.send(Packet::new(s2c::SET_DISPLAY_OBJECTIVE).varint(SIDEBAR as i32).string(OWN_SIDEBAR));
        }
        Some(o) if o.title != title => p.send(objective(CHANGE)),
        _ => {}
    }
    let old = old.map_or(vec![], |o| o.lines);
    // line i has the fixed score 100 - i, so lines keep their order when others come and go
    for (i, l) in lines.iter().enumerate().filter(|(i, l)| old.get(*i) != Some(l)) {
        let k = Packet::new(s2c::SET_SCORE).string(&format!("line{i}")).string(OWN_SIDEBAR).varint(100 - i as i32);
        p.send(k.bool(true).text(l).bool(false));
    }
    for i in lines.len()..old.len() {
        p.send(Packet::new(s2c::RESET_SCORE).string(&format!("line{i}")).bool(true).string(OWN_SIDEBAR));
    }
    s.scoreboard.sidebars.insert(player, Sidebar { title, lines });
}
/// Goes back to what everybody sees.
pub fn clear_sidebar(s: &mut Server, player: EntityId) {
    if s.scoreboard.sidebars.remove(&player).is_some()
        && let Some(p) = s.players.get(&player)
    {
        p.send(Packet::new(s2c::SET_OBJECTIVE).string(OWN_SIDEBAR).u8(REMOVE));
        if let Some(shown) = s.scoreboard.shown(SIDEBAR) {
            p.send(Packet::new(s2c::SET_DISPLAY_OBJECTIVE).varint(SIDEBAR as i32).string(shown));
        }
    }
}

impl Server {
    /// The name scores and teams use: that of a player, or the uuid.
    pub fn score_name(&self, id: EntityId) -> String {
        match self.players.get(&id) {
            Some(p) => p.profile.name.clone(),
            None => self.body(id).map_or_else(String::new, |b| b.uuid.to_string()),
        }
    }
    /// Counts a kill for the criteria about kills and deaths. `killer` may be anything, only players score.
    pub fn count_kill(&mut self, killer: Option<EntityId>, victim: EntityId) {
        let victim_player = self.players.contains_key(&victim);
        let name = self.score_name(victim);
        if victim_player {
            self.scoreboard.count(&name, "deathCount", 1);
        }
        let Some(killer) = killer.filter(|k| *k != victim && self.players.contains_key(k)).map(|k| self.score_name(k)) else { return };
        let color = |s: &Server, n: &str| s.scoreboard.team_of(n)?.1.color.map(|c| Text::COLORS[c as usize % 16]);
        let (own, other) = (color(self, &killer), color(self, &name));
        let board = &mut self.scoreboard;
        board.count(&killer, "totalKillCount", 1);
        if victim_player {
            board.count(&killer, "playerKillCount", 1);
        }
        if let Some(c) = other {
            board.count(&killer, &format!("teamkill.{c}"), 1);
        }
        if let Some(c) = own {
            board.count(&name, &format!("killedByTeam.{c}"), 1);
        }
    }
    /// Tells about a player's death whoever their team lets know.
    pub fn tell_death(&self, victim: EntityId, message: Text) {
        if !self.rules.show_death_messages {
            return;
        }
        let team = |id: EntityId| self.scoreboard.team_of(&self.score_name(id));
        let Some((name, rule)) = team(victim).map(|(n, t)| (n, t.death_messages)).filter(|t| t.1 != 0) else {
            return self.broadcast_message(message);
        };
        for p in self.players.values() {
            let same = team(p.body.id).is_some_and(|t| t.0 == name);
            if rule == 2 && same || rule == 3 && !same {
                p.message(message.clone());
            }
        }
    }
    /// Whether team rules keep one player from hurting another.
    pub fn friendly_fire_off(&self, attacker: EntityId, victim: EntityId) -> bool {
        let (a, b) = (self.score_name(attacker), self.score_name(victim));
        let team = |n: &str| self.scoreboard.team_of(n);
        attacker != victim && team(&a).is_some_and(|(name, t)| !t.friendly_fire && team(&b).is_some_and(|o| o.0 == name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_and_packets() {
        let mut s = Scoreboard::default();
        assert!(s.add_objective("kills", "playerKillCount", "Kills".into()) && !s.add_objective("kills", "dummy", "x".into()));
        s.set("Bob", "kills", 3);
        s.set("Bob", "nope", 3);
        assert!(s.queue.is_empty(), "nobody sees it yet");
        s.show(1, Some("kills"));
        assert_eq!(s.queue.len(), 3); // objective, score, slot
        s.count("Bob", "playerKillCount", 2);
        s.set("Bob", "kills", 5);
        assert_eq!((s.get("Bob", "kills"), s.queue.len()), (Some(5), 4));
        s.reset("Bob", None);
        assert_eq!((s.get("Bob", "kills"), s.queue.len()), (None, 5));
        assert!(s.remove_objective("kills") && s.full().is_empty());
        assert_eq!(s.queue.len(), 7); // slot emptied, objective gone
    }
    #[test]
    fn teams() {
        let mut s = Scoreboard::default();
        assert!(s.add_team("red") && s.add_team("blue") && !s.add_team("red"));
        s.edit_team("red", |t| (t.color, t.prefix) = (Some(12), "[R] ".into()));
        assert!(s.join("Bob", "red") && !s.join("Bob", "red") && s.join("Bob", "blue") && s.join("Bob", "red"));
        assert!(s.team("blue").unwrap().members.is_empty());
        let (name, team) = s.team_of("Bob").unwrap();
        assert_eq!((name, team.decorate("Bob".into()).to_plain().as_str()), ("red", "[R] Bob"));
        s.remove_team("red");
        assert!(s.team_of("Bob").is_none());
    }
    #[test]
    fn saved_like_vanilla() {
        let mut s = Scoreboard::default();
        s.add_objective("a", "dummy", Text::plain("A").color("red"));
        s.edit_objective("a", |o| o.format = Some(Format::Styled(serde_json::json!({ "color": "gold", "bold": true }))));
        s.set("Bob", "a", -4);
        s.edit_score("Bob", "a", |x| (x.locked, x.format) = (false, Some(Format::Fixed("!".into()))));
        s.show(2, Some("a"));
        s.add_team("t");
        s.edit_team("t", |t| (t.color, t.collision, t.friendly_fire) = (Some(3), 2, false));
        s.join("Bob", "t");
        let n = s.save();
        assert_eq!(n.get("DisplaySlots").unwrap().str("below_name"), Some("a"));
        assert_eq!(n.get("Teams").unwrap().as_list()[0].str("CollisionRule"), Some("pushOtherTeams"));
        let back = Scoreboard::load(Some(n.clone()));
        assert!(back.save() == n && back.queue.is_empty() && back.team_of("Bob").is_some());
        assert_eq!(back.score("Bob", "a"), s.score("Bob", "a"));
    }
}
