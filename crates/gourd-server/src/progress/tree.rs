//! The advancements of the game: who needs what, where they stand on the screen, and which of them a player gets to see.
use gourd_data::{ADVANCEMENTS, id_of, strip_ns, tag};
use gourd_protocol::{ItemStack, Nbt, Packet, Text};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

pub struct Advancement {
    /// Without namespace: `story/root`.
    pub id: &'static str,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub criteria: Vec<Criterion>,
    /// Indices of criteria; one of every group is needed.
    pub requirements: Vec<Vec<usize>>,
    pub rewards: &'static Value,
    /// `None` for those that only unlock recipes.
    pub display: Option<Display>,
    /// Place on the screen.
    pub at: (f32, f32),
}
pub struct Criterion {
    pub name: &'static str,
    /// Without namespace.
    pub trigger: &'static str,
    pub conditions: &'static Value,
}
pub struct Display {
    pub title: Text,
    pub description: Text,
    icon: ItemStack,
    /// `task`, `challenge` or `goal`.
    pub frame: &'static str,
    background: Option<&'static str>,
    toast: bool,
    pub announce: bool,
    hidden: bool,
}

pub struct Tree {
    pub all: Vec<Advancement>,
    ids: HashMap<&'static str, usize>,
    /// (advancement, criterion) by trigger, except for the two below.
    triggers: HashMap<&'static str, Vec<(usize, usize)>>,
    /// Criteria that wait for an item in the inventory, by item id.
    items: HashMap<u16, Vec<(usize, usize)>>,
    /// Criteria that wait for a recipe, by its name.
    recipes: HashMap<&'static str, Vec<(usize, usize)>>,
}

pub static TREE: LazyLock<Tree> = LazyLock::new(Tree::load);

impl Tree {
    fn load() -> Tree {
        let list = ADVANCEMENTS.as_object().expect("a map");
        let mut all: Vec<Advancement> = list.iter().map(|(id, v)| Advancement::read(id, v)).collect();
        let ids: HashMap<&str, usize> = all.iter().enumerate().map(|(i, a)| (a.id, i)).collect();
        for (i, v) in list.values().enumerate() {
            if let Some(p) = v["parent"].as_str().and_then(|p| ids.get(strip_ns(p))) {
                all[i].parent = Some(*p);
                all[*p].children.push(i);
            }
        }
        for i in 0..all.len() {
            if all[i].parent.is_none() && all[i].display.is_some() {
                arrange(&mut all, i);
            }
        }
        let mut t = Tree { all, ids, triggers: HashMap::new(), items: HashMap::new(), recipes: HashMap::new() };
        for (i, a) in t.all.iter().enumerate() {
            for (n, c) in a.criteria.iter().enumerate() {
                let items = &c.conditions["items"];
                match (c.trigger, items.as_array().map(Vec::len), c.conditions["recipes"].as_str()) {
                    ("inventory_changed", Some(1), _) if !items[0]["items"].is_null() => {
                        let mut ids = item_ids(&items[0]["items"]);
                        ids.dedup();
                        ids.into_iter().for_each(|id| t.items.entry(id).or_default().push((i, n)));
                    }
                    ("recipe_unlocked", _, Some(r)) if !r.starts_with('#') => t.recipes.entry(strip_ns(r)).or_default().push((i, n)),
                    _ => t.triggers.entry(c.trigger).or_default().push((i, n)),
                }
            }
        }
        t
    }
    /// Number of an advancement, with or without namespace.
    pub fn find(&self, id: &str) -> Option<usize> {
        self.ids.get(strip_ns(id)).copied()
    }
    /// Criteria that may be met by a trigger. `item` and `name` narrow down those about items and recipes.
    pub fn waiting(&self, trigger: &str, item: u16, name: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
        let more = match trigger {
            "inventory_changed" => self.items.get(&item),
            "recipe_unlocked" => self.recipes.get(name),
            _ => None,
        };
        self.triggers.get(trigger).into_iter().chain(more).flatten().copied()
    }
    /// Everything below an advancement, itself included.
    pub fn below(&self, i: usize) -> Vec<usize> {
        let mut out = vec![i];
        let mut next = 0;
        while let Some(&i) = out.get(next) {
            out.extend(&self.all[i].children);
            next += 1;
        }
        out
    }
    /// The way from an advancement to its root, without itself.
    pub fn above(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.all[i].parent, |p| self.all[*p].parent)
    }

    /// What a player sees: everything done, whatever leads there, and up to two steps ahead.
    pub fn visible(&self, done: impl Fn(usize) -> bool) -> HashSet<usize> {
        #[derive(Clone, Copy, PartialEq)]
        enum Rule {
            Show,
            Hide,
            Neutral,
        }
        fn walk(t: &Tree, i: usize, above: [Rule; 2], done: &impl Fn(usize) -> bool, out: &mut HashSet<usize>) -> bool {
            let reached = done(i);
            let own = match &t.all[i].display {
                None => Rule::Hide,
                Some(_) if reached => Rule::Show,
                Some(d) if d.hidden => Rule::Hide,
                _ => Rule::Neutral,
            };
            let mut any = reached;
            for c in &t.all[i].children {
                any |= walk(t, *c, [own, above[0]], done, out);
            }
            let first = [own, above[0], above[1]].into_iter().find(|r| *r != Rule::Neutral);
            if any || first == Some(Rule::Show) {
                out.insert(i);
            }
            any
        }
        let mut out = HashSet::new();
        for i in (0..self.all.len()).filter(|i| self.all[*i].parent.is_none()) {
            walk(self, i, [Rule::Neutral; 2], &done, &mut out);
        }
        out
    }
}

