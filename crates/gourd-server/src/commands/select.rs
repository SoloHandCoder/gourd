//! Target selectors (`@a[distance=..5]`) and relative coordinates (`~ ^`).
use super::args::{Cursor, Parsed};
use crate::entity::{Body, EntityId, Vec3, distance};
use crate::player::GameMode;
use crate::server::Server;
use gourd_world::Dim;
use rand::seq::SliceRandom;
use uuid::Uuid;

/// Where and how a command runs; the origin of relative positions.
#[derive(Clone, Copy, Debug)]
pub struct Origin {
    pub entity: Option<EntityId>,
    pub dim: Dim,
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
}

/// One axis: `5`, `~5` or `^5`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Coord {
    Absolute(f64),
    Relative(f64),
    Local(f64),
}
impl Coord {
    /// With `center`, whole numbers mean the middle of the block.
    pub fn parse(c: &mut Cursor, center: bool, local: bool) -> Parsed<Coord> {
        let start = *c;
        let offset = |c: &mut Cursor| if matches!(c.peek(), None | Some(' ')) { Ok(0.0) } else { c.number() };
        let v = if c.eat('~') {
            Coord::Relative(offset(c)?)
        } else if local && c.eat('^') {
            Coord::Local(offset(c)?)
        } else {
            let n: f64 = c.number()?;
            let whole = !c.line[start.at..c.at].contains('.');
            Coord::Absolute(if center && whole { n + 0.5 } else { n })
        };
        let (Coord::Absolute(n) | Coord::Relative(n) | Coord::Local(n)) = v;
        if n.abs() < 3.2e7 { Ok(v) } else { start.fail("Coordinate is out of range") }
    }
    pub fn three(c: &mut Cursor, center: bool) -> Parsed<[Coord; 3]> {
        let start = *c;
        let mut out = [Coord::Absolute(0.0); 3];
        for (i, o) in out.iter_mut().enumerate() {
            if i > 0 && !c.eat(' ') || c.rest().is_empty() {
                return c.fail("Expected 3 coordinates");
            }
            *o = Self::parse(c, center && i != 1, true)?;
        }
        let local = out.iter().filter(|c| matches!(c, Coord::Local(_))).count();
        if local % 3 != 0 { start.fail("Can't mix ^ with other coordinates") } else { Ok(out) }
    }
    pub fn resolve(all: &[Coord; 3], o: &Origin) -> Vec3 {
        if let [Coord::Local(left), Coord::Local(up), Coord::Local(forward)] = *all {
            let (yaw, pitch) = ((o.yaw as f64).to_radians(), (o.pitch as f64).to_radians());
            let f = [-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()];
            let u = [-yaw.sin() * pitch.sin(), pitch.cos(), yaw.cos() * pitch.sin()];
            let l = [yaw.cos(), 0.0, yaw.sin()];
            return std::array::from_fn(|i| o.pos[i] + l[i] * left + u[i] * up + f[i] * forward);
        }
        std::array::from_fn(|i| all[i].on(o.pos[i]))
    }
    pub fn on(self, base: f64) -> f64 {
        match self {
            Coord::Absolute(n) => n,
            Coord::Relative(n) | Coord::Local(n) => base + n,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sort {
    Any,
    Nearest,
    Furthest,
    Random,
}
/// Inclusive, either end may be open.
#[derive(Clone, Copy, Debug, Default)]
struct Range(Option<f64>, Option<f64>);
impl Range {
    fn parse(c: &mut Cursor) -> Parsed<Range> {
        let start = *c;
        let text = c.take_while(|c| c.is_ascii_digit() || "-.".contains(c));
        let end = |s: &str| if s.is_empty() { Ok(None) } else { s.parse().map(Some) };
        let r = match text.split_once("..") {
            Some((a, b)) => end(a).and_then(|a| Ok(Range(a, end(b)?))),
            None => end(text).map(|n| Range(n, n)),
        };
        match r {
            Ok(Range(None, None)) | Err(_) => start.fail("Expected a number or a range such as 1..5"),
            Ok(r) => Ok(r),
        }
    }
    fn has(&self, v: f64) -> bool {
        self.0.is_none_or(|m| v >= m) && self.1.is_none_or(|m| v <= m)
    }
}

#[derive(Clone, Debug)]
enum Test {
    Type(Vec<u16>),
    Name(String),
    GameMode(GameMode),
    Level(Range),
    Pitch(Range),
    Yaw(Range),
    /// Advancements by name: done or not, or which of their criteria are.
    Advancements(Vec<(String, serde_json::Value)>),
}

#[derive(Clone, Debug)]
pub enum Selector {
    /// A player name.
    Name(String),
    Uuid(Uuid),
    Filter(Box<Filter>),
}
#[derive(Clone, Debug)]
pub struct Filter {
    /// Only the one running the command.
    own: bool,
    players: bool,
    limit: usize,
    sort: Sort,
    distance: Option<Range>,
    pos: [Option<f64>; 3],
    size: [Option<f64>; 3],
    /// (wanted result, test)
    tests: Vec<(bool, Test)>,
}

impl Selector {
    pub fn parse(c: &mut Cursor, level: i32, single: bool, players: bool) -> Parsed<Selector> {
        let start = *c;
        if !c.eat('@') {
            let w = if c.peek() == Some('"') { c.string()? } else { c.word().to_owned() };
            return Ok(match Uuid::parse_str(&w) {
                Ok(u) if w.len() == 36 => Selector::Uuid(u),
                _ => Selector::Name(w),
            });
        }
        if level < 2 {
            return start.fail("You are not allowed to use selectors");
        }
        let mut f = Filter { own: false, players: true, limit: 1, sort: Sort::Any, distance: None, pos: [None; 3], size: [None; 3], tests: vec![] };
        match c.take_while(|c| c.is_ascii_alphabetic()) {
            "a" => f.limit = usize::MAX,
            "p" => f.sort = Sort::Nearest,
            "r" => f.sort = Sort::Random,
            "s" => (f.own, f.players) = (true, false),
            "e" => (f.players, f.limit) = (false, usize::MAX),
            "n" => (f.players, f.sort) = (false, Sort::Nearest),
            _ => return start.fail("Unknown selector, use @a @e @n @p @r or @s"),
        }
        let mut only_players = f.players || f.own;
        if c.eat('[') {
            c.pairs(']', |c, key| {
                let at = *c;
                let is = !c.eat('!');
                match key.as_str() {
                    "distance" => f.distance = Some(Range::parse(c)?),
                    "x" | "y" | "z" => f.pos[(key.as_bytes()[0] - b'x') as usize] = Some(c.number()?),
                    "dx" | "dy" | "dz" => f.size[(key.as_bytes()[1] - b'x') as usize] = Some(c.number()?),
                    "limit" => match c.number()? {
                        0usize => return at.fail("The limit must be at least 1"),
                        n => f.limit = n,
                    },
                    "sort" => {
                        f.sort = match c.plain() {
                            "nearest" => Sort::Nearest,
                            "furthest" => Sort::Furthest,
                            "random" => Sort::Random,
                            "arbitrary" => Sort::Any,
                            _ => return at.fail("Expected nearest, furthest, random or arbitrary"),
                        }
                    }
                    "name" => f.tests.push((is, Test::Name(c.string()?))),
                    "gamemode" => match GameMode::parse(c.plain()) {
                        Some(m) => f.tests.push((is, Test::GameMode(m))),
                        None => return at.fail("Unknown game mode"),
                    },
                    "level" => f.tests.push((true, Test::Level(Range::parse(c)?))),
                    "x_rotation" => f.tests.push((true, Test::Pitch(Range::parse(c)?))),
                    "y_rotation" => f.tests.push((true, Test::Yaw(Range::parse(c)?))),
                    "type" => {
                        let tag = c.eat('#');
                        let name = c.id();
                        let ids = match gourd_data::id_of("entity_type", name) {
                            Some(i) if !tag => vec![i],
                            _ if tag => gourd_data::tag("entity_type", name).to_vec(),
                            _ => vec![],
                        };
                        if ids.is_empty() {
                            return at.fail(format!("Unknown entity type '{name}'"));
                        }
                        only_players |= is && ids == [gourd_data::entity::PLAYER];
                        f.tests.push((is, Test::Type(ids)));
                    }
                    "advancements" => f.tests.push((true, Test::Advancements(advancements(c)?))),
                    k => return at.fail(format!("Unknown or unsupported selector option '{k}'")),
                }
                Ok(())
            })?;
        }
        if single && f.limit > 1 {
            return start.fail("Only one target is allowed, but this selector allows more");
        }
        if players && !only_players {
            return start.fail("Only players can be targeted, but this selector includes other entities");
        }
        Ok(Selector::Filter(Box::new(f)))
    }

    /// Everything that matches right now.
    pub fn find(&self, s: &Server, o: &Origin) -> Vec<EntityId> {
        let everyone = || s.players.values().map(|p| &p.body);
        let others = || s.worlds.iter().flat_map(|w| w.entities.values()).filter(|e| !e.removed).map(|e| &e.body);
        let f = match self {
            Selector::Name(n) => return s.player_by_name(n).into_iter().collect(),
            Selector::Uuid(u) => return everyone().chain(others()).find(|b| b.uuid == *u).map(|b| b.id).into_iter().collect(),
            Selector::Filter(f) => f,
        };
        let base: Vec3 = std::array::from_fn(|i| f.pos[i].unwrap_or(o.pos[i]));
        // positions only make sense within a dimension
        let local = f.distance.is_some() || f.pos.iter().chain(&f.size).any(Option::is_some);
        let fits = |b: &&Body| {
            (!local || b.dim == o.dim)
                && f.distance.is_none_or(|r| r.has(distance(base, b.pos)))
                && (f.size == [None; 3] || f.in_volume(base, b))
                && f.tests.iter().all(|(want, t)| t.holds(s, b) == *want)
        };
        let mut found: Vec<&Body> = match (f.own, f.players) {
            (true, _) => o.entity.and_then(|e| s.body(e)).into_iter().filter(fits).collect(),
            (_, true) => everyone().filter(fits).collect(),
            _ => everyone().chain(others()).filter(fits).collect(),
        };
        match f.sort {
            Sort::Any => found.sort_by_key(|b| b.id),
            Sort::Nearest => found.sort_by(|a, b| distance(base, a.pos).total_cmp(&distance(base, b.pos))),
            Sort::Furthest => found.sort_by(|a, b| distance(base, b.pos).total_cmp(&distance(base, a.pos))),
            Sort::Random => found.shuffle(&mut rand::rng()),
        }
        found.into_iter().take(f.limit).map(|b| b.id).collect()
    }
}
impl Filter {
    /// Does the entity's box touch the volume given by dx, dy and dz?
    fn in_volume(&self, base: Vec3, b: &Body) -> bool {
        let e = crate::physics::body_box(b);
        (0..3).all(|i| {
            let d = self.size[i].unwrap_or(0.0);
            e.min[i] < base[i] + d.max(0.0) + 1.0 && e.max[i] > base[i] + d.min(0.0)
        })
    }
}
/// `{story/root=true,story/mine_stone={get_stone=false}}`
fn advancements(c: &mut Cursor) -> Parsed<Vec<(String, serde_json::Value)>> {
    fn map(c: &mut Cursor, nested: bool) -> Parsed<Vec<(String, serde_json::Value)>> {
        c.expect('{')?;
        let mut out = vec![];
        c.skip_spaces();
        while !c.eat('}') {
            // names of criteria may well start with "minecraft:"
            let name = if nested { c.take_while(|c| !" ={},".contains(c)) } else { c.id() }.to_owned();
            c.skip_spaces();
            c.expect('=')?;
            c.skip_spaces();
            let value = match c.peek() {
                Some('{') if !nested => serde_json::Value::Object(map(c, true)?.into_iter().collect()),
                _ => match c.plain() {
                    "true" => true.into(),
                    "false" => false.into(),
                    _ => return c.fail("Expected true or false"),
                },
            };
            out.push((name, value));
            c.skip_spaces();
            if !c.eat(',') && c.peek() != Some('}') {
                return c.fail("Expected ',' or '}'");
            }
            c.skip_spaces();
        }
        Ok(out)
    }
    map(c, false)
}
impl Test {
    fn holds(&self, s: &Server, b: &Body) -> bool {
        let player = s.players.get(&b.id);
        match self {
            Test::Type(ids) => ids.contains(&b.kind),
            Test::Name(n) => s.name_of(b.id) == *n,
            Test::GameMode(m) => player.is_some_and(|p| p.gamemode == *m),
            Test::Level(r) => player.is_some_and(|p| r.has(p.vitals.xp_level as f64)),
            Test::Advancements(list) => player.is_some_and(|p| list.iter().all(|(id, want)| p.progress.fits(id, want))),
            Test::Pitch(r) => r.has(b.pitch as f64),
            Test::Yaw(r) => r.has((b.yaw as f64 + 180.0).rem_euclid(360.0) - 180.0),
        }
    }
}

impl Server {
    /// Display name of a player or entity type, e.g. `Iron Golem`.
    pub fn name_of(&self, id: EntityId) -> String {
        match self.players.get(&id) {
            Some(p) => p.profile.name.clone(),
            None => self.body(id).map_or_else(String::new, |b| title_case(b.ty().name)),
        }
    }
}
/// `iron_golem` -> `Iron Golem`
pub fn title_case(name: &str) -> String {
    let mut up = true;
    let upper = |c: char| {
        let c = if c == '_' { ' ' } else { c };
        let out = if up { c.to_ascii_uppercase() } else { c };
        up = c == ' ';
        out
    };
    name.chars().map(upper).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(pos: Vec3, yaw: f32, pitch: f32) -> Origin {
        Origin { entity: None, dim: Dim::Overworld, pos, yaw, pitch }
    }
    fn coords(text: &str) -> Parsed<[Coord; 3]> {
        Coord::three(&mut Cursor { line: text, at: 0 }, true)
    }
    #[test]
    fn coordinates() {
        let o = at([10.0, 64.0, -3.0], 0.0, 0.0);
        assert_eq!(Coord::resolve(&coords("5 70 ~-1.5").unwrap(), &o), [5.5, 70.0, -4.5]);
        // facing south: forward is +z, left is +x
        let p = Coord::resolve(&coords("^1 ^2 ^3").unwrap(), &o);
        assert!(distance(p, [11.0, 66.0, 0.0]) < 1e-9, "{p:?}");
        for bad in ["^1 ~ ~", "1 2", "1 2 ", "x y z", "1 2 99999999999", "~~ ~ ~"] {
            assert!(coords(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn selector_rules() {
        let parse = |t: &str, single, players| Selector::parse(&mut Cursor { line: t, at: 0 }, 2, single, players).map_err(|e| e.message);
        assert!(parse("@e[type=!zombie,distance=..5,limit=3,sort=nearest]", false, false).is_ok());
        assert!(parse("@a", true, true).is_err() && parse("@a[limit=1]", true, true).is_ok());
        assert!(parse("@e", false, true).is_err() && parse("@e[type=player]", false, true).is_ok());
        for bad in ["@x", "@a[", "@a[distance=x]", "@a[nope=1]", "@e[type=nope]", "@a[limit=0]", "@a[distance=5"] {
            assert!(parse(bad, false, false).is_err(), "{bad}");
        }
        assert!(Selector::parse(&mut Cursor { line: "@a", at: 0 }, 0, false, false).is_err());
        assert_eq!(title_case("iron_golem"), "Iron Golem");
    }
}
