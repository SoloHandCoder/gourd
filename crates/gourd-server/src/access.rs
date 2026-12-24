//! Operators, bans and the whitelist, kept in the same files as official servers.
use crate::auth::{self, Profile};
use crate::config::Config;
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Packet, Text};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub uuid: Uuid,
    pub name: String,
}
impl From<&Profile> for User {
    fn from(p: &Profile) -> Self {
        Self { uuid: p.uuid, name: p.name.clone() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Op {
    #[serde(flatten)]
    pub user: User,
    #[serde(default = "full_level")]
    pub level: i32,
    #[serde(default, rename = "bypassesPlayerLimit")]
    pub bypasses_player_limit: bool,
}
fn full_level() -> i32 {
    4
}

/// A ban of a [`User`] or a [`BannedIp`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ban<T> {
    #[serde(flatten)]
    pub who: T,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub source: String,
    /// `forever` or a date like `created`.
    #[serde(default)]
    pub expires: String,
    #[serde(default)]
    pub reason: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BannedIp {
    pub ip: String,
}
impl<T> Ban<T> {
    pub fn new(who: T, source: String, reason: Option<String>) -> Self {
        Self { who, created: format_date(now()), source, expires: "forever".into(), reason }
    }
    fn active(&self) -> bool {
        parse_date(&self.expires).is_none_or(|t| t > now())
    }
    pub fn reason(&self) -> &str {
        self.reason.as_deref().unwrap_or("Banned by an operator.")
    }
    fn message(&self, key: &str) -> Text {
        let t = Text::translate(&format!("multiplayer.disconnect.{key}.reason"), [self.reason().into()]);
        match parse_date(&self.expires) {
            Some(_) => t.append(Text::translate(&format!("multiplayer.disconnect.{key}.expiration"), [self.expires.as_str().into()])),
            None => t,
        }
    }
}

#[derive(Default)]
pub struct Access {
    /// Folder of the files, `None` to keep everything in memory.
    dir: Option<PathBuf>,
    pub ops: Vec<Op>,
    pub bans: Vec<Ban<User>>,
    pub ip_bans: Vec<Ban<BannedIp>>,
    pub whitelist: Vec<User>,
    /// Accounts by lower case name that were looked up or seen since the start; `None` if they don't exist.
    pub known: HashMap<String, Option<User>>,
}

impl Access {
    pub fn load(config: &Config) -> Self {
        let mut a = Access { dir: config.persistent().then(|| config.dir.clone()), ..Default::default() };
        a.reload();
        a
    }
    /// Reads all files again. Files that are missing or broken leave their list as it is.
    pub fn reload(&mut self) {
        fn read<T: DeserializeOwned>(dir: &Option<PathBuf>, file: &str, list: &mut Vec<T>) {
            let Some(path) = dir.as_ref().map(|d| d.join(file)) else { return };
            let Ok(text) = std::fs::read_to_string(&path) else { return };
            match serde_json::from_str(&text) {
                Ok(v) => *list = v,
                Err(e) => tracing::error!("{} is not valid: {e}", path.display()),
            }
        }
        read(&self.dir, "ops.json", &mut self.ops);
        read(&self.dir, "banned-players.json", &mut self.bans);
        read(&self.dir, "banned-ips.json", &mut self.ip_bans);
        read(&self.dir, "whitelist.json", &mut self.whitelist);
    }
    pub fn save(&self) {
        let Some(dir) = &self.dir else { return };
        let write = |file: &str, json: serde_json::Result<String>| {
            // written aside first so a crash can't leave half a file
            let (path, tmp) = (dir.join(file), dir.join(format!("{file}.tmp")));
            let done = json.map_err(Into::into).and_then(|j| std::fs::write(&tmp, j)).and_then(|_| std::fs::rename(&tmp, &path));
            if let Err(e) = done {
                tracing::error!("could not save {}: {e}", path.display());
            }
        };
        write("ops.json", serde_json::to_string_pretty(&self.ops));
        write("banned-players.json", serde_json::to_string_pretty(&self.bans));
        write("banned-ips.json", serde_json::to_string_pretty(&self.ip_bans));
        write("whitelist.json", serde_json::to_string_pretty(&self.whitelist));
    }
    pub fn op(&self, id: Uuid) -> Option<&Op> {
        self.ops.iter().find(|o| o.user.uuid == id)
    }
    pub fn ban(&self, id: Uuid) -> Option<&Ban<User>> {
        self.bans.iter().find(|b| b.who.uuid == id && b.active())
    }
    pub fn ip_ban(&self, ip: IpAddr) -> Option<&Ban<BannedIp>> {
        let ip = ip.to_canonical();
        self.ip_bans.iter().find(|b| b.who.ip.parse() == Ok(ip) && b.active())
    }
    pub fn whitelisted(&self, id: Uuid) -> bool {
        self.op(id).is_some() || self.whitelist.iter().any(|u| u.uuid == id)
    }
    /// Finds an account in any list or among those seen before. `Some(None)` means it is known not to exist.
    pub fn find(&self, name: &str) -> Option<Option<User>> {
        let lists = self.ops.iter().map(|o| &o.user).chain(self.bans.iter().map(|b| &b.who)).chain(&self.whitelist);
        let listed = lists.into_iter().find(|u| u.name.eq_ignore_ascii_case(name)).cloned();
        listed.map(Some).or_else(|| self.known.get(&name.to_lowercase()).cloned())
    }
}

impl Server {
    /// Reason to refuse a login (bans, whitelist, full server), if any.
    pub(crate) fn may_join(&self, profile: &Profile, addr: std::net::SocketAddr) -> Option<Text> {
        let a = &self.access;
        if let Some(b) = a.ban(profile.uuid) {
            return Some(b.message("banned"));
        }
        if self.config.whitelist && !a.whitelisted(profile.uuid) {
            return Some(Text::translate("multiplayer.disconnect.not_whitelisted", []));
        }
        if let Some(b) = a.ip_ban(addr.ip()) {
            return Some(b.message("banned_ip"));
        }
        let others = self.players.values().filter(|p| p.profile.uuid != profile.uuid).count();
        let full = others >= self.config.max_players && !a.op(profile.uuid).is_some_and(|o| o.bypasses_player_limit);
        full.then(|| Text::translate("multiplayer.disconnect.server_full", []))
    }
    /// Operator level according to ops.json.
    pub fn level_of(&self, id: Uuid) -> i32 {
        self.access.op(id).map_or(0, |o| o.level).max(self.config.default_op_level).clamp(0, 4)
    }
    /// Applies the operator lists to an online player.
    pub fn refresh_level(&mut self, id: EntityId) {
        let Some(p) = self.players.get(&id) else { return };
        let level = self.level_of(p.profile.uuid);
        if let Some(p) = self.players.get_mut(&id) {
            p.op_level = level;
        }
        crate::commands::send_tree(self, id);
    }
    pub(crate) fn send_level(&self, id: EntityId) {
        let Some(p) = self.players.get(&id) else { return };
        p.send(Packet::new(s2c::ENTITY_EVENT).i32(id).u8(24 + p.op_level.clamp(0, 4) as u8));
    }
    /// The account with a name, if it can be told without asking Mojang.
    pub fn find_account(&self, name: &str) -> Option<Option<User>> {
        if let Ok(id) = Uuid::parse_str(name) {
            let online = self.players.values().find(|p| p.profile.uuid == id).map(|p| p.profile.name.clone());
            let listed = || self.access.ops.iter().map(|o| &o.user).chain(&self.access.whitelist).find(|u| u.uuid == id).map(|u| u.name.clone());
            return Some(Some(User { uuid: id, name: online.or_else(listed).unwrap_or_else(|| name.into()) }));
        }
        if !auth::valid_name(name) {
            return Some(None);
        }
        if let Some(id) = self.player_by_name(name) {
            return Some(Some((&self.players[&id].profile).into()));
        }
        match self.access.find(name) {
            None if !self.config.online_mode => Some(Some((&auth::offline_profile(name)).into())),
            found => found,
        }
    }
}

pub(crate) fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}
/// `2026-12-23 14:05:09 +0000` from seconds since 1970.
pub(crate) fn format_date(t: i64) -> String {
    let (day, s) = (t.div_euclid(86400), t.rem_euclid(86400));
    // civil date with years starting in March, so leap days come last
    let z = day + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} +0000", s / 3600, s / 60 % 60, s % 60)
}
/// The inverse, with any UTC offset. `None` for `forever` and anything unreadable.
pub(crate) fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.split(' ');
    let (date, time, zone) = (parts.next()?, parts.next()?, parts.next().unwrap_or("+0000"));
    let nums = |s: &str, sep| s.split(sep).map(|n| n.parse::<i64>().ok()).collect::<Option<Vec<_>>>().filter(|v| v.len() == 3);
    let (date, time) = (nums(date, '-')?, nums(time, ':')?);
    let (y, m, d) = (date[0].clamp(0, 9999) - (date[1] <= 2) as i64, date[1], date[2]);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let day = y.div_euclid(400) * 146097 + y.rem_euclid(400) * 365 + y.rem_euclid(400) / 4 - y.rem_euclid(400) / 100 + doy - 719468;
    let z: i64 = zone.parse().ok()?;
    Some(day * 86400 + time[0] * 3600 + time[1] * 60 + time[2] - (z / 100 * 3600 + z % 100 * 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        for t in [0, 951_782_400, 1_709_210_096, 1_798_034_709, 4_102_444_799] {
            assert_eq!(parse_date(&format_date(t)), Some(t));
        }
        assert_eq!(format_date(1_709_210_096), "2024-02-29 12:34:56 +0000");
        assert_eq!(parse_date("2024-02-29 14:04:56 +0130"), Some(1_709_210_096));
        assert_eq!(parse_date("forever"), None);
    }
    #[test]
    fn reads_official_files() {
        let id = "069a79f4-44e9-4726-a5be-fca90e38aaf5";
        let dir = std::env::temp_dir().join(format!("gourd-access-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ban = |exp: &str| {
            format!(r#"[{{"uuid":"{id}","name":"Notch","created":"2020-01-01 00:00:00 +0200","source":"Server","expires":"{exp}","reason":"x"}}]"#)
        };
        std::fs::write(dir.join("ops.json"), format!(r#"[{{"uuid":"{id}","name":"Notch","level":3,"bypassesPlayerLimit":true}}]"#)).unwrap();
        std::fs::write(dir.join("banned-players.json"), ban("forever")).unwrap();
        let mut a = Access::load(&Config { dir: dir.clone(), ..Default::default() });
        let id: Uuid = id.parse().unwrap();
        assert!(a.op(id).unwrap().level == 3 && a.ban(id).is_some() && a.whitelisted(id));
        a.ip_bans.push(Ban::new(BannedIp { ip: "10.1.2.3".into() }, "Server".into(), None));
        a.save();
        let b = Access::load(&Config { dir: dir.clone(), ..Default::default() });
        assert!(b.ip_ban("::ffff:10.1.2.3".parse().unwrap()).is_some() && b.ops[0].bypasses_player_limit && b.bans.len() == 1);
        std::fs::write(dir.join("banned-players.json"), ban("2021-01-01 00:00:00 +0000")).unwrap();
        a.reload();
        assert!(a.ban(id).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