/// Item ids of a name, a `#tag` or a list of both.
fn item_ids(v: &Value) -> Vec<u16> {
    match v {
        Value::String(s) if s.starts_with('#') => tag("item", s).to_vec(),
        Value::String(s) => id_of("item", s).into_iter().collect(),
        Value::Array(a) => a.iter().flat_map(item_ids).collect(),
        _ => vec![],
    }
}

/// Places a tree: a column per generation, parents in the middle of their children, a gap of 1 between neighbours.
fn arrange(all: &mut [Advancement], root: usize) {
    /// Highest and lowest place taken in each column of a subtree, and all of its places.
    struct Branch {
        edges: Vec<(f32, f32)>,
        places: Vec<(usize, usize, f32)>,
    }
    /// The next ones that show; some in between may not.
    fn shown(all: &[Advancement], i: usize) -> Vec<usize> {
        let children = all[i].children.iter();
        children.flat_map(|c| if all[*c].display.is_some() { vec![*c] } else { shown(all, *c) }).collect()
    }
    fn branch(all: &[Advancement], i: usize) -> Branch {
        let mut out = Branch { edges: vec![], places: vec![] };
        let mut tops = vec![];
        for c in shown(all, i) {
            let b = branch(all, c);
            let gap = |(mine, theirs): (&(f32, f32), &(f32, f32))| mine.1 + 1.0 - theirs.0;
            let down = out.edges.iter().zip(&b.edges).map(gap).fold(if tops.is_empty() { 0.0 } else { f32::MIN }, f32::max);
            for (n, e) in b.edges.iter().enumerate() {
                match out.edges.get_mut(n) {
                    Some(mine) => mine.1 = e.1 + down,
                    None => out.edges.push((e.0 + down, e.1 + down)),
                }
            }
            tops.push(b.places[0].2 + down);
            out.places.extend(b.places.into_iter().map(|(i, x, y)| (i, x + 1, y + down)));
        }
        let y = if tops.is_empty() { 0.0 } else { (tops[0] + tops[tops.len() - 1]) / 2.0 };
        out.edges.insert(0, (y, y));
        out.places.insert(0, (i, 0, y));
        out
    }
    let b = branch(all, root);
    let top = b.edges.iter().map(|e| e.0).fold(f32::MAX, f32::min);
    for (i, x, y) in b.places {
        all[i].at = (x as f32, y - top);
    }
}

impl Advancement {
    fn read(id: &'static str, v: &'static Value) -> Self {
        let criteria: Vec<Criterion> = v["criteria"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, c)| Criterion { name, trigger: strip_ns(c["trigger"].as_str().unwrap_or("")), conditions: &c["conditions"] })
            .collect();
        let index = |n: &Value| criteria.iter().position(|c| Some(c.name) == n.as_str());
        let requirements = match v["requirements"].as_array() {
            Some(r) => r.iter().map(|g| g.as_array().into_iter().flatten().filter_map(index).collect()).collect(),
            None => (0..criteria.len()).map(|i| vec![i]).collect(),
        };
        let d = &v["display"];
        let display = d.is_object().then(|| Display {
            title: Text(d["title"].clone()),
            description: Text(d["description"].clone()),
            icon: ItemStack::from_nbt(&Nbt::from_json(&d["icon"])),
            frame: d["frame"].as_str().unwrap_or("task"),
            background: d["background"].as_str(),
            toast: d["show_toast"] != false,
            announce: d["announce_to_chat"] != false,
            hidden: d["hidden"] == true,
        });
        Self { id, parent: None, children: vec![], criteria, requirements, rewards: &v["rewards"], display, at: (0.0, 0.0) }
    }

    /// As clients get it.
    pub fn write(&self, mut p: Packet) -> Packet {
        let full = |id: &str| format!("minecraft:{id}");
        p = p.string(&full(self.id)).option(self.parent, |p, i| p.string(&full(TREE.all[i].id)));
        p = p.option(self.display.as_ref(), |mut p, d| {
            let c = &d.icon.components;
            p = p.text(&d.title).text(&d.description);
            p = p.varint(d.icon.id as i32).varint(d.icon.count).varint(c.added.len() as i32).varint(c.removed.len() as i32);
            p = c.added.iter().fold(p, |p, (id, v)| p.varint(*id as i32).bytes(v));
            p = c.removed.iter().fold(p, |p, id| p.varint(*id as i32));
            let frame = ["task", "challenge", "goal"].iter().position(|f| *f == d.frame).unwrap_or(0);
            p = p.varint(frame as i32).i32(d.background.is_some() as i32 | (d.toast as i32) << 1 | (d.hidden as i32) << 2);
            p = d.background.iter().fold(p, |p, b| p.string(b));
            p.f32(self.at.0).f32(self.at.1)
        });
        let names = |p: Packet, g: &Vec<usize>| p.list(g.iter(), |p, c| p.string(self.criteria[*c].name));
        p.list(self.requirements.iter(), names).bool(false)
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_connected() {
        let t = &*TREE;
        assert!(t.all.len() > 1000);
        for a in &t.all {
            assert!(!a.requirements.is_empty() && a.requirements.iter().all(|g| !g.is_empty()), "{}", a.id);
            assert_eq!(a.parent.is_none(), a.id.ends_with("/root"), "{}", a.id);
            assert!(a.display.as_ref().is_none_or(|d| !d.icon.is_empty() && d.title.0.is_object()), "{}", a.id);
        }
        let story = t.find("minecraft:story/root").unwrap();
        let iron = t.find("story/smelt_iron").unwrap();
        assert!(t.below(story).contains(&iron) && t.above(iron).last() == Some(story));
        assert!(t.waiting("inventory_changed", gourd_data::item::DIAMOND, "").count() > 5);
    }
    #[test]
    fn nothing_overlaps_on_the_screen() {
        let mut taken: HashMap<(usize, i32), Vec<f32>> = HashMap::new();
        for (i, a) in TREE.all.iter().enumerate().filter(|(_, a)| a.display.is_some()) {
            let root = TREE.above(i).last().unwrap_or(i);
            let column = taken.entry((root, a.at.0 as i32)).or_default();
            assert!(a.at.1 >= 0.0 && column.iter().all(|y| (y - a.at.1).abs() > 0.99), "{} at {:?}", a.id, a.at);
            column.push(a.at.1);
            if let Some(p) = a.parent {
                assert_eq!(TREE.all[p].at.0 + 1.0, a.at.0, "{}", a.id);
            }
        }
    }
    #[test]
    fn looking_ahead() {
        let t = &*TREE;
        let id = |n| t.find(n).unwrap();
        assert!(t.visible(|_| false).is_empty());
        let v = t.visible(|i| i == id("story/root"));
        for n in ["story/root", "story/mine_stone", "story/upgrade_tools"] {
            assert!(v.contains(&id(n)), "{n}");
        }
        assert!(!v.contains(&id("story/smelt_iron")) && !v.contains(&id("nether/root")));
        // whatever leads to something done shows as well
        assert!(t.visible(|i| i == id("story/smelt_iron")).contains(&id("story/root")));
    }
}
